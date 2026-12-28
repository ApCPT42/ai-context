use std::cmp::Ordering;
use std::env;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use pdfium_render::prelude::{
    PdfDocument, PdfPage, PdfPageImageObject, PdfPageObjectsCommon, PdfPageText, PdfRenderConfig,
    Pdfium,
};
use serde_json::{Value, json};

use crate::converters::{Converted, OutputFile, artifact, markdown_table, warning};
use crate::error::ConvertError;
use crate::manifest::OcrLanguage;
use crate::ocr::Recognizer;

const PDFIUM_LIBRARY: &str = "pdfium.dll";
/// OCR reads pages at roughly 200 DPI for a letter-size page.
const OCR_RENDER_WIDTH: i32 = 1800;
const OCR_MAX_RENDER_HEIGHT: i32 = 2800;
/// Largest image written from a PDF.
const MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024;
/// Largest number of images written from one PDF.
const MAX_IMAGES: usize = 200;
/// Largest embedded image accepted for rendering or copy.
const MAX_IMAGE_PIXELS: u64 = 25_000_000;
const MAX_IMAGE_SIDE: u32 = 10_000;
/// Largest page bitmap made for OCR or image encoding.
const MAX_PAGE_RENDER_PIXELS: u64 = 6_000_000;
const MAX_PAGE_RENDER_SIDE: u32 = 10_000;
/// Most outline entries written from one PDF.
const MAX_OUTLINE_ENTRIES: usize = 2000;
/// Deepest outline level written from one PDF.
const MAX_OUTLINE_DEPTH: usize = 32;
/// Smallest number of rows a block needs before it is treated as a table.
const MIN_TABLE_ROWS: usize = 3;
/// Longest table cell, in characters.
const MAX_TABLE_CELL_CHARS: usize = 40;
/// Most words in one table cell.
const MAX_TABLE_CELL_WORDS: usize = 6;

/// One process-wide engine. PDFium is not thread safe, so every call is
/// serialized through this lock.
static PDFIUM: LazyLock<Mutex<Option<Pdfium>>> = LazyLock::new(|| Mutex::new(None));

/// Convert one PDF into Markdown, one section per page, using the bundled
/// PDFium library. Pages without a text layer use the chosen local Windows OCR
/// pack. Pages that still have no text produce a warning; they are not silently
/// dropped.
pub(crate) fn convert(
    bytes: &[u8],
    ocr_language: OcrLanguage,
) -> Result<Converted, ConvertError> {
    let mut engine = PDFIUM
        .lock()
        .map_err(|_| invalid("the PDF engine lock is not available"))?;
    if engine.is_none() {
        *engine = Some(load_engine()?);
    }
    let pdfium = engine.as_ref().expect("the PDF engine was just loaded");

    let document = pdfium
        .load_pdf_from_byte_slice(bytes, None)
        .map_err(|error| invalid(&describe(&error)))?;
    let pages = document.pages();
    let page_count = pages.len() as usize;
    if page_count == 0 {
        return Err(invalid("the document has no pages"));
    }

    let ocr = Recognizer::new(ocr_language);
    let mut blocks = Vec::new();
    let mut with_text = 0usize;
    let mut without_text: Vec<usize> = Vec::new();
    let mut unreadable: Vec<String> = Vec::new();
    let mut images = 0usize;
    let mut images_extracted = 0usize;
    let mut images_failed = 0usize;
    let mut image_files: Vec<OutputFile> = Vec::new();
    let mut image_entries: Vec<Value> = Vec::new();
    let mut link_entries: Vec<Value> = Vec::new();
    let mut links_failed = 0usize;
    let mut outline_entries: Vec<Value> = Vec::new();
    let mut outline_failed = 0usize;
    let mut ocr_pages: Vec<usize> = Vec::new();
    let mut ocr_empty: Vec<usize> = Vec::new();
    let mut ocr_failed: Vec<String> = Vec::new();
    let mut ocr_unavailable: Vec<usize> = Vec::new();
    let mut tables = 0usize;

    for index in pages.as_range() {
        let number = index as usize + 1;
        let page = match pages.get(index) {
            Ok(page) => page,
            Err(error) => {
                unreadable.push(format!("{number} ({})", describe(&error)));
                continue;
            }
        };
        let mut objects_on_page = 0usize;
        let mut images_on_page = 0usize;
        for object in page.objects().iter() {
            objects_on_page += 1;
            let Some(image) = object.as_image_object() else {
                continue;
            };
            images_on_page += 1;
            images += 1;
            if image_files.len() >= MAX_IMAGES {
                images_failed += 1;
                continue;
            }
            match extract_image(image, &document, number, &mut image_files, &mut image_entries) {
                Ok(()) => images_extracted += 1,
                Err(_) => images_failed += 1,
            }
        }
        let _ = images_on_page;
        extract_page_links(&page, number, &mut link_entries, &mut links_failed);
        match page.text() {
            Ok(text) => {
                let value = normalize_text(&text.all());
                if !value.is_empty() {
                    with_text += 1;
                    let (page_text, page_tables) = match reconstruct_tables(&text) {
                        Some((rebuilt, count)) => (rebuilt, count),
                        None => (value, 0),
                    };
                    tables += page_tables;
                    blocks.push(format!("## Page {number}\n\n{page_text}"));
                    continue;
                }
                if objects_on_page == 0 {
                    without_text.push(number);
                    continue;
                }
                let Some(ocr) = ocr.as_ref() else {
                    ocr_unavailable.push(number);
                    without_text.push(number);
                    continue;
                };
                match recognize_page(&page, ocr) {
                    Ok(value) if !value.is_empty() => {
                        ocr_pages.push(number);
                        blocks.push(format!("## Page {number} (OCR)\n\n{value}"));
                    }
                    Ok(_) => {
                        ocr_empty.push(number);
                        without_text.push(number);
                    }
                    Err(error) => {
                        ocr_failed.push(format!("{number} ({error})"));
                        without_text.push(number);
                    }
                }
            }
            Err(error) => unreadable.push(format!("{number} ({})", describe(&error))),
        }
    }

    extract_outline(&document, &mut outline_entries, &mut outline_failed);

    if !unreadable.is_empty() && unreadable.len() == page_count {
        return Err(invalid(&format!(
            "no page could be read: {}",
            unreadable.join(", ")
        )));
    }

    let mut warnings = Vec::new();
    if !without_text.is_empty() {
        let mut message = format!(
            "{} page(s) have no extractable text: {}.",
            without_text.len(),
            page_list(&without_text)
        );
        if !ocr_empty.is_empty() {
            message.push_str(&format!(
                " Windows OCR returned no text on page(s) {}.",
                page_list(&ocr_empty)
            ));
        }
        warnings.push(warning("PAGE_NO_TEXT", &message));
    }
    if images_failed > 0 {
        warnings.push(warning(
            "IMAGES_NOT_EXTRACTED",
            &format!(
                "{images_failed} of {images} image object(s) could not be extracted or exceeded the size or count limit."
            ),
        ));
    }
    if links_failed > 0 {
        warnings.push(warning(
            "LINKS_NOT_EXTRACTED",
            &format!(
                "{links_failed} link(s) could not be read or use an unsupported action; their link targets are not in the package."
            ),
        ));
    }
    if outline_failed > 0 {
        warnings.push(warning(
            "OUTLINE_NOT_EXTRACTED",
            &format!(
                "{outline_failed} outline entries have no readable title or target, or exceed the outline limit; their titles or targets are not in the package."
            ),
        ));
    }
    let ocr_label = ocr_language.label();
    if !ocr_pages.is_empty() {
        let language = ocr
            .as_ref()
            .map(|engine| format!("{ocr_label}, {}", engine.language()))
            .unwrap_or_else(|| format!("{ocr_label}, unknown"));
        warnings.push(warning(
            "OCR_APPLIED",
            &format!(
                "Windows OCR ({language}) extracted text from page(s): {}. OCR can make mistakes; check the text against the source.",
                page_list(&ocr_pages)
            ),
        ));
    }
    if !ocr_unavailable.is_empty() {
        warnings.push(warning(
            "OCR_UNAVAILABLE",
            &format!(
                "The {ocr_label} OCR language pack is not available. Page(s) {} have no text layer. Install it in Windows Settings or choose the other OCR language, then run again.",
                page_list(&ocr_unavailable)
            ),
        ));
    }
    if !ocr_failed.is_empty() {
        warnings.push(warning(
            "OCR_FAILED",
            &format!(
                "{ocr_label} OCR failed on page(s): {}. Their text is not in the package.",
                ocr_failed.join(", ")
            ),
        ));
    }
    if !unreadable.is_empty() {
        warnings.push(warning(
            "PAGE_UNREADABLE",
            &format!(
                "Could not read text from page(s): {}. Their content is not in the package.",
                unreadable.join(", ")
            ),
        ));
    }
    let recognized = with_text + ocr_pages.len();
    if recognized == 0 {
        let message = if ocr.is_none() && !ocr_unavailable.is_empty() {
            format!("No page has a text layer. The {ocr_label} OCR language pack is not available.")
        } else if !ocr_empty.is_empty() {
            format!("No page has extractable text. {ocr_label} OCR returned no text.")
        } else {
            "No page has extractable text.".to_string()
        };
        warnings.push(warning("NO_TEXT", &message));
    }
    let layout_message = if tables > 0 {
        format!(
            "{tables} simple table(s) were written as Markdown tables. Complex layout, merged cells, and multi-line cells are not reconstructed."
        )
    } else {
        "Layout and tables are not reconstructed; page text is kept.".to_string()
    };
    warnings.push(warning("LAYOUT_NOT_RECONSTRUCTED", &layout_message));

    let mut content = String::new();
    if !outline_entries.is_empty() {
        content.push_str("## Outline\n\n");
        for entry in &outline_entries {
            let depth = entry["depth"].as_u64().unwrap_or(0) as usize;
            let title = entry["title"].as_str().unwrap_or_default();
            content.push_str(&"  ".repeat(depth));
            if let Some(url) = entry["url"].as_str() {
                content.push_str(&format!(
                    "- [{}]({})\n",
                    link_label(title),
                    link_target(url)
                ));
            } else if let Some(page) = entry["page"].as_u64() {
                content.push_str(&format!(
                    "- [{}](#page-{page})\n",
                    link_label(title)
                ));
            } else {
                content.push_str(&format!("- {title}\n"));
            }
        }
        content.push('\n');
    }
    if !blocks.is_empty() {
        content.push_str(&blocks.join("\n\n"));
        content.push('\n');
    }
    if !image_entries.is_empty() {
        if !content.is_empty() {
            content.push_str("\n");
        }
        content.push_str("## Images\n\n");
        for entry in &image_entries {
            let page = entry["page"].as_u64().unwrap_or(0);
            let path = entry["path"].as_str().unwrap_or_default();
            content.push_str(&format!("- Page {page}: ![image]({path})\n"));
        }
    }
    if !link_entries.is_empty() {
        if !content.is_empty() {
            content.push_str("\n");
        }
        content.push_str("## Links\n\n");
        for entry in &link_entries {
            let page = entry["page"].as_u64().unwrap_or(0);
            let text = entry["text"].as_str().unwrap_or_default();
            if let Some(url) = entry["url"].as_str() {
                let target = link_target(url);
                if text.is_empty() || text == url {
                    content.push_str(&format!("- Page {page}: <{target}>\n"));
                } else {
                    content.push_str(&format!(
                        "- Page {page}: [{}]({target})\n",
                        link_label(text)
                    ));
                }
            } else if let Some(target) = entry["target_page"].as_u64() {
                let label = if text.is_empty() {
                    format!("Page {target}")
                } else {
                    link_label(text)
                };
                content.push_str(&format!(
                    "- Page {page}: [{label}](#page-{target})\n"
                ));
            }
        }
    }

    let mut summary = vec![format!(
        "PDF: {page_count} pages, {with_text} with a text layer, {} with OCR text, {} without text.",
        ocr_pages.len(),
        without_text.len()
    )];
    if let Some(ocr) = &ocr
        && !ocr_pages.is_empty()
    {
        summary.push(format!(
            "OCR engine: Windows.Media.Ocr ({ocr_label}, {}).",
            ocr.language()
        ));
    }
    if !ocr_unavailable.is_empty() {
        summary.push(format!(
            "OCR unavailable: install the {ocr_label} OCR language pack or choose the other OCR language."
        ));
    }
    if images_extracted > 0 {
        summary.push(format!("Images extracted: {images_extracted}."));
    }
    if images_failed > 0 {
        summary.push(format!("Images not extracted: {images_failed}."));
    }
    if !link_entries.is_empty() {
        summary.push(format!("Links extracted: {}.", link_entries.len()));
    }
    if links_failed > 0 {
        summary.push(format!("Links not extracted: {links_failed}."));
    }
    if !outline_entries.is_empty() {
        summary.push(format!(
            "Outline entries extracted: {}.",
            outline_entries.len()
        ));
    }
    if outline_failed > 0 {
        summary.push(format!("Outline entries not extracted: {outline_failed}."));
    }
    if tables > 0 {
        summary.push(format!("Tables reconstructed: {tables}."));
        summary.push(
            "Simple tables are written as Markdown; complex layout is not reconstructed."
                .to_string(),
        );
    } else {
        summary.push("Layout and tables are not reconstructed; page text is kept.".to_string());
    }

    let mut files = vec![OutputFile {
        path: "content.md".to_string(),
        bytes: content.into_bytes(),
    }];
    files.extend(image_files);
    let mut artifacts = vec![artifact("content", "content.md")];
    for entry in &image_entries {
        if let Some(path) = entry["path"].as_str() {
            artifacts.push(artifact("image", path));
        }
    }
    if !image_entries.is_empty() {
        let body = json!({
            "schema_version": 1,
            "page_count": page_count,
            "images": image_entries,
        });
        let mut bytes = serde_json::to_vec_pretty(&body).map_err(|error| invalid(&error.to_string()))?;
        bytes.push(b'\n');
        files.push(OutputFile {
            path: "metadata/images.json".to_string(),
            bytes,
        });
        artifacts.push(artifact("images", "metadata/images.json"));
    }

    Ok(Converted {
        files,
        artifacts,
        warnings,
        summary,
    })
}

/// One character on a PDF page with its box in page points.
struct PlacedChar {
    ch: char,
    x0: f32,
    x1: f32,
    center_y: f32,
    size: f32,
}

/// One cell of a visual line, positioned by its left and right edges.
#[derive(Clone)]
struct PlacedCell {
    text: String,
    x0: f32,
    x1: f32,
}

struct LayoutLine {
    chars: Vec<PlacedChar>,
    cells: Vec<PlacedCell>,
    center_y: f32,
    size: f32,
}

/// Rebuild a page with simple tables as Markdown tables. Lines in each table
/// must share column edges across at least two rows. Pages without such a
/// table return `None`, so their text stays exactly as PDFium returned it.
fn reconstruct_tables(text: &PdfPageText<'_>) -> Option<(String, usize)> {
    let mut placed: Vec<PlacedChar> = Vec::new();
    for character in text.chars().iter() {
        let Some(ch) = character.unicode_char() else {
            continue;
        };
        if matches!(ch, '\r' | '\n' | '\0') {
            continue;
        }
        let Ok(bounds) = character.loose_bounds() else {
            return None;
        };
        let x0 = bounds.left().value;
        let x1 = bounds.right().value;
        let y0 = bounds.bottom().value;
        let y1 = bounds.top().value;
        if ![x0, x1, y0, y1].iter().all(|value| value.is_finite()) {
            return None;
        }
        let size = character.scaled_font_size().value;
        let size = if size.is_finite() && size > 0.0 {
            size
        } else {
            (y1 - y0).max(1.0)
        };
        placed.push(PlacedChar {
            ch,
            x0: x0.min(x1),
            x1: x0.max(x1),
            center_y: (y0 + y1) / 2.0,
            size,
        });
    }
    if placed.is_empty() {
        return None;
    }

    placed.sort_by(|a, b| {
        b.center_y
            .partial_cmp(&a.center_y)
            .unwrap_or(Ordering::Equal)
            .then_with(|| a.x0.partial_cmp(&b.x0).unwrap_or(Ordering::Equal))
    });

    let mut lines: Vec<LayoutLine> = Vec::new();
    for character in placed {
        let joining = lines.iter_mut().rev().find(|line| {
            (character.center_y - line.center_y).abs()
                <= 0.5 * line.size.max(character.size).max(2.0)
        });
        if let Some(line) = joining {
            let count = line.chars.len() as f32;
            line.center_y = (line.center_y * count + character.center_y) / (count + 1.0);
            line.size = line.size.max(character.size);
            line.chars.push(character);
        } else {
            let center_y = character.center_y;
            let size = character.size;
            lines.push(LayoutLine {
                chars: vec![character],
                cells: Vec::new(),
                center_y,
                size,
            });
        }
    }
    lines.sort_by(|a, b| {
        b.center_y
            .partial_cmp(&a.center_y)
            .unwrap_or(Ordering::Equal)
    });
    for line in &mut lines {
        line.chars
            .sort_by(|a, b| a.x0.partial_cmp(&b.x0).unwrap_or(Ordering::Equal));
        line.cells = line_cells(&line.chars, line.size);
    }

    let table_blocks = find_table_blocks(&lines);
    if table_blocks.is_empty() {
        return None;
    }

    let mut blocks: Vec<String> = Vec::new();
    let mut paragraph: Vec<String> = Vec::new();
    let mut previous_center: Option<f32> = None;
    let mut previous_size = 10.0f32;
    let mut table_index = 0usize;
    let mut index = 0usize;
    while index < lines.len() {
        if table_index < table_blocks.len() && table_blocks[table_index].0 == index {
            flush_paragraph(&mut blocks, &mut paragraph);
            let (start, end) = table_blocks[table_index];
            let rows: Vec<Vec<String>> = lines[start..end]
                .iter()
                .map(|line| line.cells.iter().map(|cell| cell.text.clone()).collect())
                .collect();
            blocks.push(markdown_table(&rows));
            table_index += 1;
            index = end;
            previous_center = None;
            continue;
        }
        let line = &lines[index];
        let text = line_text(&line.chars, line.size);
        if !text.is_empty() {
            if let Some(previous) = previous_center
                && previous - line.center_y > 1.7 * previous_size.max(line.size)
            {
                flush_paragraph(&mut blocks, &mut paragraph);
            }
            paragraph.push(text);
            previous_center = Some(line.center_y);
            previous_size = line.size;
        }
        index += 1;
    }
    flush_paragraph(&mut blocks, &mut paragraph);

    let content = normalize_text(&blocks.join("\n\n"));
    Some((content, table_blocks.len()))
}

fn flush_paragraph(blocks: &mut Vec<String>, paragraph: &mut Vec<String>) {
    if !paragraph.is_empty() {
        blocks.push(paragraph.join("\n"));
        paragraph.clear();
    }
}

fn clean_line(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Join the characters of one line and add a space where separate text
/// objects leave a visible word gap without a space character.
fn line_text(chars: &[PlacedChar], size: f32) -> String {
    let word_gap = (size * 0.2).max(1.0);
    let mut out = String::new();
    let mut last_x1 = f32::NEG_INFINITY;
    for character in chars {
        if character.ch.is_whitespace() {
            if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
            last_x1 = last_x1.max(character.x1);
            continue;
        }
        if !out.is_empty() && character.x0 - last_x1 > word_gap && !out.ends_with(' ') {
            out.push(' ');
        }
        out.push(character.ch);
        last_x1 = last_x1.max(character.x1);
    }
    clean_line(&out)
}

/// Split one line into cells where a wide horizontal gap separates them.
fn line_cells(chars: &[PlacedChar], size: f32) -> Vec<PlacedCell> {
    let split_gap = (size * 1.0).max(6.0);
    let word_gap = (size * 0.2).max(1.0);
    let mut cells: Vec<PlacedCell> = Vec::new();
    let mut text = String::new();
    let mut start_x = 0.0f32;
    let mut end_x = 0.0f32;
    let mut last_x1 = f32::NEG_INFINITY;
    let mut started = false;
    for character in chars {
        if character.ch.is_whitespace() {
            if started && character.x0 - last_x1 > split_gap {
                push_cell(&mut cells, &mut text, start_x, end_x);
                started = false;
            }
            if started {
                if !text.ends_with(' ') {
                    text.push(' ');
                }
                end_x = end_x.max(character.x1);
            }
            last_x1 = last_x1.max(character.x1);
            continue;
        }
        if started && character.x0 - last_x1 > split_gap {
            push_cell(&mut cells, &mut text, start_x, end_x);
            started = false;
        }
        if !started {
            started = true;
            start_x = character.x0;
            end_x = character.x1;
            last_x1 = character.x1;
            text.push(character.ch);
            continue;
        }
        if character.x0 - last_x1 > word_gap && !text.ends_with(' ') {
            text.push(' ');
        }
        text.push(character.ch);
        last_x1 = last_x1.max(character.x1);
        end_x = end_x.max(character.x1);
    }
    push_cell(&mut cells, &mut text, start_x, end_x);
    cells
}

fn push_cell(cells: &mut Vec<PlacedCell>, text: &mut String, x0: f32, x1: f32) {
    let cleaned = clean_line(text);
    text.clear();
    if !cleaned.is_empty() {
        cells.push(PlacedCell {
            text: cleaned,
            x0,
            x1,
        });
    }
}

/// Reject blocks that look like multi-column running text. Lines of a column
/// layout have short cells and aligned edges, just like a table, but they
/// continue sentences: many cells start lowercase, end with a comma, or end
/// with a full stop. Long cells also stay as text.
fn block_looks_like_table(lines: &[LayoutLine]) -> bool {
    let mut total = 0usize;
    let mut alpha_cells = 0usize;
    let mut lowercase_cells = 0usize;
    let mut sentence_ends = 0usize;
    for line in lines {
        for cell in &line.cells {
            let text = cell.text.trim();
            if text.chars().count() > MAX_TABLE_CELL_CHARS
                || text.split_whitespace().count() > MAX_TABLE_CELL_WORDS
            {
                return false;
            }
            total += 1;
            if let Some(first) = text.chars().next()
                && first.is_alphabetic()
            {
                alpha_cells += 1;
                if first.is_lowercase() {
                    lowercase_cells += 1;
                }
            }
            match text.chars().last() {
                Some(',' | ';' | '-' | '\u{2013}' | '\u{2014}') => return false,
                Some('.' | '!' | '?') => sentence_ends += 1,
                _ => {}
            }
        }
    }
    if alpha_cells > 0 && lowercase_cells * 4 >= alpha_cells {
        return false;
    }
    if total > 0 && sentence_ends * 4 >= total {
        return false;
    }
    true
}

/// Find runs of at least three consecutive lines with the same cell count,
/// column edges, and table-like cell text. Each column may align by its left
/// edge or its right edge.
fn find_table_blocks(lines: &[LayoutLine]) -> Vec<(usize, usize)> {
    let mut blocks = Vec::new();
    let mut index = 0usize;
    while index < lines.len() {
        let first = &lines[index];
        if first.cells.len() < 2 {
            index += 1;
            continue;
        }
        let columns = first.cells.len();
        let tolerance = (first.size * 0.8).clamp(4.0, 12.0);
        let mut aligned_starts = vec![true; columns];
        let mut aligned_ends = vec![true; columns];
        let mut min_start: Vec<f32> = first.cells.iter().map(|cell| cell.x0).collect();
        let mut max_start = min_start.clone();
        let mut min_end: Vec<f32> = first.cells.iter().map(|cell| cell.x1).collect();
        let mut max_end = min_end.clone();
        let mut end = index + 1;
        while end < lines.len() {
            let line = &lines[end];
            if line.cells.len() != columns {
                break;
            }
            let mut next_starts = aligned_starts.clone();
            let mut next_ends = aligned_ends.clone();
            let mut start_ranges = Vec::with_capacity(columns);
            let mut end_ranges = Vec::with_capacity(columns);
            let mut ok = true;
            for column in 0..columns {
                let x0 = line.cells[column].x0;
                let x1 = line.cells[column].x1;
                let start_min = min_start[column].min(x0);
                let start_max = max_start[column].max(x0);
                let end_min = min_end[column].min(x1);
                let end_max = max_end[column].max(x1);
                let start_ok = aligned_starts[column] && start_max - start_min <= tolerance;
                let end_ok = aligned_ends[column] && end_max - end_min <= tolerance;
                if !start_ok && !end_ok {
                    ok = false;
                    break;
                }
                next_starts[column] = start_ok;
                next_ends[column] = end_ok;
                start_ranges.push((start_min, start_max));
                end_ranges.push((end_min, end_max));
            }
            if !ok {
                break;
            }
            aligned_starts = next_starts;
            aligned_ends = next_ends;
            for (column, (start_min, start_max)) in start_ranges.into_iter().enumerate() {
                min_start[column] = start_min;
                max_start[column] = start_max;
            }
            for (column, (end_min, end_max)) in end_ranges.into_iter().enumerate() {
                min_end[column] = end_min;
                max_end[column] = end_max;
            }
            end += 1;
        }
        let rows = end - index;
        let accepted = rows >= MIN_TABLE_ROWS && block_looks_like_table(&lines[index..end]);
        if accepted {
            blocks.push((index, end));
            index = end;
        } else {
            index += 1;
        }
    }
    blocks
}

/// Read the link annotations on one page. URL links and links to another page
/// in the same document are kept for the `## Links` section.
fn extract_page_links(
    page: &PdfPage<'_>,
    page_number: usize,
    entries: &mut Vec<Value>,
    failed: &mut usize,
) {
    let links = page.links();
    if links.is_empty() {
        return;
    }
    let text = page.text().ok();
    for link in links.iter() {
        let label = match (link.rect().ok(), text.as_ref()) {
            (Some(rect), Some(text)) => clean_line(&normalize_text(&text.inside_rect(rect))),
            _ => String::new(),
        };
        let mut url: Option<String> = None;
        let mut target_page: Option<usize> = None;
        if let Some(action) = link.action() {
            if let Some(uri_action) = action.as_uri_action() {
                if let Ok(value) = uri_action.uri() {
                    let value = value.trim();
                    if !value.is_empty() {
                        url = Some(value.to_string());
                    }
                }
            } else if let Some(local) = action.as_local_destination_action()
                && let Ok(destination) = local.destination()
                && let Ok(index) = destination.page_index()
            {
                target_page = usize::try_from(index + 1).ok();
            }
        }
        if url.is_none()
            && target_page.is_none()
            && let Some(destination) = link.destination()
            && let Ok(index) = destination.page_index()
        {
            target_page = usize::try_from(index + 1).ok();
        }
        if let Some(url) = url {
            entries.push(json!({
                "page": page_number,
                "text": label,
                "url": url,
            }));
        } else if let Some(target) = target_page {
            entries.push(json!({
                "page": page_number,
                "text": label,
                "target_page": target,
            }));
        } else {
            *failed += 1;
        }
    }
}

/// Read the document outline (bookmarks) in depth-first order. Entries with a
/// URL or a page destination become Markdown links; nested entries are
/// indented. Entries without a readable title or target are still written as
/// plain titles or counted as failed.
fn extract_outline(
    document: &PdfDocument<'_>,
    entries: &mut Vec<Value>,
    failed: &mut usize,
) {
    let bookmarks = document.bookmarks();
    let Some(root) = bookmarks.root() else {
        return;
    };
    let mut stack = vec![(root, 0usize)];
    let mut steps = 0usize;
    while let Some((bookmark, depth)) = stack.pop() {
        steps += 1;
        if steps > MAX_OUTLINE_ENTRIES * 4 {
            *failed += 1;
            break;
        }
        if depth > MAX_OUTLINE_DEPTH || entries.len() >= MAX_OUTLINE_ENTRIES {
            *failed += 1;
            continue;
        }
        let title = bookmark
            .title()
            .map(|value| clean_line(&normalize_text(&value)))
            .unwrap_or_default();
        let mut url: Option<String> = None;
        let mut page: Option<usize> = None;
        if let Some(action) = bookmark.action() {
            if let Some(uri_action) = action.as_uri_action() {
                if let Ok(value) = uri_action.uri() {
                    let value = value.trim();
                    if !value.is_empty() {
                        url = Some(value.to_string());
                    }
                }
            } else if let Some(local) = action.as_local_destination_action()
                && let Ok(destination) = local.destination()
                && let Ok(index) = destination.page_index()
            {
                page = usize::try_from(index + 1).ok();
            }
        }
        if url.is_none()
            && page.is_none()
            && let Some(destination) = bookmark.destination()
            && let Ok(index) = destination.page_index()
        {
            page = usize::try_from(index + 1).ok();
        }
        if !title.is_empty() {
            if let Some(url) = url {
                entries.push(json!({
                    "depth": depth,
                    "title": title,
                    "url": url,
                }));
            } else if let Some(page) = page {
                entries.push(json!({
                    "depth": depth,
                    "title": title,
                    "page": page,
                }));
            } else {
                entries.push(json!({
                    "depth": depth,
                    "title": title,
                }));
                *failed += 1;
            }
        } else {
            *failed += 1;
        }
        if let Some(sibling) = bookmark.next_sibling() {
            stack.push((sibling, depth));
        }
        if let Some(child) = bookmark.first_child() {
            stack.push((child, depth + 1));
        }
    }
}

/// Keep a Markdown link target on one line and stop a stray `)` from ending it.
fn link_target(url: &str) -> String {
    url.replace(' ', "%20")
        .replace('(', "%28")
        .replace(')', "%29")
}

fn link_label(text: &str) -> String {
    text.replace('[', "\\[").replace(']', "\\]")
}

/// Extract one embedded image. A JPEG stored as-is is copied directly; other
/// encodings are rendered through PDFium and written as PNG.
fn extract_image(
    image: &PdfPageImageObject<'_>,
    document: &PdfDocument<'_>,
    page: usize,
    files: &mut Vec<OutputFile>,
    entries: &mut Vec<Value>,
) -> Result<(), String> {
    // Check the declared pixel size before PDFium allocates a bitmap.
    let width = image
        .width()
        .ok()
        .and_then(|value| u32::try_from(value).ok())
        .filter(|value| *value > 0)
        .ok_or_else(|| "the image has no valid width".to_string())?;
    let height = image
        .height()
        .ok()
        .and_then(|value| u32::try_from(value).ok())
        .filter(|value| *value > 0)
        .ok_or_else(|| "the image has no valid height".to_string())?;
    if width > MAX_IMAGE_SIDE
        || height > MAX_IMAGE_SIDE
        || u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS
    {
        return Err(format!("the image is too large ({width}x{height})"));
    }

    let index = files.len() + 1;
    if let Ok(raw) = image.get_raw_image_data()
        && raw.len() > 3
        && raw.starts_with(&[0xFF, 0xD8, 0xFF])
        && raw.len() <= MAX_IMAGE_BYTES
    {
        let path = format!("images/image_{index}.jpg");
        files.push(OutputFile {
            path: path.clone(),
            bytes: raw,
        });
        entries.push(json!({
            "page": page,
            "path": path,
            "width": width,
            "height": height,
            "format": "jpg",
        }));
        return Ok(());
    }

    let bitmap = image.get_processed_bitmap(document).map_err(|error| describe(&error))?;
    let rendered_width = u32::try_from(bitmap.width()).map_err(|_| "the image has no width")?;
    let rendered_height = u32::try_from(bitmap.height()).map_err(|_| "the image has no height")?;
    if rendered_width == 0 || rendered_height == 0 {
        return Err("the image has no pixels".to_string());
    }
    if rendered_width > MAX_IMAGE_SIDE
        || rendered_height > MAX_IMAGE_SIDE
        || u64::from(rendered_width) * u64::from(rendered_height) > MAX_IMAGE_PIXELS
    {
        return Err(format!(
            "the image is too large ({rendered_width}x{rendered_height})"
        ));
    }
    let rgba = bitmap.as_rgba_bytes();
    let bytes = encode_png(&rgba, rendered_width, rendered_height)?;
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err("the PNG image is larger than the size limit".to_string());
    }
    let path = format!("images/image_{index}.png");
    files.push(OutputFile {
        path: path.clone(),
        bytes,
    });
    entries.push(json!({
        "page": page,
        "path": path,
        "width": rendered_width,
        "height": rendered_height,
        "format": "png",
    }));
    Ok(())
}

fn encode_png(rgba: &[u8], width: u32, height: u32) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|error| error.to_string())?;
        writer
            .write_image_data(rgba)
            .map_err(|error| error.to_string())?;
        writer.finish().map_err(|error| error.to_string())?;
    }
    Ok(out)
}

fn recognize_page(page: &PdfPage<'_>, ocr: &Recognizer) -> Result<String, String> {
    let (target_width, target_height) = ocr_render_size(page)?;
    let config = PdfRenderConfig::new().set_target_size(target_width, target_height);
    let bitmap = page
        .render_with_config(&config)
        .map_err(|error| describe(&error))?;
    let width = u32::try_from(bitmap.width()).map_err(|_| "the page bitmap has no width")?;
    let height = u32::try_from(bitmap.height()).map_err(|_| "the page bitmap has no height")?;
    if width == 0
        || height == 0
        || width > MAX_PAGE_RENDER_SIDE
        || height > MAX_PAGE_RENDER_SIDE
        || u64::from(width) * u64::from(height) > MAX_PAGE_RENDER_PIXELS
    {
        return Err(format!(
            "the page bitmap is too large ({width}x{height})"
        ));
    }
    let rgba = bitmap.as_rgba_bytes();
    let text = ocr.recognize(&rgba, width, height)?;
    Ok(normalize_text(&text))
}

/// Compute the OCR bitmap size from the page size and keep it inside the
/// pixel limit before PDFium allocates the bitmap.
fn ocr_render_size(page: &PdfPage<'_>) -> Result<(i32, i32), String> {
    let page_width = f64::from(page.width().value);
    let page_height = f64::from(page.height().value);
    if !page_width.is_finite()
        || !page_height.is_finite()
        || page_width <= 0.0
        || page_height <= 0.0
    {
        return Err("the page has no valid size".to_string());
    }
    let mut width = f64::from(OCR_RENDER_WIDTH);
    let mut height = (width * page_height / page_width).round();
    if height > f64::from(OCR_MAX_RENDER_HEIGHT) {
        height = f64::from(OCR_MAX_RENDER_HEIGHT);
        width = (height * page_width / page_height).round();
    }
    let width = width.round().clamp(1.0, f64::from(MAX_PAGE_RENDER_SIDE));
    let height = height.round().clamp(1.0, f64::from(MAX_PAGE_RENDER_SIDE));
    let target_width = width as i32;
    let target_height = height as i32;
    if u64::from(target_width as u32) * u64::from(target_height as u32) > MAX_PAGE_RENDER_PIXELS {
        return Err(format!(
            "the page render is too large ({target_width}x{target_height})"
        ));
    }
    Ok((target_width, target_height))
}

fn load_engine() -> Result<Pdfium, ConvertError> {
    let path = library_path().ok_or_else(|| ConvertError::PdfEngineMissing {
        message: format!(
            "pdfium.dll was not found next to the app or in vendor/pdfium. Set AI_CONTEXT_PDFIUM_DLL to its full path."
        ),
    })?;

    let bindings = Pdfium::bind_to_library(&path).map_err(|error| {
        ConvertError::PdfEngineMissing {
            message: format!("could not load '{}': {error}", path.display()),
        }
    })?;
    Ok(Pdfium::new(bindings))
}

/// Find the DLL in this order: explicit environment variable, next to the
/// app, the app resources folder, then the development vendor folder.
fn library_path() -> Option<PathBuf> {
    let mut candidates = Vec::new();

    if let Some(path) = env::var_os("AI_CONTEXT_PDFIUM_DLL") {
        candidates.push(PathBuf::from(path));
    }

    if let Ok(executable) = env::current_exe()
        && let Some(directory) = executable.parent()
    {
        candidates.push(directory.join(PDFIUM_LIBRARY));
        candidates.push(directory.join("resources").join(PDFIUM_LIBRARY));
    }

    candidates.push(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("vendor")
            .join("pdfium")
            .join(PDFIUM_LIBRARY),
    );

    candidates.into_iter().find(|path| path.is_file())
}

fn page_list(pages: &[usize]) -> String {
    const LIMIT: usize = 20;
    let shown: Vec<String> = pages.iter().take(LIMIT).map(usize::to_string).collect();
    if pages.len() > LIMIT {
        format!("{} and {} more", shown.join(", "), pages.len() - LIMIT)
    } else {
        shown.join(", ")
    }
}

fn normalize_text(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n").replace('\0', "");
    let mut out = String::new();
    let mut blank = false;

    for line in normalized.lines() {
        let line = line.trim_end();
        if line.trim().is_empty() {
            if !out.is_empty() && !blank {
                out.push('\n');
                blank = true;
            }
        } else {
            out.push_str(line);
            out.push('\n');
            blank = false;
        }
    }
    out.trim().to_string()
}

/// Keep error text short and free of raw addresses.
fn describe(error: &impl std::fmt::Display) -> String {
    let message = error.to_string();
    let message = message.split_whitespace().collect::<Vec<_>>().join(" ");
    if message.chars().count() > 300 {
        let short: String = message.chars().take(300).collect();
        format!("{short}...")
    } else {
        message
    }
}

fn invalid(message: &str) -> ConvertError {
    ConvertError::InvalidPdf {
        message: message.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_line_endings_and_blank_runs() {
        assert_eq!(
            normalize_text("Halo\r\n\r\n\r\nDunia\r\n"),
            "Halo\n\nDunia"
        );
        assert_eq!(normalize_text("\n \n"), "");
    }

    #[test]
    fn lists_pages_with_a_limit() {
        let pages: Vec<usize> = (1..=25).collect();
        assert_eq!(page_list(&pages), "1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20 and 5 more");
    }

    fn layout_line(cells: &[(&str, f32, f32)], y: f32) -> LayoutLine {
        LayoutLine {
            chars: Vec::new(),
            cells: cells
                .iter()
                .map(|(text, x0, x1)| PlacedCell {
                    text: text.to_string(),
                    x0: *x0,
                    x1: *x1,
                })
                .collect(),
            center_y: y,
            size: 10.0,
        }
    }

    #[test]
    fn detects_tables_but_not_two_column_prose() {
        let two_column_table = vec![
            layout_line(&[("Nama", 72.0, 102.0), ("Nilai", 200.0, 226.0)], 700.0),
            layout_line(&[("Jakarta", 72.0, 111.0), ("120", 200.0, 216.0)], 684.0),
            layout_line(&[("Bandung", 72.0, 114.0), ("95", 200.0, 208.0)], 668.0),
        ];
        assert_eq!(find_table_blocks(&two_column_table), vec![(0, 3)]);

        let three_column_table = vec![
            layout_line(
                &[("Kota", 72.0, 97.0), ("Q1", 150.0, 162.0), ("Nilai", 220.0, 246.0)],
                700.0,
            ),
            layout_line(
                &[("Jakarta", 72.0, 111.0), ("10", 150.0, 162.0), ("120", 220.0, 236.0)],
                684.0,
            ),
            layout_line(
                &[("Bandung", 72.0, 114.0), ("20", 150.0, 162.0), ("95", 220.0, 231.0)],
                668.0,
            ),
        ];
        assert_eq!(find_table_blocks(&three_column_table), vec![(0, 3)]);

        let two_column_prose = vec![
            layout_line(
                &[
                    ("Paragraf pertama pada kolom kiri ini cukup panjang", 72.0, 250.0),
                    ("Paragraf kedua pada kolom kanan juga panjang", 300.0, 500.0),
                ],
                700.0,
            ),
            layout_line(
                &[
                    ("Lanjutan teks kolom kiri yang masih panjang", 72.0, 250.0),
                    ("Lanjutan teks kolom kanan yang masih panjang", 300.0, 500.0),
                ],
                684.0,
            ),
            layout_line(
                &[
                    ("Baris terakhir kolom kiri yang panjang", 72.0, 250.0),
                    ("Baris terakhir kolom kanan yang panjang", 300.0, 500.0),
                ],
                668.0,
            ),
        ];
        assert!(find_table_blocks(&two_column_prose).is_empty());
    }

    #[test]
    fn rejects_short_blocks_multi_column_prose_and_long_cells() {
        let two_row_table = vec![
            layout_line(
                &[("Kota", 72.0, 97.0), ("Q1", 150.0, 162.0), ("Nilai", 220.0, 246.0)],
                700.0,
            ),
            layout_line(
                &[("Jakarta", 72.0, 111.0), ("10", 150.0, 162.0), ("120", 220.0, 236.0)],
                684.0,
            ),
        ];
        assert!(find_table_blocks(&two_row_table).is_empty());

        let two_column_prose = vec![
            layout_line(
                &[
                    ("Laporan tahunan ini memuat", 60.0, 200.0),
                    ("kegiatan utama perusahaan", 330.0, 470.0),
                ],
                700.0,
            ),
            layout_line(
                &[
                    ("selama satu tahun berjalan", 60.0, 200.0),
                    ("beserta rencana kerja yang", 330.0, 470.0),
                ],
                684.0,
            ),
            layout_line(
                &[
                    ("sudah disetujui direksi.", 60.0, 200.0),
                    ("termasuk proyeksi tahun.", 330.0, 470.0),
                ],
                668.0,
            ),
        ];
        assert!(find_table_blocks(&two_column_prose).is_empty());

        let three_column_prose = vec![
            layout_line(
                &[
                    ("Laporan tahunan memuat", 50.0, 160.0),
                    ("ringkasan kegiatan utama", 220.0, 330.0),
                    ("perusahaan selama tahun", 390.0, 500.0),
                ],
                700.0,
            ),
            layout_line(
                &[
                    ("berjalan dengan baik,", 50.0, 160.0),
                    ("hasil usaha dan kondisi", 220.0, 330.0),
                    ("keuangan perusahaan yang", 390.0, 500.0),
                ],
                684.0,
            ),
            layout_line(
                &[
                    ("kata direktur utama.", 50.0, 160.0),
                    ("dicatat pada semester", 220.0, 330.0),
                    ("pertama tahun ini.", 390.0, 500.0),
                ],
                668.0,
            ),
        ];
        assert!(find_table_blocks(&three_column_prose).is_empty());

        let long_cells = vec![
            layout_line(
                &[
                    ("Nama", 50.0, 90.0),
                    ("Alamat kantor pusat perusahaan cabang Jakarta", 220.0, 480.0),
                    ("Keterangan", 540.0, 620.0),
                ],
                700.0,
            ),
            layout_line(
                &[
                    ("Budi", 50.0, 80.0),
                    ("Jalan Merdeka", 220.0, 300.0),
                    ("Sudah diperiksa", 540.0, 650.0),
                ],
                684.0,
            ),
            layout_line(
                &[
                    ("Siti", 50.0, 80.0),
                    ("Jalan Sudirman", 220.0, 310.0),
                    ("Belum diperiksa", 540.0, 650.0),
                ],
                668.0,
            ),
        ];
        assert!(find_table_blocks(&long_cells).is_empty());
    }
}
