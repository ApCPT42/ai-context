use std::path::Path;

use crate::detector::Format;
use crate::error::ConvertError;
use crate::manifest::{Artifact, Warning};

pub(crate) mod charts;
pub(crate) mod csv;
pub(crate) mod doc;
pub(crate) mod docx;
pub(crate) mod embedded;
pub(crate) mod html;
pub(crate) mod image;
pub(crate) mod json;
pub(crate) mod odt;
pub(crate) mod pdf;
pub(crate) mod pptx;
pub(crate) mod rtf;
pub(crate) mod smartart;
pub(crate) mod text;
pub(crate) mod xls;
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
    source_dir: Option<&Path>,
) -> Result<Converted, ConvertError> {
    match format {
        Format::Txt | Format::Md | Format::Sql => text::convert(format, text),
        Format::Csv => csv::convert(source_stem, text),
        Format::Json => json::convert(source_stem, text),
        Format::Xml => xml::convert(source_stem, text),
        Format::Html => html::convert(source_stem, text, source_dir),
        Format::Xlsx
        | Format::Xls
        | Format::Doc
        | Format::Docx
        | Format::Pptx
        | Format::Pdf
        | Format::Rtf
        | Format::Odt
        | Format::Png
        | Format::Jpg
        | Format::Gif
        | Format::Bmp
        | Format::Tiff
        | Format::Webp => Err(ConvertError::UnsupportedFormat {
            extension: format.as_str().to_string(),
        }),
    }
}

/// Render rows as a GitHub-flavored Markdown table. The first row is the
/// header. Short rows are padded with empty cells.
pub(crate) fn markdown_table(rows: &[Vec<String>]) -> String {
    if rows.is_empty() {
        return String::new();
    }
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    if columns == 0 {
        return String::new();
    }

    let mut out = String::new();
    let header: Vec<String> = (0..columns)
        .map(|index| {
            rows[0]
                .get(index)
                .map(|value| escape_table_cell(value))
                .unwrap_or_default()
        })
        .collect();
    out.push_str("| ");
    out.push_str(&header.join(" | "));
    out.push_str(" |\n| ");
    out.push_str(&vec!["---"; columns].join(" | "));
    out.push_str(" |\n");

    for row in rows.iter().skip(1) {
        out.push_str("| ");
        for index in 0..columns {
            if index > 0 {
                out.push_str(" | ");
            }
            if let Some(value) = row.get(index) {
                out.push_str(&escape_table_cell(value));
            }
        }
        out.push_str(" |\n");
    }
    out.trim_end().to_string()
}

fn escape_table_cell(value: &str) -> String {
    value
        .replace('|', "\\|")
        .replace(['\r', '\n'], "<br>")
        .trim()
        .to_string()
}

/// Convert a positive number to letters (1 -> A, 27 -> AA).
pub(crate) fn alpha_label(number: u32) -> String {
    let mut value = number.max(1);
    let mut out = String::new();
    while value > 0 {
        let remainder = (value - 1) % 26;
        out.insert(0, (b'A' + remainder as u8) as char);
        value = (value - 1) / 26;
    }
    out
}

/// Convert a positive number to an uppercase Roman numeral.
pub(crate) fn roman_numeral(number: u32) -> String {
    const VALUES: &[(u32, &str)] = &[
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    let mut value = number;
    let mut out = String::new();
    for (amount, symbol) in VALUES {
        while value >= *amount {
            out.push_str(symbol);
            value -= amount;
        }
    }
    out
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
