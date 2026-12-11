use std::env;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use pdfium_render::prelude::{PdfPage, PdfPageObjectsCommon, PdfRenderConfig, Pdfium};

use crate::converters::{Converted, OutputFile, artifact, warning};
use crate::error::ConvertError;
use crate::manifest::OcrLanguage;
use crate::ocr::Recognizer;

const PDFIUM_LIBRARY: &str = "pdfium.dll";
/// OCR reads pages at roughly 200 DPI for a letter-size page.
const OCR_RENDER_WIDTH: i32 = 1800;
const OCR_MAX_RENDER_HEIGHT: i32 = 2800;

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
            if object.as_image_object().is_some() {
                images_on_page += 1;
            }
        }
        images += images_on_page;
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
    if images > 0 {
        warnings.push(warning(
            "IMAGES_NOT_EXTRACTED",
            &format!(
                "{images} image object(s) are embedded in the PDF; this stage keeps text only."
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

    let content = if blocks.is_empty() {
        String::new()
    } else {
        format!("{}\n", blocks.join("\n\n"))
    };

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
    if images > 0 {
        summary.push(format!("Images not extracted: {images}."));
    }
    summary.push("Layout and tables are not reconstructed; page text is kept.".to_string());

    Ok(Converted {
        files: vec![OutputFile {
            path: "content.md".to_string(),
            bytes: content.into_bytes(),
        }],
        artifacts: vec![artifact("content", "content.md")],
        warnings,
        summary,
    })
}

fn recognize_page(page: &PdfPage<'_>, ocr: &Recognizer) -> Result<String, String> {
    let config = PdfRenderConfig::new()
        .set_target_width(OCR_RENDER_WIDTH)
        .set_maximum_height(OCR_MAX_RENDER_HEIGHT);
    let bitmap = page
        .render_with_config(&config)
        .map_err(|error| describe(&error))?;
    let width = u32::try_from(bitmap.width()).map_err(|_| "the page bitmap has no width")?;
    let height = u32::try_from(bitmap.height()).map_err(|_| "the page bitmap has no height")?;
    let rgba = bitmap.as_rgba_bytes();
    let text = ocr.recognize(&rgba, width, height)?;
    Ok(normalize_text(&text))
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
