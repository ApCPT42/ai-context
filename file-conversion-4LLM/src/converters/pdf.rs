use std::env;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use pdfium_render::prelude::{
    PdfDocument, PdfPage, PdfPageImageObject, PdfPageObjectsCommon, PdfRenderConfig, Pdfium,
};
use serde_json::{Value, json};

use crate::converters::{Converted, OutputFile, artifact, warning};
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
    let mut ocr_pages: Vec<usize> = Vec::new();
    let mut ocr_empty: Vec<usize> = Vec::new();
    let mut ocr_failed: Vec<String> = Vec::new();
    let mut ocr_unavailable: Vec<usize> = Vec::new();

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
        match page.text() {
            Ok(text) => {
                let value = normalize_text(&text.all());
                if !value.is_empty() {
                    with_text += 1;
                    blocks.push(format!("## Page {number}\n\n{value}"));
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
    warnings.push(warning(
        "LAYOUT_NOT_RECONSTRUCTED",
        "Layout and tables are not reconstructed; page text is kept.",
    ));

    let mut content = if blocks.is_empty() {
        String::new()
    } else {
        format!("{}\n", blocks.join("\n\n"))
    };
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
    summary.push("Layout and tables are not reconstructed; page text is kept.".to_string());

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
}
