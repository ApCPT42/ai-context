use std::path::Path;

use crate::error::ConvertError;

/// Decode UTF-8 (with optional BOM) or BOM-marked UTF-16 and normalize line
/// endings to `\n`. Non-empty text always ends with one newline.
pub(crate) fn decode(bytes: &[u8], path: &Path) -> Result<String, ConvertError> {
    let text = if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        decode_utf8(rest, path)?
    } else if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        decode_utf16(rest, true, path)?
    } else if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        decode_utf16(rest, false, path)?
    } else {
        decode_utf8(bytes, path)?
    };

    let mut normalized = text.replace("\r\n", "\n").replace('\r', "\n");

    // NUL is a strong sign that the decoder picked the wrong encoding.
    if normalized.contains('\0') {
        return Err(ConvertError::TextEncoding {
            path: path.display().to_string(),
        });
    }

    if !normalized.is_empty() && !normalized.ends_with('\n') {
        normalized.push('\n');
    }

    Ok(normalized)
}

fn decode_utf8(bytes: &[u8], path: &Path) -> Result<String, ConvertError> {
    std::str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|_| ConvertError::TextEncoding {
            path: path.display().to_string(),
        })
}

fn decode_utf16(bytes: &[u8], little_endian: bool, path: &Path) -> Result<String, ConvertError> {
    if bytes.len() % 2 != 0 {
        return Err(ConvertError::TextEncoding {
            path: path.display().to_string(),
        });
    }

    let units = bytes.chunks_exact(2).map(|chunk| {
        if little_endian {
            u16::from_le_bytes([chunk[0], chunk[1]])
        } else {
            u16::from_be_bytes([chunk[0], chunk[1]])
        }
    });

    let mut out = String::with_capacity(bytes.len() / 2);
    for value in std::char::decode_utf16(units) {
        match value {
            Ok(character) => out.push(character),
            Err(_) => {
                return Err(ConvertError::TextEncoding {
                    path: path.display().to_string(),
                });
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path() -> &'static Path {
        Path::new("sample.txt")
    }

    #[test]
    fn normalizes_crlf_and_cr() {
        assert_eq!(decode(b"a\r\nb\rc\n", path()).unwrap(), "a\nb\nc\n");
    }

    #[test]
    fn strips_utf8_bom_and_adds_final_newline() {
        assert_eq!(
            decode(b"\xEF\xBB\xBFhello", path()).unwrap(),
            "hello\n"
        );
    }

    #[test]
    fn decodes_utf16le() {
        let mut bytes = vec![0xFF, 0xFE];
        for unit in "Halo\n".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(decode(&bytes, path()).unwrap(), "Halo\n");
    }

    #[test]
    fn rejects_invalid_utf8_and_odd_utf16() {
        assert!(matches!(
            decode(b"bad \xFF", path()),
            Err(ConvertError::TextEncoding { .. })
        ));
        assert!(matches!(
            decode(&[0xFF, 0xFE, b'H'], path()),
            Err(ConvertError::TextEncoding { .. })
        ));
    }
}
