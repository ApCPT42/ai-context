use std::fs;
use std::io::Read;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::ConvertError;

const HEAD_BYTES: usize = 8 * 1024;

/// Input formats supported by the converter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Txt,
    Md,
    Sql,
    Csv,
    Json,
    Xml,
    Html,
    Pdf,
    Doc,
    Docx,
    Pptx,
    Xlsx,
    Xls,
    Rtf,
    Odt,
    Png,
    Jpg,
    Gif,
    Bmp,
    Tiff,
    Webp,
}

impl Format {
    /// Name written to `manifest.json`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Txt => "txt",
            Self::Md => "md",
            Self::Sql => "sql",
            Self::Csv => "csv",
            Self::Json => "json",
            Self::Xml => "xml",
            Self::Html => "html",
            Self::Pdf => "pdf",
            Self::Doc => "doc",
            Self::Docx => "docx",
            Self::Pptx => "pptx",
            Self::Xlsx => "xlsx",
            Self::Xls => "xls",
            Self::Rtf => "rtf",
            Self::Odt => "odt",
            Self::Png => "png",
            Self::Jpg => "jpg",
            Self::Gif => "gif",
            Self::Bmp => "bmp",
            Self::Tiff => "tiff",
            Self::Webp => "webp",
        }
    }
}

/// True when the extension (without the dot) has a converter.
pub fn is_supported_extension(extension: &str) -> bool {
    format_from_extension(&extension.to_ascii_lowercase()).is_some()
}

pub(crate) fn format_from_extension(extension: &str) -> Option<Format> {
    Some(match extension {
        "txt" => Format::Txt,
        "md" | "markdown" => Format::Md,
        "sql" => Format::Sql,
        "csv" => Format::Csv,
        "json" => Format::Json,
        "xml" => Format::Xml,
        "html" | "htm" => Format::Html,
        "pdf" => Format::Pdf,
        "doc" => Format::Doc,
        "docx" => Format::Docx,
        "pptx" => Format::Pptx,
        "xlsx" => Format::Xlsx,
        "xls" => Format::Xls,
        "rtf" => Format::Rtf,
        "odt" => Format::Odt,
        "png" => Format::Png,
        "jpg" | "jpeg" => Format::Jpg,
        "gif" => Format::Gif,
        "bmp" => Format::Bmp,
        "tif" | "tiff" => Format::Tiff,
        "webp" => Format::Webp,
        _ => return None,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detection {
    pub format: Format,
    /// Lowercase extension as found on disk (`txt`, `md`, `markdown`).
    pub extension: String,
}

/// Check that the path is a supported input and pick its format.
///
/// Detection uses the extension first, then the file head. Known binary
/// signatures and NUL bytes are rejected. Office files and ODT are ZIP
/// archives, and legacy XLS is a compound file, so those signatures are
/// allowed and the contents are checked during conversion.
pub fn detect_file(path: &Path) -> Result<Detection, ConvertError> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(ConvertError::SourceNotFound {
                path: path.display().to_string(),
            });
        }
        Err(error) => return Err(ConvertError::io(path, error)),
    };

    if !metadata.is_file() {
        return Err(ConvertError::SourceNotFile {
            path: path.display().to_string(),
        });
    }

    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();

    let format = format_from_extension(&extension)
        .ok_or_else(|| ConvertError::UnsupportedFormat {
            extension: extension.clone(),
        })?;

    let head = read_head(path)?;
    if let Some(kind) = sniff_binary(&head) {
        // Office packages are ZIP archives; PDF is a PDF file. Other binary
        // signatures still fail, even when the extension claims otherwise.
        let allowed = match format {
            // Password-protected OOXML files are compound files, not ZIP
            // archives, so allow that signature and check it in the converter.
            Format::Xlsx | Format::Docx | Format::Pptx | Format::Odt => {
                kind.contains("ZIP") || kind.contains("legacy Office")
            }
            Format::Doc | Format::Xls => kind.contains("legacy Office"),
            Format::Pdf => kind.contains("PDF"),
            Format::Png => kind.contains("PNG"),
            Format::Jpg => kind.contains("JPEG"),
            Format::Gif => kind.contains("GIF"),
            Format::Bmp => kind.contains("BMP"),
            Format::Tiff => kind.contains("TIFF"),
            Format::Webp => kind.contains("WebP"),
            _ => false,
        };
        if !allowed {
            return Err(ConvertError::BinaryInput {
                path: path.display().to_string(),
                kind: kind.to_string(),
            });
        }
    }

    Ok(Detection { format, extension })
}

fn read_head(path: &Path) -> Result<Vec<u8>, ConvertError> {
    let file = fs::File::open(path).map_err(|error| ConvertError::io(path, error))?;
    let mut head = Vec::with_capacity(HEAD_BYTES);
    file.take(HEAD_BYTES as u64)
        .read_to_end(&mut head)
        .map_err(|error| ConvertError::io(path, error))?;
    Ok(head)
}

/// Return a short description when the head is clearly not text.
fn sniff_binary(head: &[u8]) -> Option<&'static str> {
    // UTF-16 text contains NUL bytes by design.
    if head.starts_with(&[0xFF, 0xFE]) || head.starts_with(&[0xFE, 0xFF]) {
        return None;
    }
    if head.starts_with(b"%PDF-") {
        return Some("a PDF file");
    }
    if head.starts_with(b"PK\x03\x04") || head.starts_with(b"PK\x05\x06") || head.starts_with(b"PK\x07\x08") {
        return Some("a ZIP or Office archive");
    }
    if head.starts_with(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]) {
        return Some("a legacy Office file");
    }
    if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("a PNG image");
    }
    if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("a JPEG image");
    }
    if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        return Some("a GIF image");
    }
    if head.len() >= 18 && head.starts_with(b"BM") {
        let dib_size = u32::from_le_bytes([head[14], head[15], head[16], head[17]]);
        if matches!(dib_size, 12 | 40 | 52 | 56 | 64 | 108 | 124) {
            return Some("a BMP image");
        }
    }
    if head.starts_with(b"II*\0") || head.starts_with(b"MM\0*") {
        return Some("a TIFF image");
    }
    if head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        return Some("a WebP image");
    }
    if head.contains(&0) {
        return Some("binary data");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_known_binary_signatures() {
        assert_eq!(sniff_binary(b"%PDF-1.7\n"), Some("a PDF file"));
        assert_eq!(sniff_binary(b"PK\x03\x04rest"), Some("a ZIP or Office archive"));
        assert_eq!(sniff_binary(b"plain text\n"), None);
    }

    #[test]
    fn utf16_bom_is_not_binary() {
        assert_eq!(sniff_binary(&[0xFF, 0xFE, b'H', 0]), None);
        assert_eq!(sniff_binary(&[0xFE, 0xFF, 0, b'H']), None);
    }
}
