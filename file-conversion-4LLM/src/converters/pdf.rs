use std::env;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use pdfium_render::prelude::{PdfPageObjectsCommon, Pdfium};

use crate::converters::{Converted, OutputFile, artifact, warning};
use crate::error::ConvertError;

const PDFIUM_LIBRARY: &str = "pdfium.dll";

/// One process-wide engine. PDFium is not thread safe, so every call is
/// serialized through this lock.
static PDFIUM: LazyLock<Mutex<Option<Pdfium>>> = LazyLock::new(|| Mutex::new(None));

/// Convert one PDF into Markdown, one section per page, using the bundled
/// PDFium library. Pages without a text layer produce a warning; they are not
/// silently dropped.
pub(crate) fn convert(bytes: &[u8]) -> Result<Converted, ConvertError> {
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

    let mut blocks = Vec::new();
    let mut with_text = 0usize;
    let mut without_text: Vec<usize> = Vec::new();
    let mut unreadable: Vec<String> = Vec::new();
    let mut images = 0usize;

    for index in pages.as_range() {
        let number = index as usize + 1;
        let page = match pages.get(index) {
            Ok(page) => page,
            Err(error) => {
                unreadable.push(format!("{number} ({})", describe(&error)));
                continue;
            }
        };
        images += page
            .objects()
            .iter()
            .filter(|object| object.as_image_object().is_some())
            .count();
        match page.text() {
            Ok(text) => {
                let value = normalize_text(&text.all());
                if value.is_empty() {
                    without_text.push(number);
                } else {
                    with_text += 1;
                    blocks.push(format!("## Page {number}\n\n{value}"));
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
        warnings.push(warning(
            "PAGE_NO_TEXT",
            &format!(
                "{} page(s) have no extractable text, likely scanned images or pages without a text layer: {}. OCR is not included in this stage.",
                without_text.len(),
                page_list(&without_text)
            ),
        ));
    }
    if images > 0 {
        warnings.push(warning(
            "IMAGES_NOT_EXTRACTED",
            &format!(
                "{images} image object(s) are embedded in the PDF; this stage keeps text only."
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
    if with_text == 0 {
        warnings.push(warning(
            "NO_TEXT",
            "No page has a text layer. This stage does not run OCR.",
        ));
    }

    let content = if blocks.is_empty() {
        String::new()
    } else {
        format!("{}\n", blocks.join("\n\n"))
    };

    let mut summary = vec![format!(
        "PDF: {page_count} pages, {with_text} with text, {} without text.",
        without_text.len()
    )];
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
