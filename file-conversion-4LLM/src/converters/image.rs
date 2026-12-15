use serde_json::json;

use crate::converters::{Converted, OutputFile, artifact, warning};
use crate::error::ConvertError;
use crate::manifest::OcrLanguage;
use crate::ocr::Recognizer;

/// Largest image accepted for decode and OCR.
const MAX_IMAGE_PIXELS: u64 = 25_000_000;
/// Largest allowed side for decode and OCR. Windows OCR also uses 10,000.
const MAX_IMAGE_SIDE: u32 = 10_000;

/// Convert one PNG or JPEG image into Markdown using local Windows OCR.
pub(crate) fn convert(
    bytes: &[u8],
    extension: &str,
    ocr_language: OcrLanguage,
) -> Result<Converted, ConvertError> {
    let format = if extension == "png" { "png" } else { "jpg" };
    check_dimensions(bytes, format)?;
    let (rgba, width, height) =
        decode_image(bytes).map_err(|message| ConvertError::InvalidImage { message })?;

    let mut warnings = Vec::new();
    let mut text = String::new();
    let mut ocr_tag: Option<String> = None;
    let mut ocr_applied = false;
    let mut ocr_unavailable = false;
    let mut ocr_empty = false;
    let label = ocr_language.label();

    match Recognizer::new(ocr_language) {
        Some(engine) => {
            ocr_tag = Some(engine.language().to_string());
            match engine.recognize(&rgba, width, height) {
                Ok(raw) => {
                    let value = normalize_text(&raw);
                    if value.is_empty() {
                        ocr_empty = true;
                    } else {
                        text = value;
                        ocr_applied = true;
                        warnings.push(warning(
                            "OCR_APPLIED",
                            &format!(
                                "Windows OCR ({label}, {}) extracted text from the image. OCR can make mistakes; check the text against the source.",
                                engine.language()
                            ),
                        ));
                    }
                }
                Err(message) => {
                    warnings.push(warning(
                        "OCR_FAILED",
                        &format!(
                            "{label} OCR failed on the image: {message}. The text is not in the package."
                        ),
                    ));
                }
            }
        }
        None => {
            ocr_unavailable = true;
            warnings.push(warning(
                "OCR_UNAVAILABLE",
                &format!(
                    "The {label} OCR language pack is not available. Install it in Windows Settings or choose the other OCR language, then run again."
                ),
            ));
        }
    }

    if text.is_empty() {
        let message = if ocr_unavailable {
            format!("No text was extracted. The {label} OCR language pack is not available.")
        } else if ocr_empty {
            format!("{label} OCR returned no text from the image.")
        } else {
            "No text was extracted from the image.".to_string()
        };
        warnings.push(warning("NO_TEXT", &message));
    }

    let content = if text.is_empty() {
        String::new()
    } else {
        format!("## OCR Result\n\n{text}\n")
    };

    let mut summary = vec![format!(
        "Image: {width}x{height} pixels, format {format}."
    )];
    if ocr_applied {
        let tag = ocr_tag.as_deref().unwrap_or("unknown");
        summary.push(format!(
            "OCR engine: Windows.Media.Ocr ({label}, {tag})."
        ));
        summary.push(format!("OCR text: {} characters.", text.chars().count()));
    }
    if ocr_unavailable {
        summary.push(format!(
            "OCR unavailable: install the {label} OCR language pack or choose the other OCR language."
        ));
    }

    let metadata = json!({
        "schema_version": 1,
        "format": format,
        "width": width,
        "height": height,
        "ocr": {
            "language": label,
            "engine": "Windows.Media.Ocr",
            "tag": ocr_tag,
            "applied": ocr_applied,
        },
        "text_found": !text.is_empty(),
    });
    let mut metadata_bytes = serde_json::to_vec_pretty(&metadata)
        .map_err(|error| ConvertError::InvalidImage {
            message: error.to_string(),
        })?;
    metadata_bytes.push(b'\n');

    Ok(Converted {
        files: vec![
            OutputFile {
                path: "content.md".to_string(),
                bytes: content.into_bytes(),
            },
            OutputFile {
                path: "metadata/image.json".to_string(),
                bytes: metadata_bytes,
            },
        ],
        artifacts: vec![
            artifact("content", "content.md"),
            artifact("image_metadata", "metadata/image.json"),
        ],
        warnings,
        summary,
    })
}

/// Read the image size from the file header before any pixel buffer is made.
fn check_dimensions(bytes: &[u8], format: &str) -> Result<(), ConvertError> {
    let (width, height) = image_dimensions(bytes, format).ok_or_else(|| {
        ConvertError::InvalidImage {
            message: "could not read the image size".to_string(),
        }
    })?;
    if width == 0 || height == 0 {
        return Err(ConvertError::InvalidImage {
            message: "the image has no pixels".to_string(),
        });
    }
    let pixels = u64::from(width) * u64::from(height);
    if width > MAX_IMAGE_SIDE || height > MAX_IMAGE_SIDE || pixels > MAX_IMAGE_PIXELS {
        return Err(ConvertError::ImageTooLarge {
            width,
            height,
            limit: MAX_IMAGE_PIXELS,
            max_side: MAX_IMAGE_SIDE,
        });
    }
    Ok(())
}

fn image_dimensions(bytes: &[u8], format: &str) -> Option<(u32, u32)> {
    if format == "png" {
        if bytes.len() < 24
            || !bytes.starts_with(b"\x89PNG\r\n\x1a\n")
            || &bytes[12..16] != b"IHDR"
        {
            return None;
        }
        let width = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
        let height = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
        return Some((width, height));
    }

    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut index = 2usize;
    while index + 3 < bytes.len() {
        if bytes[index] != 0xFF {
            index += 1;
            continue;
        }
        while index < bytes.len() && bytes[index] == 0xFF {
            index += 1;
        }
        if index >= bytes.len() {
            break;
        }
        let marker = bytes[index];
        index += 1;
        if marker == 0x01 || marker == 0xD8 || (0xD0..=0xD7).contains(&marker) {
            continue;
        }
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        if index + 1 >= bytes.len() {
            break;
        }
        let length = u16::from_be_bytes([bytes[index], bytes[index + 1]]) as usize;
        if length < 2 || index + length > bytes.len() {
            break;
        }
        let is_sof = matches!(
            marker,
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
        );
        if is_sof {
            if length < 7 {
                break;
            }
            let height = u16::from_be_bytes([bytes[index + 3], bytes[index + 4]]) as u32;
            let width = u16::from_be_bytes([bytes[index + 5], bytes[index + 6]]) as u32;
            return Some((width, height));
        }
        index += length;
    }
    None
}

#[cfg(windows)]
fn decode_image(bytes: &[u8]) -> Result<(Vec<u8>, u32, u32), String> {
    use windows::Graphics::Imaging::{
        BitmapAlphaMode, BitmapDecoder, BitmapPixelFormat, SoftwareBitmap,
    };
    use windows::Storage::Streams::{Buffer, DataReader, DataWriter, InMemoryRandomAccessStream};

    crate::ocr::ensure_winrt_apartment();

    let writer = DataWriter::new().map_err(describe)?;
    writer.WriteBytes(bytes).map_err(describe)?;
    let buffer = writer.DetachBuffer().map_err(describe)?;

    let stream = InMemoryRandomAccessStream::new().map_err(describe)?;
    stream.WriteAsync(&buffer).map_err(describe)?.get().map_err(describe)?;
    stream.Seek(0).map_err(describe)?;

    let decoder = BitmapDecoder::CreateAsync(&stream)
        .map_err(describe)?
        .get()
        .map_err(describe)?;
    let frame = decoder
        .GetFrameAsync(0)
        .map_err(describe)?
        .get()
        .map_err(describe)?;
    let bitmap = frame
        .GetSoftwareBitmapAsync()
        .map_err(describe)?
        .get()
        .map_err(describe)?;
    let converted = SoftwareBitmap::ConvertWithAlpha(
        &bitmap,
        BitmapPixelFormat::Bgra8,
        BitmapAlphaMode::Ignore,
    )
    .map_err(describe)?;
    let width = u32::try_from(converted.PixelWidth().map_err(describe)?)
        .map_err(|_| "the image has no width".to_string())?;
    let height = u32::try_from(converted.PixelHeight().map_err(describe)?)
        .map_err(|_| "the image has no height".to_string())?;
    if width == 0 || height == 0 {
        return Err("the image has no pixels".to_string());
    }
    let capacity = width
        .checked_mul(height)
        .and_then(|value| value.checked_mul(4))
        .ok_or_else(|| "the image is too large".to_string())?;
    let output = Buffer::Create(capacity).map_err(describe)?;
    converted.CopyToBuffer(&output).map_err(describe)?;
    let reader = DataReader::FromBuffer(&output).map_err(describe)?;
    let mut pixels = vec![0u8; capacity as usize];
    reader.ReadBytes(&mut pixels).map_err(describe)?;

    // WinRT gives BGRA8. The OCR helper expects RGBA, like PDFium.
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    Ok((pixels, width, height))
}

#[cfg(not(windows))]
fn decode_image(_bytes: &[u8]) -> Result<(Vec<u8>, u32, u32), String> {
    Err("image OCR is only available on Windows".to_string())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_png_size_from_header() {
        let mut png = vec![0u8; 24];
        png[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        png[8..12].copy_from_slice(&13u32.to_be_bytes());
        png[12..16].copy_from_slice(b"IHDR");
        png[16..20].copy_from_slice(&800u32.to_be_bytes());
        png[20..24].copy_from_slice(&600u32.to_be_bytes());
        assert_eq!(image_dimensions(&png, "png"), Some((800, 600)));
    }

    #[test]
    fn reads_jpeg_size_from_sof_segment() {
        let jpeg = [
            0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x11, 0x08, 0x01, 0xE0, 0x02, 0x80, 0x03, 0x01, 0x11,
            0x00, 0x02, 0x11, 0x01, 0x03, 0x11, 0x01,
        ];
        assert_eq!(image_dimensions(&jpeg, "jpg"), Some((640, 480)));
    }
}

fn describe(error: impl std::fmt::Display) -> String {
    let message = error
        .to_string()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if message.chars().count() > 250 {
        let short: String = message.chars().take(250).collect();
        format!("{short}...")
    } else {
        message
    }
}
