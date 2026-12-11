//! File Conversion 4LLM.
//!
//! Converts UTF-8 or UTF-16 text files (`.txt`, `.md`, `.markdown`, `.csv`,
//! `.json`, `.xml`) and `.xlsx` workbooks into a deterministic package:
//!
//! ```text
//! <output>/<source-stem>__<task-id>/
//! ├── README.md
//! ├── manifest.json
//! ├── content.md          # TXT and Markdown
//! ├── tables/             # CSV, or a table from JSON/XML/XLSX sheets
//! ├── metadata/           # JSON data, XML text, workbook inventory, formulas
//! ├── images/             # embedded workbook images
//! └── charts/             # chart data as JSON
//! ```
//!
//! The source file is never modified. A package is written in a staging
//! folder inside the output folder and published with one rename, so a
//! failed conversion leaves no half-written package.

mod converters;
mod detector;
mod dispatcher;
mod error;
mod manifest;
mod staging;
mod text;

pub use detector::{Detection, Format, detect_file};
pub use dispatcher::{ConversionOutcome, ConvertRequest, MAX_INPUT_BYTES, convert};
pub use error::ConvertError;
pub use manifest::{
    Artifact, EngineInfo, Manifest, Mode, SourceInfo, Status, Warning, sha256_hex,
};
