use serde_json::json;

use crate::converters::{Converted, OutputFile, artifact, warning};
use crate::error::ConvertError;
use crate::manifest::OcrLanguage;
use crate::ocr::Recognizer;

/// Largest image accepted for decode and OCR.
const MAX_IMAGE_PIXELS: u64 = 25_000_000;
/// Largest allowed side for decode and OCR. Windows OCR also uses 10,000.
const MAX_IMAGE_SIDE: u32 = 10_000;

/// Convert one image (PNG, JPEG, GIF, BMP, TIFF, or WebP) into Markdown using
/// local Windows OCR.
pub(crate) fn convert(
    bytes: &[u8],
    extension: &str,
    ocr_language: OcrLanguage,
) -> Result<Converted, ConvertError> {
    let format = match extension {
        "png" => "png",
        "jpg" | "jpeg" => "jpg",
        "gif" => "gif",
        "bmp" => "bmp",
        "tif" | "tiff" => "tiff",
        "webp" => "webp",
        _ => {
            return Err(ConvertError::InvalidImage {
                message: format!("unsupported image format '.{extension}'"),
            });
        }
    };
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
    match format {
        "png" => png_dimensions(bytes),
        "jpg" => jpeg_dimensions(bytes),
        "gif" => gif_dimensions(bytes),
        "bmp" => bmp_dimensions(bytes),
        "tiff" => tiff_dimensions(bytes),
        "webp" => webp_dimensions(bytes),
        _ => None,
    }
}

fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24
        || !bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || &bytes[12..16] != b"IHDR"
    {
        return None;
    }
    let width = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
    let height = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
    Some((width, height))
}

fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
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

fn gif_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 10 || !(bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        return None;
    }
    let width = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
    let height = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
    Some((width, height))
}

fn bmp_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 18 || !bytes.starts_with(b"BM") {
        return None;
    }
    let header_size = u32::from_le_bytes(bytes[14..18].try_into().ok()?);
    if header_size == 12 {
        if bytes.len() < 22 {
            return None;
        }
        let width = u16::from_le_bytes([bytes[18], bytes[19]]) as u32;
        let height = u16::from_le_bytes([bytes[20], bytes[21]]) as u32;
        return Some((width, height));
    }
    if header_size < 40 || bytes.len() < 26 {
        return None;
    }
    let width = i32::from_le_bytes(bytes[18..22].try_into().ok()?);
    let height = i32::from_le_bytes(bytes[22..26].try_into().ok()?);
    if width <= 0 {
        return None;
    }
    Some((width as u32, height.unsigned_abs()))
}

fn tiff_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 8 {
        return None;
    }
    let little = match &bytes[..2] {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let read_u16 = |offset: usize| -> Option<u16> {
        let slice = bytes.get(offset..offset + 2)?;
        Some(if little {
            u16::from_le_bytes([slice[0], slice[1]])
        } else {
            u16::from_be_bytes([slice[0], slice[1]])
        })
    };
    let read_u32 = |offset: usize| -> Option<u32> {
        let slice = bytes.get(offset..offset + 4)?;
        Some(if little {
            u32::from_le_bytes(slice.try_into().ok()?)
        } else {
            u32::from_be_bytes(slice.try_into().ok()?)
        })
    };
    if read_u16(2)? != 42 {
        return None;
    }
    let ifd_offset = read_u32(4)? as usize;
    let entry_count = read_u16(ifd_offset)? as usize;
    let mut width = None;
    let mut height = None;
    for index in 0..entry_count {
        let entry = ifd_offset
            .checked_add(2)?
            .checked_add(index.checked_mul(12)?)?;
        if entry.checked_add(12)? > bytes.len() {
            break;
        }
        let tag = read_u16(entry)?;
        if tag != 256 && tag != 257 {
            continue;
        }
        let kind = read_u16(entry + 2)?;
        let count = read_u32(entry + 4)?;
        if count != 1 {
            continue;
        }
        let value = match kind {
            1 => u32::from(*bytes.get(entry + 8)?),
            3 => u32::from(read_u16(entry + 8)?),
            4 => read_u32(entry + 8)?,
            _ => continue,
        };
        if tag == 256 {
            width = Some(value);
        } else {
            height = Some(value);
        }
        if width.is_some() && height.is_some() {
            break;
        }
    }
    Some((width?, height?))
}

fn webp_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 16 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return None;
    }
    match &bytes[12..16] {
        b"VP8X" => {
            if bytes.len() < 30 {
                return None;
            }
            let width = read_le24(bytes, 24)? + 1;
            let height = read_le24(bytes, 27)? + 1;
            Some((width, height))
        }
        b"VP8L" => {
            if bytes.len() < 25 || bytes[20] != 0x2F {
                return None;
            }
            let b0 = u32::from(bytes[21]);
            let b1 = u32::from(bytes[22]);
            let b2 = u32::from(bytes[23]);
            let b3 = u32::from(bytes[24]);
            let width = (b0 | ((b1 & 0x3F) << 8)) + 1;
            let height = (((b1 >> 6) & 0x03) | (b2 << 2) | ((b3 & 0x0F) << 10)) + 1;
            Some((width, height))
        }
        b"VP8 " => {
            if bytes.len() < 30 || bytes[23] != 0x9D || bytes[24] != 0x01 || bytes[25] != 0x2A {
                return None;
            }
            let width = u32::from(u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3FFF);
            let height = u32::from(u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3FFF);
            Some((width, height))
        }
        _ => None,
    }
}

fn read_le24(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 3)?;
    Some(u32::from(slice[0]) | (u32::from(slice[1]) << 8) | (u32::from(slice[2]) << 16))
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

    #[test]
    fn reads_extra_image_sizes_from_headers() {
        let mut gif = b"GIF89a".to_vec();
        gif.extend_from_slice(&320u16.to_le_bytes());
        gif.extend_from_slice(&200u16.to_le_bytes());
        gif.extend_from_slice(&[0, 0]);
        assert_eq!(image_dimensions(&gif, "gif"), Some((320, 200)));

        let mut bmp = vec![0u8; 26];
        bmp[..2].copy_from_slice(b"BM");
        bmp[14..18].copy_from_slice(&40u32.to_le_bytes());
        bmp[18..22].copy_from_slice(&640i32.to_le_bytes());
        bmp[22..26].copy_from_slice(&(-480i32).to_le_bytes());
        assert_eq!(image_dimensions(&bmp, "bmp"), Some((640, 480)));

        let mut tiff = vec![0u8; 38];
        tiff[..2].copy_from_slice(b"II");
        tiff[2..4].copy_from_slice(&42u16.to_le_bytes());
        tiff[4..8].copy_from_slice(&8u32.to_le_bytes());
        tiff[8..10].copy_from_slice(&2u16.to_le_bytes());
        tiff[10..12].copy_from_slice(&256u16.to_le_bytes());
        tiff[12..14].copy_from_slice(&4u16.to_le_bytes());
        tiff[14..18].copy_from_slice(&1u32.to_le_bytes());
        tiff[18..22].copy_from_slice(&800u32.to_le_bytes());
        tiff[22..24].copy_from_slice(&257u16.to_le_bytes());
        tiff[24..26].copy_from_slice(&4u16.to_le_bytes());
        tiff[26..30].copy_from_slice(&1u32.to_le_bytes());
        tiff[30..34].copy_from_slice(&600u32.to_le_bytes());
        assert_eq!(image_dimensions(&tiff, "tiff"), Some((800, 600)));

        let mut webp = Vec::new();
        webp.extend_from_slice(b"RIFF");
        webp.extend_from_slice(&22u32.to_le_bytes());
        webp.extend_from_slice(b"WEBP");
        webp.extend_from_slice(b"VP8X");
        webp.extend_from_slice(&10u32.to_le_bytes());
        webp.extend_from_slice(&[0, 0, 0, 0]);
        webp.extend_from_slice(&[0x1F, 0x03, 0x00]);
        webp.extend_from_slice(&[0x57, 0x02, 0x00]);
        assert_eq!(image_dimensions(&webp, "webp"), Some((800, 600)));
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
