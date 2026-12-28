//! File Conversion 4LLM.
//!
//! Converts UTF-8 or UTF-16 text files (`.txt`, `.md`, `.markdown`, `.sql`,
//! `.csv`, `.json`, `.xml`, `.html`, `.htm`), `.pdf` files, `.doc` and `.docx`
//! documents, `.pptx` presentations, `.xlsx` and `.xls` workbooks, `.rtf`
//! documents, `.odt` text documents, and `.png`/`.jpg`/`.gif`/`.bmp`/`.tif`/`.tiff`/`.webp` images into a
//! deterministic package:
//!
//! ```text
//! <output>/<source-stem>__<task-id>/
//! ├── README.md
//! ├── manifest.json
//! ├── content.md          # text; HTML, PDF, DOCX, PPTX, RTF, and ODT become Markdown
//! ├── slides/             # one Markdown file per PPTX slide
//! ├── tables/             # CSV, or a table from JSON/XML/XLSX/XLS sheets
//! ├── metadata/           # JSON data, XML text, workbook inventory, formulas
//! ├── images/             # images from DOCX, PPTX, XLSX, PDF, ODT, RTF, or HTML
//! ├── charts/             # chart data as JSON
//! ├── embeddings/         # original embedded objects from DOCX and PPTX
//! └── embedded/           # converted embedded documents
//! ```
//!
//! The source file is never modified. A package is written in a staging
//! folder inside the output folder and published with one rename, so a
//! failed conversion leaves no half-written package.
//!
//! Legacy `.doc` files need a local LibreOffice installation. PDF pages
//! without a text layer and image files use an installed Windows OCR
//! language pack.

mod converters;
mod detector;
mod dispatcher;
mod error;
mod manifest;
mod ocr;
mod office_password;
mod ooxml;
mod staging;
mod text;
mod xmltree;

pub use detector::{Detection, Format, detect_file, is_supported_extension};
pub use dispatcher::{ConversionOutcome, ConvertRequest, MAX_INPUT_BYTES, convert};
pub use error::ConvertError;
pub use manifest::{
    Artifact, EngineInfo, Manifest, Mode, OcrLanguage, OcrPack, SourceInfo, Status, Warning,
    sha256_hex,
};

/// True when a local LibreOffice install can convert legacy `.doc` files.
pub fn doc_engine_available() -> bool {
    converters::doc::engine_available()
}

/// Windows OCR language packs found on this machine.
pub fn installed_ocr_packs() -> Vec<OcrPack> {
    ocr::installed_packs()
}

/// First installed OCR language, or the built-in default when none is present.
pub fn default_ocr_language() -> OcrLanguage {
    installed_ocr_packs()
        .into_iter()
        .next()
        .map(|pack| pack.language)
        .unwrap_or_default()
}

/// True when an installed Windows OCR pack matches the chosen language.
pub fn ocr_engine_available(language: OcrLanguage) -> bool {
    ocr::Recognizer::new(language).is_some()
}
