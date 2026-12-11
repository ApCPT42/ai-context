use crate::detector::Format;
use crate::error::ConvertError;
use crate::manifest::{Artifact, Warning};

pub(crate) mod csv;
pub(crate) mod json;
pub(crate) mod text;
pub(crate) mod xlsx;
pub(crate) mod xml;

pub(crate) struct OutputFile {
    pub path: String,
    pub bytes: Vec<u8>,
}

#[derive(Default)]
pub(crate) struct Converted {
    pub files: Vec<OutputFile>,
    pub artifacts: Vec<Artifact>,
    pub warnings: Vec<Warning>,
    pub summary: Vec<String>,
}

pub(crate) fn convert(
    format: Format,
    source_stem: &str,
    text: &str,
) -> Result<Converted, ConvertError> {
    match format {
        Format::Txt | Format::Md => text::convert(format, text),
        Format::Csv => csv::convert(source_stem, text),
        Format::Json => json::convert(source_stem, text),
        Format::Xml => xml::convert(source_stem, text),
        Format::Xlsx => Err(ConvertError::InvalidXlsx {
            message: "XLSX needs the original file bytes".to_string(),
        }),
    }
}

pub(crate) fn artifact(kind: &str, path: &str) -> Artifact {
    Artifact {
        kind: kind.to_string(),
        path: path.to_string(),
    }
}

pub(crate) fn warning(code: &str, message: &str) -> Warning {
    Warning {
        code: code.to_string(),
        message: message.to_string(),
    }
}

/// Write rows as RFC 4180 CSV with LF line endings and UTF-8 text.
pub(crate) fn write_csv(rows: &[Vec<String>]) -> Result<Vec<u8>, ConvertError> {
    let mut writer = ::csv::WriterBuilder::new()
        .terminator(::csv::Terminator::Any(b'\n'))
        .flexible(true)
        .from_writer(Vec::new());
    for row in rows {
        writer
            .write_record(row)
            .map_err(|error| ConvertError::InvalidCsv {
                message: error.to_string(),
            })?;
    }
    writer.flush().map_err(|error| ConvertError::InvalidCsv {
        message: error.to_string(),
    })?;
    writer
        .into_inner()
        .map_err(|error| ConvertError::InvalidCsv {
            message: error.to_string(),
        })
}
