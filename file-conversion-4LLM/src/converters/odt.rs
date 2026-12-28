use std::collections::{HashMap, HashSet};
use std::io::Cursor;

use serde_json::json;
use zip::ZipArchive;

use crate::converters::embedded::{EmbeddedOutcome, EmbeddedStore, MAX_EMBEDDED_PART};
use crate::converters::{
    Converted, OutputFile, alpha_label, artifact, markdown_table, roman_numeral, warning,
    write_csv,
};
use crate::error::ConvertError;
use crate::manifest::OcrLanguage;
use crate::ooxml::{self, MediaOutcome, MediaStore};
use crate::staging::sanitize_stem;
use crate::xmltree::{self, Element, Node};

/// Largest number of rows or columns written for one ODT table.
const MAX_TABLE_ROWS: usize = 5_000;
const MAX_TABLE_COLUMNS: usize = 200;
/// Largest repeat count taken from `table:number-*-repeated`.
const MAX_REPEAT: usize = 1_000;
/// Stop expanding nested table structure beyond this depth. Deeper tables
/// keep their text as one flattened line.
const MAX_TABLE_DEPTH: usize = 8;

/// Convert one ODT text document into Markdown, tables, images, and embedded
/// objects.
pub(crate) fn convert(
    bytes: &[u8],
    ocr_language: OcrLanguage,
) -> Result<Converted, ConvertError> {
    convert_at_depth(bytes, ocr_language, 0)
}

pub(crate) fn convert_at_depth(
    bytes: &[u8],
    ocr_language: OcrLanguage,
    depth: usize,
) -> Result<Converted, ConvertError> {
    let mut zip = ZipArchive::new(Cursor::new(bytes))
        .map_err(|error| invalid(&format!("file is not a readable ZIP archive: {error}")))?;

    if let Some(mime) = ooxml::part_text(&mut zip, "mimetype").map_err(|error| invalid(&error))?
        && !mime.to_ascii_lowercase().contains("opendocument.text")
    {
        return Err(invalid(
            "the file is not an OpenDocument text document; convert it to ODT or DOCX first",
        ));
    }

    let content = ooxml::part_text(&mut zip, "content.xml")
        .map_err(|error| invalid(&error))?
        .ok_or_else(|| invalid("content.xml is missing; this is not an ODT document"))?;
    let root = xmltree::parse(&content)
        .map_err(|error| invalid(&format!("content.xml is not valid XML: {error}")))?;
    let document = root
        .child("document-content")
        .ok_or_else(|| invalid("the package has no office:document-content root"))?;
    let body = document
        .child("body")
        .ok_or_else(|| invalid("the document has no office:body"))?;
    let text = body
        .child("text")
        .ok_or_else(|| invalid("the document has no office:text body"))?;

    let mut list_styles = HashMap::new();
    collect_list_styles(&document, &mut list_styles);
    let mut text_styles = HashMap::new();
    collect_text_styles(&document, &mut text_styles);
    let styles_root = ooxml::part_text(&mut zip, "styles.xml")
        .map_err(|error| invalid(&error))?
        .and_then(|styles| xmltree::parse(&styles).ok());
    if let Some(root) = &styles_root
        && let Some(document_styles) = root.child("document-styles")
    {
        collect_list_styles(document_styles, &mut list_styles);
        collect_text_styles(document_styles, &mut text_styles);
    }

    let mut renderer = Renderer {
        part: "content.xml".to_string(),
        media: MediaStore::default(),
        list_styles,
        text_styles,
        blocks: Vec::new(),
        paragraphs: 0,
        headings: 0,
        list_items: 0,
        non_decimal_lists: 0,
        merged_cells: false,
        nested_tables: 0,
        tables: 0,
        footnotes: Vec::new(),
        endnotes: Vec::new(),
        comments: Vec::new(),
        missing_images: 0,
        embedded: EmbeddedStore::default(),
        ocr_language,
        depth,
    };
    renderer.blocks(&mut zip, text)?;
    let mut header_blocks: Vec<String> = Vec::new();
    let mut footer_blocks: Vec<String> = Vec::new();
    let mut headers_extracted = 0usize;
    let mut footers_extracted = 0usize;
    let mut header_footer_failures = 0usize;
    let mut seen_headers: HashSet<String> = HashSet::new();
    let mut seen_footers: HashSet<String> = HashSet::new();
    if let Some(root) = &styles_root
        && let Some(master_styles) = root
            .child("document-styles")
            .and_then(|document_styles| document_styles.child("master-styles"))
    {
        for master in master_styles.children_named("master-page") {
            for node in &master.children {
                let Node::Element(element) = node else {
                    continue;
                };
                let (target, seen, extracted) = match element.name.as_str() {
                    "header" | "header-left" => {
                        (&mut header_blocks, &mut seen_headers, &mut headers_extracted)
                    }
                    "footer" | "footer-left" => {
                        (&mut footer_blocks, &mut seen_footers, &mut footers_extracted)
                    }
                    _ => continue,
                };
                match renderer.render_fragment(&mut zip, "styles.xml", element) {
                    Ok(blocks) if !blocks.is_empty() => {
                        let key = blocks.join("\n\n");
                        if seen.insert(key) {
                            *extracted += 1;
                            target.extend(blocks);
                        }
                    }
                    Ok(_) => {}
                    Err(_) => header_footer_failures += 1,
                }
            }
        }
    }

    let mut warnings = Vec::new();
    if renderer.non_decimal_lists > 0 {
        warnings.push(warning(
            "LIST_FORMAT_SIMPLIFIED",
            &format!(
                "{} ordered list level(s) use an unsupported number format; the list items were written with decimal numbers.",
                renderer.non_decimal_lists
            ),
        ));
    }
    if renderer.merged_cells {
        warnings.push(warning(
            "MERGED_CELLS_FLATTENED",
            "Merged table cells are written as separate cells; merge ranges are not kept.",
        ));
    }
    if renderer.nested_tables > 0 {
        warnings.push(warning(
            "NESTED_TABLE_FLATTENED",
            &format!(
                "{} nested table(s) were flattened into the containing cell; their table structure is not kept.",
                renderer.nested_tables
            ),
        ));
    }
    if renderer.missing_images > 0 {
        warnings.push(warning(
            "IMAGE_NOT_EXTRACTED",
            &format!(
                "{} image reference(s) could not be resolved inside the document.",
                renderer.missing_images
            ),
        ));
    }
    if renderer.media.skipped > 0 {
        warnings.push(warning(
            "MEDIA_TYPE_SKIPPED",
            &format!(
                "{} embedded media file(s) have a type this stage does not copy.",
                renderer.media.skipped
            ),
        ));
    }
    if header_footer_failures > 0 {
        warnings.push(warning(
            "HEADERS_FOOTERS_NOT_EXTRACTED",
            &format!(
                "{header_footer_failures} header/footer section(s) could not be read; their text is missing."
            ),
        ));
    }
    if renderer.embedded.skipped > 0 {
        warnings.push(warning(
            "EMBEDDED_OBJECTS_SKIPPED",
            &format!(
                "{} embedded object(s) could not be extracted (missing data or over the size or count limit); their surrounding text is kept.",
                renderer.embedded.skipped
            ),
        ));
    }
    if renderer.embedded.not_converted > 0 {
        warnings.push(warning(
            "EMBEDDED_OBJECTS_NOT_CONVERTED",
            &format!(
                "{} embedded file(s) were copied to embeddings/ but not converted to text.",
                renderer.embedded.not_converted
            ),
        ));
    }
    warnings.extend(renderer.embedded.warnings.iter().cloned());

    let mut content = renderer.blocks.join("\n\n");
    if !header_blocks.is_empty() {
        if !content.is_empty() {
            content.push_str("\n\n");
        }
        content.push_str("## Header\n\n");
        content.push_str(&header_blocks.join("\n\n"));
    }
    if !footer_blocks.is_empty() {
        if !content.is_empty() {
            content.push_str("\n\n");
        }
        content.push_str("## Footer\n\n");
        content.push_str(&footer_blocks.join("\n\n"));
    }
    if !renderer.footnotes.is_empty() {
        if !content.is_empty() {
            content.push_str("\n\n");
        }
        content.push_str("## Footnotes\n\n");
        for (index, note) in renderer.footnotes.iter().enumerate() {
            if index > 0 {
                content.push_str("\n\n");
            }
            content.push_str(&format!("[^{}]: {note}", index + 1));
        }
    }
    if !renderer.endnotes.is_empty() {
        if !content.is_empty() {
            content.push_str("\n\n");
        }
        content.push_str("## Endnotes\n\n");
        for (index, note) in renderer.endnotes.iter().enumerate() {
            if index > 0 {
                content.push_str("\n\n");
            }
            content.push_str(&format!("[^e{}]: {note}", index + 1));
        }
    }
    if !renderer.comments.is_empty() {
        if !content.is_empty() {
            content.push_str("\n\n");
        }
        content.push_str("## Comments\n\n");
        for (index, comment) in renderer.comments.iter().enumerate() {
            if index > 0 {
                content.push_str("\n\n");
            }
            content.push_str(&format!("[^c{}]: {comment}", index + 1));
        }
    }
    if !content.is_empty() {
        content.push('\n');
    }
    if content.trim().is_empty() {
        warnings.push(warning(
            "NO_TEXT",
            "No narrative text was found in the document.",
        ));
    }

    let images: Vec<String> = renderer
        .media
        .files
        .iter()
        .map(|file| file.path.clone())
        .collect();
    let embedded_summary = renderer.embedded.summary();
    let embedded_metadata = renderer
        .embedded
        .metadata_file()
        .map_err(|error| invalid(&error))?;
    let has_embedded_metadata = embedded_metadata.is_some();
    let mut files = vec![OutputFile {
        path: "content.md".to_string(),
        bytes: content.into_bytes(),
    }];
    files.extend(renderer.media.files);
    files.extend(renderer.embedded.files);
    if let Some(file) = embedded_metadata {
        files.push(file);
    }

    let mut artifacts = vec![artifact("content", "content.md")];
    for path in &images {
        artifacts.push(artifact("image", path));
    }
    artifacts.extend(renderer.embedded.artifacts);
    if has_embedded_metadata {
        artifacts.push(artifact("embeddings", "metadata/embeddings.json"));
    }

    let mut summary = vec![format!(
        "Document: {} paragraphs, {} headings, {} list item(s), {} tables, {} images.",
        renderer.paragraphs,
        renderer.headings,
        renderer.list_items,
        renderer.tables,
        images.len()
    )];
    if !renderer.footnotes.is_empty() || !renderer.endnotes.is_empty() {
        summary.push(format!(
            "Footnotes extracted: {}, endnotes extracted: {}.",
            renderer.footnotes.len(),
            renderer.endnotes.len()
        ));
    }
    if !renderer.comments.is_empty() {
        summary.push(format!(
            "Comments extracted: {}.",
            renderer.comments.len()
        ));
    }
    if !header_blocks.is_empty() || !footer_blocks.is_empty() {
        summary.push(format!(
            "Headers extracted: {headers_extracted}, footers extracted: {footers_extracted}."
        ));
    }
    if let Some(line) = embedded_summary {
        summary.push(line);
    }

    Ok(Converted {
        files,
        artifacts,
        warnings,
        summary,
    })
}

#[derive(Clone, Default)]
struct ListStyleInfo {
    ordered: bool,
    levels: HashMap<u32, ListLevel>,
}

#[derive(Clone)]
struct ListLevel {
    start: usize,
    num_format: String,
    prefix: String,
    suffix: String,
}

/// Collect list styles by name, including the start value and number format
/// of each ordered list level.
fn collect_list_styles(document: &Element, styles: &mut HashMap<String, ListStyleInfo>) {
    for container in ["automatic-styles", "styles"] {
        let Some(parent) = document.child(container) else {
            continue;
        };
        for style in parent.children_named("list-style") {
            let Some(name) = style.attr("name") else {
                continue;
            };
            let entry = styles.entry(name.to_string()).or_default();
            for level in style.children_named("list-level-style-number") {
                entry.ordered = true;
                let number = level
                    .attr("level")
                    .and_then(|value| value.parse::<u32>().ok())
                    .unwrap_or(1)
                    .max(1);
                let start = level
                    .attr("start-value")
                    .and_then(|value| value.parse::<usize>().ok())
                    .unwrap_or(1)
                    .max(1);
                let num_format = level.attr("num-format").unwrap_or("1").to_string();
                // LibreOffice also writes `loext:num-list-format` (for example
                // `Bab %1%)`). Use it when prefix or suffix is missing, which
                // is how LibreOffice stores a custom label with an empty suffix.
                let loext = level
                    .attr("num-list-format")
                    .and_then(split_list_format);
                let prefix = level
                    .attr("num-prefix")
                    .map(str::to_string)
                    .unwrap_or_else(|| loext.map(|(prefix, _)| prefix.to_string()).unwrap_or_default());
                let suffix = level
                    .attr("num-suffix")
                    .map(str::to_string)
                    .or_else(|| loext.map(|(_, suffix)| suffix.to_string()))
                    .unwrap_or_else(|| ".".to_string());
                entry.levels.entry(number).or_insert(ListLevel {
                    start,
                    num_format,
                    prefix,
                    suffix,
                });
            }
        }
    }
}

#[derive(Clone, Default)]
struct TextStyle {
    parent: Option<String>,
    bold: Option<bool>,
    italic: Option<bool>,
    strike: Option<bool>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Emphasis {
    bold: bool,
    italic: bool,
    strike: bool,
}

/// Collect character styles and their formatting properties by style name.
fn collect_text_styles(document: &Element, styles: &mut HashMap<String, TextStyle>) {
    for container in ["automatic-styles", "styles"] {
        let Some(parent) = document.child(container) else {
            continue;
        };
        for style in parent.children_named("style") {
            let Some(name) = style.attr("name") else {
                continue;
            };
            let mut info = TextStyle {
                parent: style.attr("parent-style-name").map(str::to_string),
                ..TextStyle::default()
            };
            if let Some(properties) = style.child("text-properties") {
                if let Some(weight) = properties.attr("font-weight") {
                    info.bold = Some(is_bold_weight(weight));
                }
                if let Some(value) = properties.attr("font-style") {
                    info.italic = Some(
                        value.eq_ignore_ascii_case("italic")
                            || value.eq_ignore_ascii_case("oblique"),
                    );
                }
                if let Some(value) = properties
                    .attr("text-line-through-style")
                    .or_else(|| properties.attr("text-line-through-type"))
                {
                    info.strike = Some(!value.eq_ignore_ascii_case("none"));
                }
            }
            styles.insert(name.to_string(), info);
        }
    }
}

fn is_bold_weight(value: &str) -> bool {
    if value.eq_ignore_ascii_case("bold") {
        return true;
    }
    value
        .parse::<u32>()
        .is_ok_and(|weight| weight >= 600)
}

fn resolve_text_style(styles: &HashMap<String, TextStyle>, name: &str) -> TextStyle {
    let mut chain: Vec<&TextStyle> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut current = Some(name.to_string());
    while let Some(name) = current {
        if !seen.insert(name.clone()) {
            break;
        }
        let Some(style) = styles.get(&name) else {
            break;
        };
        chain.push(style);
        current = style.parent.clone();
    }
    let mut resolved = TextStyle::default();
    for style in chain.iter().rev() {
        if let Some(value) = style.bold {
            resolved.bold = Some(value);
        }
        if let Some(value) = style.italic {
            resolved.italic = Some(value);
        }
        if let Some(value) = style.strike {
            resolved.strike = Some(value);
        }
    }
    resolved
}

/// Wrap the non-space core of a run with the markers added by its span style.
fn wrap_emphasis(text: &str, inherited: Emphasis, effective: Emphasis) -> String {
    let bold = effective.bold && !inherited.bold;
    let italic = effective.italic && !inherited.italic;
    let strike = effective.strike && !inherited.strike;
    if (!bold && !italic && !strike) || text.trim().is_empty() {
        return text.to_string();
    }
    let leading_len = text.len() - text.trim_start().len();
    let rest = &text[leading_len..];
    let trailing_len = rest.len() - rest.trim_end().len();
    let core = &rest[..rest.len() - trailing_len];
    let mut wrapped = core.to_string();
    if italic {
        wrapped = format!("*{wrapped}*");
    }
    if bold {
        wrapped = format!("**{wrapped}**");
    }
    if strike {
        wrapped = format!("~~{wrapped}~~");
    }
    format!(
        "{}{}{}",
        &text[..leading_len],
        wrapped,
        &rest[rest.len() - trailing_len..]
    )
}

struct Renderer {
    part: String,
    media: MediaStore,
    list_styles: HashMap<String, ListStyleInfo>,
    text_styles: HashMap<String, TextStyle>,
    blocks: Vec<String>,
    paragraphs: usize,
    headings: usize,
    list_items: usize,
    non_decimal_lists: usize,
    merged_cells: bool,
    nested_tables: usize,
    tables: usize,
    footnotes: Vec<String>,
    endnotes: Vec<String>,
    comments: Vec<String>,
    missing_images: usize,
    embedded: EmbeddedStore,
    ocr_language: OcrLanguage,
    depth: usize,
}

impl Renderer {
    fn render_fragment(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        part: &str,
        fragment: &Element,
    ) -> Result<Vec<String>, ConvertError> {
        let saved_part = std::mem::replace(&mut self.part, part.to_string());
        let saved_blocks = std::mem::take(&mut self.blocks);
        let outcome = self.blocks(zip, fragment);
        let blocks = std::mem::replace(&mut self.blocks, saved_blocks);
        self.part = saved_part;
        outcome?;
        Ok(blocks)
    }

    fn blocks(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        parent: &Element,
    ) -> Result<(), ConvertError> {
        for node in &parent.children {
            let Node::Element(element) = node else {
                continue;
            };
            match element.name.as_str() {
                "h" => self.heading(zip, element)?,
                "p" => self.paragraph(zip, element)?,
                "list" => self.list(zip, element, 0)?,
                "table" => self.table(zip, element)?,
                "section" | "index-body" | "text" | "body" => self.blocks(zip, element)?,
                "note" => {
                    let marker = self.note(zip, element)?;
                    if !marker.is_empty() {
                        self.blocks.push(marker);
                        self.paragraphs += 1;
                    }
                }
                "annotation" => {
                    let marker = self.annotation_marker(zip, element)?;
                    if !marker.is_empty() {
                        self.blocks.push(marker);
                        self.paragraphs += 1;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn heading(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        element: &Element,
    ) -> Result<(), ConvertError> {
        let level = element
            .attr("outline-level")
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(1)
            .clamp(1, 6);
        let text = self.inline(zip, element)?;
        let text = text.trim();
        if !text.is_empty() {
            self.blocks
                .push(format!("{} {}", "#".repeat(level), text));
            self.headings += 1;
        }
        Ok(())
    }

    fn paragraph(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        element: &Element,
    ) -> Result<(), ConvertError> {
        let text = self.inline(zip, element)?;
        let text = text.trim();
        if !text.is_empty() {
            self.blocks.push(text.to_string());
            self.paragraphs += 1;
        }
        Ok(())
    }

    fn list(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        list: &Element,
        depth: usize,
    ) -> Result<(), ConvertError> {
        let indent = " ".repeat(depth * 2);
        let style = list
            .attr("style-name")
            .and_then(|name| self.list_styles.get(name))
            .cloned();
        let level_number = (depth + 1) as u32;
        let level = style
            .as_ref()
            .and_then(|style| style.levels.get(&level_number));
        let ordered = level.is_some()
            || style
                .as_ref()
                .map(|style| style.ordered && style.levels.is_empty())
                .unwrap_or(false);
        let number_format = level.map(|level| level.num_format.as_str()).unwrap_or("1");
        let prefix = level.map(|level| level.prefix.as_str()).unwrap_or("");
        let suffix = level.map(|level| level.suffix.as_str()).unwrap_or(".");
        if ordered && odt_list_marker(number_format, 1).is_none() {
            self.non_decimal_lists += 1;
        }
        let mut counter = list
            .attr("start-value")
            .and_then(|value| value.parse::<usize>().ok())
            .filter(|value| *value > 0)
            .or_else(|| level.map(|level| level.start))
            .unwrap_or(1);

        for item in list.children_named("list-item") {
            if ordered
                && let Some(value) = item
                    .attr("start-value")
                    .and_then(|value| value.parse::<usize>().ok())
                    .filter(|value| *value > 0)
            {
                counter = value;
            }
            let mut wrote_item = false;
            for node in &item.children {
                let Node::Element(element) = node else {
                    continue;
                };
                match element.name.as_str() {
                    "p" | "h" => {
                        let text = self.inline(zip, element)?;
                        let text = text.trim();
                        if !text.is_empty() {
                            if ordered {
                                let label = odt_list_marker(number_format, counter)
                                    .unwrap_or_else(|| counter.to_string());
                                let marker = format!("{prefix}{label}{suffix}");
                                self.blocks.push(format!("{indent}{marker} {text}"));
                                wrote_item = true;
                            } else {
                                self.blocks.push(format!("{indent}- {text}"));
                            }
                            self.list_items += 1;
                        }
                    }
                    "list" => self.list(zip, element, depth + 1)?,
                    "table" => self.table(zip, element)?,
                    _ => {}
                }
            }
            if ordered && wrote_item {
                counter += 1;
            }
        }
        Ok(())
    }

    fn table(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        table: &Element,
    ) -> Result<(), ConvertError> {
        let rows = self.table_rows(zip, table, 0)?;
        let rendered = markdown_table(&rows);
        if !rendered.is_empty() {
            self.blocks.push(rendered);
            self.tables += 1;
        }
        Ok(())
    }

    /// Read table rows and cells. `depth` is the nesting depth of this table.
    fn table_rows(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        table: &Element,
        depth: usize,
    ) -> Result<Vec<Vec<String>>, ConvertError> {
        let mut rows: Vec<Vec<String>> = Vec::new();
        let mut row_elements = Vec::new();
        collect_table_rows(table, &mut row_elements);
        for row in row_elements {
            if rows.len() >= MAX_TABLE_ROWS {
                break;
            }
            let row_repeat = repeat(&row, "number-rows-repeated");
            let mut cells: Vec<String> = Vec::new();
            for cell in row.children.iter().filter_map(|node| match node {
                Node::Element(element)
                    if element.name == "table-cell" || element.name == "covered-table-cell" =>
                {
                    Some(element)
                }
                _ => None,
            }) {
                if cells.len() >= MAX_TABLE_COLUMNS {
                    break;
                }
                if is_merged_cell(cell) {
                    self.merged_cells = true;
                }
                let value = if cell.name == "covered-table-cell" {
                    String::new()
                } else {
                    self.cell(zip, cell, depth)?
                };
                let count = repeat(&cell, "number-columns-repeated");
                for _ in 0..count {
                    if cells.len() >= MAX_TABLE_COLUMNS {
                        break;
                    }
                    cells.push(value.clone());
                }
            }
            if cells.is_empty() {
                continue;
            }
            for _ in 0..row_repeat {
                if rows.len() >= MAX_TABLE_ROWS {
                    break;
                }
                rows.push(cells.clone());
            }
        }
        Ok(rows)
    }

    /// Read one table cell. A nested table becomes extra lines in the same
    /// cell so its text is kept even though Markdown tables cannot nest.
    fn cell(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        cell: &Element,
        depth: usize,
    ) -> Result<String, ConvertError> {
        let mut parts: Vec<String> = Vec::new();
        let mut paragraph_text = String::new();
        let mut has_nested = false;
        for node in &cell.children {
            match node {
                Node::Text(text) => {
                    let text = text.trim();
                    if !text.is_empty() {
                        paragraph_text.push_str(text);
                    }
                }
                Node::Element(element) if element.name == "p" || element.name == "h" => {
                    let text = self.inline(zip, element)?;
                    let text = text.trim();
                    if !text.is_empty() {
                        if !paragraph_text.trim().is_empty() {
                            paragraph_text.push(' ');
                        }
                        paragraph_text.push_str(text);
                    }
                }
                Node::Element(element) if element.name == "table" => {
                    self.nested_tables += 1;
                    let rendered = if depth >= MAX_TABLE_DEPTH {
                        collapse_whitespace(&element.text())
                    } else {
                        let rows = self.table_rows(zip, element, depth + 1)?;
                        rows.iter()
                            .filter(|row| row.iter().any(|cell| !cell.trim().is_empty()))
                            .map(|row| row.join(" | "))
                            .collect::<Vec<_>>()
                            .join("\n")
                    };
                    if !rendered.is_empty() {
                        if !paragraph_text.trim().is_empty() {
                            parts.push(std::mem::take(&mut paragraph_text));
                        }
                        parts.push(rendered);
                        has_nested = true;
                    }
                }
                Node::Element(element) if element.name == "annotation" => {
                    paragraph_text.push_str(&self.annotation_marker(zip, element)?);
                }
                Node::Element(element) => {
                    paragraph_text.push_str(&self.inline(zip, element)?);
                }
            }
        }
        if !paragraph_text.trim().is_empty() {
            parts.push(paragraph_text);
        }
        let joined = if has_nested {
            parts.join("\n")
        } else {
            parts.join(" ")
        };
        Ok(joined.trim().to_string())
    }

    fn inline(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        element: &Element,
    ) -> Result<String, ConvertError> {
        self.inline_styled(zip, element, Emphasis::default())
    }

    fn inline_styled(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        element: &Element,
        inherited: Emphasis,
    ) -> Result<String, ConvertError> {
        let mut out = String::new();
        for node in &element.children {
            match node {
                Node::Text(text) => out.push_str(text),
                Node::Element(child) => match child.name.as_str() {
                    "s" => {
                        let count = child
                            .attr("c")
                            .and_then(|value| value.parse::<usize>().ok())
                            .unwrap_or(1)
                            .min(100);
                        out.push_str(&" ".repeat(count));
                    }
                    "tab" => out.push('\t'),
                    "line-break" => out.push('\n'),
                    "a" => {
                        let label = self.inline_styled(zip, child, inherited)?;
                        match child.attr("href") {
                            Some(href) if !href.is_empty() => {
                                out.push('[');
                                out.push_str(label.trim());
                                out.push_str("](");
                                out.push_str(&escape_link(href));
                                out.push(')');
                            }
                            _ => out.push_str(&label),
                        }
                    }
                    "span" => {
                        let mut effective = inherited;
                        if let Some(name) = child.attr("style-name") {
                            let resolved = resolve_text_style(&self.text_styles, name);
                            if let Some(value) = resolved.bold {
                                effective.bold = value;
                            }
                            if let Some(value) = resolved.italic {
                                effective.italic = value;
                            }
                            if let Some(value) = resolved.strike {
                                effective.strike = value;
                            }
                        }
                        let inner = self.inline_styled(zip, child, effective)?;
                        out.push_str(&wrap_emphasis(&inner, inherited, effective));
                    }
                    "object-ole" => {
                        if let Some(markdown) = self.add_ole_object(zip, child)? {
                            if !out.is_empty() && !out.ends_with(' ') && !out.ends_with('\n') {
                                out.push(' ');
                            }
                            out.push_str(&markdown);
                        }
                    }
                    "object" => {
                        if let Some(markdown) = self.add_odf_object(zip, child)? {
                            if !out.is_empty() && !out.ends_with(' ') && !out.ends_with('\n') {
                                out.push(' ');
                            }
                            out.push_str(&markdown);
                        }
                    }
                    "image" => {
                        let alt = child
                            .attr("name")
                            .or_else(|| child.attr("title"))
                            .unwrap_or("image");
                        if let Some(path) = self.add_image(zip, child)? {
                            out.push_str(&format!("![{alt}]({path})"));
                        }
                    }
                    "note" => out.push_str(&self.note(zip, child)?),
                    "annotation" => out.push_str(&self.annotation_marker(zip, child)?),
                    "annotation-end"
                    | "bookmark"
                    | "bookmark-start"
                    | "bookmark-end"
                    | "meta"
                    | "meta-field" => {}
                    _ => out.push_str(&self.inline_styled(zip, child, inherited)?),
                },
            }
        }
        Ok(out)
    }

    /// Read one annotation and return its Markdown reference marker.
    fn annotation_marker(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        annotation: &Element,
    ) -> Result<String, ConvertError> {
        let mut parts = Vec::new();
        self.annotation_parts(zip, annotation, &mut parts)?;
        let text = parts.join(" ");
        if text.is_empty() {
            return Ok(String::new());
        }
        let author = annotation
            .child("creator")
            .map(|creator| collapse_whitespace(&creator.text()))
            .filter(|author| !author.is_empty());
        let date = annotation
            .child("date")
            .map(|date| collapse_whitespace(&date.text()))
            .filter(|date| !date.is_empty());
        let resolved = annotation
            .attr("resolved")
            .is_some_and(|value| value.eq_ignore_ascii_case("true") || value == "1");
        let body = format_comment(
            author.as_deref(),
            resolved,
            date.as_deref(),
            &text,
        );
        self.comments.push(body);
        Ok(format!("[^c{}]", self.comments.len()))
    }

    fn annotation_parts(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        annotation: &Element,
        parts: &mut Vec<String>,
    ) -> Result<(), ConvertError> {
        for node in &annotation.children {
            let Node::Element(element) = node else {
                continue;
            };
            match element.name.as_str() {
                "p" | "h" => {
                    let text = collapse_whitespace(&self.inline(zip, element)?);
                    if !text.is_empty() {
                        parts.push(text);
                    }
                }
                "list" => {
                    for item in element.children_named("list-item") {
                        self.annotation_parts(zip, item, parts)?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Read one footnote or endnote and return its Markdown reference marker.
    fn note(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        note: &Element,
    ) -> Result<String, ConvertError> {
        let Some(body) = note.child("note-body") else {
            return Ok(String::new());
        };
        let mut text = String::new();
        for node in &body.children {
            let value = match node {
                Node::Text(value) => value.clone(),
                Node::Element(element) => self.inline(zip, element)?,
            };
            let value = collapse_whitespace(&value);
            if !value.is_empty() {
                if !text.is_empty() {
                    text.push(' ');
                }
                text.push_str(&value);
            }
        }
        if text.is_empty() {
            return Ok(String::new());
        }

        if note.attr("note-class").as_deref() == Some("endnote") {
            self.endnotes.push(text);
            Ok(format!("[^e{}]", self.endnotes.len()))
        } else {
            self.footnotes.push(text);
            Ok(format!("[^{}]", self.footnotes.len()))
        }
    }

    fn add_ole_object(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        object: &Element,
    ) -> Result<Option<String>, ConvertError> {
        let Some(href) = object.attr("href") else {
            self.embedded.skip();
            return Ok(None);
        };
        let Some(part) = ooxml::resolve_target(&self.part, href) else {
            self.embedded.skip();
            return Ok(None);
        };
        let bytes = match ooxml::part_bytes(zip, &part, MAX_EMBEDDED_PART)
            .map_err(|error| invalid(&error))?
        {
            Some(bytes) => bytes,
            None => {
                self.embedded.skip();
                return Ok(None);
            }
        };
        let file_name = part.rsplit('/').next().unwrap_or("embedded");
        let source = format!("odt:{part}");
        let ocr_language = self.ocr_language;
        let depth = self.depth;
        match self
            .embedded
            .add_bytes(&source, file_name, bytes, None, ocr_language, depth)
        {
            EmbeddedOutcome::Added { markdown } => Ok(Some(markdown)),
            EmbeddedOutcome::Missing | EmbeddedOutcome::Skipped => Ok(None),
        }
    }

    fn add_odf_object(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        object: &Element,
    ) -> Result<Option<String>, ConvertError> {
        let Some(href) = object.attr("href") else {
            self.embedded.skip();
            return Ok(None);
        };
        let Some(target) = ooxml::resolve_target(&self.part, href) else {
            self.embedded.skip();
            return Ok(None);
        };
        let target = target.trim_end_matches('/');
        let content_part = format!("{target}/content.xml");
        let Some(content) = ooxml::part_text(zip, &content_part).map_err(|error| invalid(&error))?
        else {
            self.embedded.skip();
            return Ok(None);
        };
        let converted = convert_odf_spreadsheet(&content);
        let file_name = format!("{}.xml", target.rsplit('/').next().unwrap_or("object"));
        let source = format!("odt:{target}");
        match self
            .embedded
            .add_converted(&source, &file_name, content.into_bytes(), None, converted)
        {
            EmbeddedOutcome::Added { markdown } => Ok(Some(markdown)),
            EmbeddedOutcome::Missing | EmbeddedOutcome::Skipped => Ok(None),
        }
    }

    fn add_image(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        image: &Element,
    ) -> Result<Option<String>, ConvertError> {
        let Some(href) = image.attr("href") else {
            self.missing_images += 1;
            return Ok(None);
        };
        let Some(part) = ooxml::resolve_target(&self.part, href) else {
            self.missing_images += 1;
            return Ok(None);
        };
        match self.media.add(zip, &part).map_err(|error| invalid(&error))? {
            MediaOutcome::Added(path) => Ok(Some(path)),
            MediaOutcome::Missing => {
                self.missing_images += 1;
                Ok(None)
            }
            MediaOutcome::UnsupportedType => Ok(None),
        }
    }
}

fn convert_odf_spreadsheet(xml: &str) -> Result<Converted, ConvertError> {
    let root = xmltree::parse(xml).map_err(|error| {
        invalid(&format!(
            "embedded spreadsheet content.xml is not valid XML: {error}"
        ))
    })?;
    let document = root
        .child("document-content")
        .ok_or_else(|| invalid("embedded spreadsheet has no office:document-content root"))?;
    let body = document
        .child("body")
        .ok_or_else(|| invalid("embedded spreadsheet has no office:body"))?;
    let spreadsheet = body
        .child("spreadsheet")
        .ok_or_else(|| invalid("embedded object is not an OpenDocument spreadsheet"))?;
    let mut files = Vec::new();
    let mut artifacts = Vec::new();
    let mut sheets = Vec::new();
    let mut used: HashSet<String> = HashSet::new();
    let mut total_rows = 0usize;
    let mut merged_cells = false;
    for table in spreadsheet.children_named("table") {
        let name = table.attr("name").unwrap_or("Sheet").to_string();
        let rows = odf_sheet_rows(table, &mut merged_cells);
        if rows.is_empty() {
            continue;
        }
        let stem = sanitize_stem(&name);
        let mut file_stem = stem.clone();
        let mut attempt = 2;
        while !used.insert(file_stem.to_ascii_lowercase()) {
            file_stem = format!("{stem}-{attempt}");
            attempt += 1;
        }
        let path = format!("tables/{file_stem}.csv");
        let bytes = write_csv(&rows)?;
        files.push(OutputFile {
            path: path.clone(),
            bytes,
        });
        artifacts.push(artifact("table", &path));
        total_rows += rows.len();
        sheets.push(json!({
            "name": name,
            "table": path,
            "rows": rows.len(),
            "columns": rows.iter().map(Vec::len).max().unwrap_or(0),
        }));
    }
    if files.is_empty() {
        return Ok(Converted {
            files,
            artifacts,
            warnings: Vec::new(),
            summary: Vec::new(),
        });
    }
    let sheet_count = sheets.len();
    let workbook = json!({
        "schema_version": 1,
        "sheet_count": sheet_count,
        "sheets": sheets,
    });
    let mut bytes = serde_json::to_vec_pretty(&workbook)
        .map_err(|error| invalid(&error.to_string()))?;
    bytes.push(b'\n');
    files.push(OutputFile {
        path: "metadata/workbook.json".to_string(),
        bytes,
    });
    artifacts.push(artifact("workbook", "metadata/workbook.json"));
    let summary = vec![format!(
        "Spreadsheet: {sheet_count} sheet(s), {total_rows} row(s)."
    )];
    let mut warnings = Vec::new();
    if merged_cells {
        warnings.push(warning(
            "MERGED_CELLS_FLATTENED",
            "Merged table cells are written as separate cells; merge ranges are not kept.",
        ));
    }
    Ok(Converted {
        files,
        artifacts,
        warnings,
        summary,
    })
}

fn odf_sheet_rows(table: &Element, merged_cells: &mut bool) -> Vec<Vec<String>> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row_elements = Vec::new();
    collect_table_rows(table, &mut row_elements);
    for row in row_elements {
        push_odf_row(row, &mut rows, merged_cells);
    }
    while rows
        .last()
        .is_some_and(|row| row.iter().all(|cell| cell.is_empty()))
    {
        rows.pop();
    }
    rows
}

/// Collect table rows in document order, including rows inside header, body,
/// and footer row containers.
fn collect_table_rows<'a>(element: &'a Element, rows: &mut Vec<&'a Element>) {
    for node in &element.children {
        let Node::Element(child) = node else {
            continue;
        };
        match child.name.as_str() {
            "table-row" => rows.push(child),
            "table-header-rows" | "table-rows" | "table-footer-rows" | "table-row-group" => {
                collect_table_rows(child, rows);
            }
            _ => {}
        }
    }
}

fn push_odf_row(row: &Element, rows: &mut Vec<Vec<String>>, merged_cells: &mut bool) {
    if rows.len() >= MAX_TABLE_ROWS {
        return;
    }
    let row_repeat = repeat(row, "number-rows-repeated");
    let mut cells: Vec<String> = Vec::new();
    for cell in row.children.iter().filter_map(|node| match node {
        Node::Element(element)
            if element.name == "table-cell" || element.name == "covered-table-cell" =>
        {
            Some(element)
        }
        _ => None,
    }) {
        if cells.len() >= MAX_TABLE_COLUMNS {
            break;
        }
        if is_merged_cell(cell) {
            *merged_cells = true;
        }
        let value = if cell.name == "covered-table-cell" {
            String::new()
        } else {
            odf_cell_text(cell)
        };
        let count = repeat(cell, "number-columns-repeated");
        for _ in 0..count {
            if cells.len() >= MAX_TABLE_COLUMNS {
                break;
            }
            cells.push(value.clone());
        }
    }
    while cells.last().is_some_and(|value| value.is_empty()) {
        cells.pop();
    }
    if cells.is_empty() {
        return;
    }
    for _ in 0..row_repeat {
        if rows.len() >= MAX_TABLE_ROWS {
            break;
        }
        rows.push(cells.clone());
    }
}

fn odf_cell_text(cell: &Element) -> String {
    let mut parts = Vec::new();
    for paragraph in cell.children_named("p") {
        let text = collapse_whitespace(&paragraph.text());
        if !text.is_empty() {
            parts.push(text);
        }
    }
    if !parts.is_empty() {
        return parts.join(" ");
    }
    for name in ["value", "boolean-value", "date-value", "time-value"] {
        if let Some(value) = cell.attr(name) {
            return value.to_string();
        }
    }
    String::new()
}

/// Write one comment body: author, resolved marker, date, then text.
fn format_comment(
    author: Option<&str>,
    resolved: bool,
    date: Option<&str>,
    text: &str,
) -> String {
    let mut head = String::new();
    if let Some(author) = author.filter(|value| !value.is_empty()) {
        head.push_str(author);
    }
    if resolved {
        if !head.is_empty() {
            head.push(' ');
        }
        head.push_str("[resolved]");
    }
    if let Some(date) = date.filter(|value| !value.is_empty()) {
        if !head.is_empty() {
            head.push(' ');
        }
        head.push('(');
        head.push_str(date);
        head.push(')');
    }
    if head.is_empty() {
        text.to_string()
    } else {
        format!("{head}: {text}")
    }
}

fn collapse_whitespace(value: &str) -> String {
    value
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn is_merged_cell(cell: &Element) -> bool {
    cell.name == "covered-table-cell"
        || repeat(cell, "number-columns-spanned") > 1
        || repeat(cell, "number-rows-spanned") > 1
}

fn repeat(element: &Element, name: &str) -> usize {
    element
        .attr(name)
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(1)
        .clamp(1, MAX_REPEAT)
}

/// Split a LibreOffice `loext:num-list-format` value such as `Bab %1%)` into
/// the text before and after the level placeholder.
fn split_list_format(format: &str) -> Option<(&str, &str)> {
    let start = format.find('%')?;
    let rest = &format[start + 1..];
    let end = rest.find('%')?;
    let placeholder = &rest[..end];
    if placeholder.is_empty() || !placeholder.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some((&format[..start], &rest[end + 1..]))
}

/// Format an ordered list marker for an ODF `style:num-format` value. Return
/// `None` when the format is not supported.
fn odt_list_marker(format: &str, number: usize) -> Option<String> {
    let number = number.max(1) as u32;
    let label = match format {
        "1" => number.to_string(),
        "a" => alpha_label(number).to_ascii_lowercase(),
        "A" => alpha_label(number),
        "i" => roman_numeral(number).to_ascii_lowercase(),
        "I" => roman_numeral(number),
        _ => return None,
    };
    Some(label)
}

/// Keep a link target on one line and stop a stray `)` from ending it early.
fn escape_link(href: &str) -> String {
    href.replace(' ', "%20")
        .replace('(', "%28")
        .replace(')', "%29")
}

fn invalid(message: &str) -> ConvertError {
    ConvertError::InvalidOdt {
        message: message.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_link_targets() {
        assert_eq!(
            escape_link("https://example.com/a (b)"),
            "https://example.com/a%20%28b%29"
        );
    }
}
