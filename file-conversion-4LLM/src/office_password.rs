//! Detect Office and OpenDocument files that are protected by a password.
//!
//! Encrypted OOXML files (DOCX, XLSX, PPTX) are compound files with
//! `EncryptionInfo` and `EncryptedPackage` streams. Encrypted legacy DOC and
//! XLS files are compound files with a flag or a `FILEPASS` record. Encrypted
//! ODT files are ZIP archives whose manifest has `encryption-data`.

use std::io::{Cursor, Read};

use zip::ZipArchive;

use crate::converters::embedded::{cfb_stream, cfb_stream_names};
use crate::detector::Format;
use crate::error::ConvertError;

/// Reject a file that needs a password to open.
pub(crate) fn check(format: Format, bytes: &[u8]) -> Result<(), ConvertError> {
    let locked = match format {
        Format::Docx | Format::Pptx | Format::Xlsx => encrypted_ooxml(bytes),
        Format::Doc => encrypted_ooxml(bytes) || encrypted_doc(bytes),
        Format::Xls => encrypted_ooxml(bytes) || encrypted_xls(bytes),
        Format::Odt => encrypted_odt(bytes),
        _ => false,
    };
    if locked {
        return Err(ConvertError::PasswordProtected {
            format: label(format).to_string(),
        });
    }
    Ok(())
}

fn label(format: Format) -> &'static str {
    match format {
        Format::Docx => "DOCX",
        Format::Pptx => "PPTX",
        Format::Xlsx => "XLSX",
        Format::Doc => "DOC",
        Format::Xls => "XLS",
        Format::Odt => "ODT",
        other => other.as_str(),
    }
}

/// Encrypted OOXML packages are compound files with these two streams.
fn encrypted_ooxml(bytes: &[u8]) -> bool {
    let Some(names) = cfb_stream_names(bytes) else {
        return false;
    };
    let has_encryption_info = names
        .iter()
        .any(|name| name.eq_ignore_ascii_case("EncryptionInfo"));
    let has_encrypted_package = names
        .iter()
        .any(|name| name.eq_ignore_ascii_case("EncryptedPackage"));
    has_encryption_info && has_encrypted_package
}

/// The Word FIB has an `fEncrypted` flag at bit 8.
fn encrypted_doc(bytes: &[u8]) -> bool {
    let Some(stream) = cfb_stream(bytes, &["WordDocument"]) else {
        return false;
    };
    let Some(flags) = stream.get(10..12) else {
        return false;
    };
    u16::from_le_bytes([flags[0], flags[1]]) & 0x0100 != 0
}

/// Excel stores the password verifier in a `FILEPASS` record.
fn encrypted_xls(bytes: &[u8]) -> bool {
    let Some(stream) = cfb_stream(bytes, &["Workbook", "Book"]) else {
        return false;
    };
    biff_has_filepass(&stream)
}

fn biff_has_filepass(stream: &[u8]) -> bool {
    let mut position = 0usize;
    let mut first = true;
    while position + 4 <= stream.len() {
        let kind = u16::from_le_bytes([stream[position], stream[position + 1]]);
        let length = u16::from_le_bytes([stream[position + 2], stream[position + 3]]) as usize;
        if first && !matches!(kind, 0x0809 | 0x0409 | 0x0209) {
            return false;
        }
        if kind == 0x002F {
            return true;
        }
        if kind == 0x000A {
            return false;
        }
        let Some(next) = position.checked_add(4).and_then(|value| value.checked_add(length)) else {
            return false;
        };
        position = next;
        first = false;
    }
    false
}

/// ODF encryption is declared in `META-INF/manifest.xml`.
fn encrypted_odt(bytes: &[u8]) -> bool {
    let Ok(mut zip) = ZipArchive::new(Cursor::new(bytes)) else {
        return false;
    };
    let Ok(mut entry) = zip.by_name("META-INF/manifest.xml") else {
        return false;
    };
    if entry.size() > 4 * 1024 * 1024 {
        return false;
    }
    let mut manifest = String::new();
    if entry.read_to_string(&mut manifest).is_err() {
        return false;
    }
    manifest.contains("encryption-data")
}
