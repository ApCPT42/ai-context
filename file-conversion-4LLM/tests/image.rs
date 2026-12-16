use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use file_conversion_4llm::{
    ConvertRequest, Format, Manifest, OcrLanguage, Status, convert, detect_file,
};

struct TempRoot {
    path: PathBuf,
}

impl TempRoot {
    fn new(tag: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "fc4llm-image-{}-{tag}-{nanos}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn output(&self, name: &str) -> PathBuf {
        let output = self.path.join(name);
        fs::create_dir(&output).unwrap();
        output
    }

    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.path.join(name);
        fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn read_manifest(package: &Path) -> Manifest {
    let text = fs::read_to_string(package.join("manifest.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

fn one_pixel_png() -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, 1, 1);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[255, 255, 255, 255]).unwrap();
        writer.finish().unwrap();
    }
    out
}

fn gif_header(width: u16, height: u16) -> Vec<u8> {
    let mut out = b"GIF89a".to_vec();
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]);
    out
}

fn bmp_header(width: u32, height: i32) -> Vec<u8> {
    let mut out = vec![0u8; 26];
    out[..2].copy_from_slice(b"BM");
    out[14..18].copy_from_slice(&40u32.to_le_bytes());
    out[18..22].copy_from_slice(&(width as i32).to_le_bytes());
    out[22..26].copy_from_slice(&height.to_le_bytes());
    out
}

fn tiff_header(width: u32, height: u32) -> Vec<u8> {
    let mut out = vec![0u8; 38];
    out[..2].copy_from_slice(b"II");
    out[2..4].copy_from_slice(&42u16.to_le_bytes());
    out[4..8].copy_from_slice(&8u32.to_le_bytes());
    out[8..10].copy_from_slice(&2u16.to_le_bytes());
    out[10..12].copy_from_slice(&256u16.to_le_bytes());
    out[12..14].copy_from_slice(&4u16.to_le_bytes());
    out[14..18].copy_from_slice(&1u32.to_le_bytes());
    out[18..22].copy_from_slice(&width.to_le_bytes());
    out[22..24].copy_from_slice(&257u16.to_le_bytes());
    out[24..26].copy_from_slice(&4u16.to_le_bytes());
    out[26..30].copy_from_slice(&1u32.to_le_bytes());
    out[30..34].copy_from_slice(&height.to_le_bytes());
    out
}

fn webp_vp8x(width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&22u32.to_le_bytes());
    out.extend_from_slice(b"WEBP");
    out.extend_from_slice(b"VP8X");
    out.extend_from_slice(&10u32.to_le_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]);
    let width = (width - 1).to_le_bytes();
    let height = (height - 1).to_le_bytes();
    out.extend_from_slice(&width[..3]);
    out.extend_from_slice(&height[..3]);
    out
}

fn one_pixel_bmp() -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&58u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&1i32.to_le_bytes());
    out.extend_from_slice(&1i32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&4u32.to_le_bytes());
    out.extend_from_slice(&2835i32.to_le_bytes());
    out.extend_from_slice(&2835i32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]);
    out
}

#[test]
fn detects_supported_image_formats() {
    let root = TempRoot::new("detect");
    let png_path = root.file("foto.png", &one_pixel_png());
    assert_eq!(detect_file(&png_path).unwrap().format, Format::Png);

    let jpg_path = root.file("foto.jpg", &[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10]);
    assert_eq!(detect_file(&jpg_path).unwrap().format, Format::Jpg);

    let cases = [
        ("foto.gif", gif_header(1, 1), Format::Gif),
        ("foto.bmp", bmp_header(1, 1), Format::Bmp),
        ("foto.tif", tiff_header(1, 1), Format::Tiff),
        ("foto.webp", webp_vp8x(1, 1), Format::Webp),
    ];
    for (name, bytes, format) in cases {
        let path = root.file(name, &bytes);
        assert_eq!(detect_file(&path).unwrap().format, format, "{name}");
    }
}

#[test]
fn huge_extra_image_formats_are_rejected_before_decode() {
    let root = TempRoot::new("huge-extra-images");
    let cases = [
        ("besar.gif", gif_header(6000, 6000)),
        ("besar.bmp", bmp_header(6000, 6000)),
        ("besar.tif", tiff_header(6000, 6000)),
        ("besar.webp", webp_vp8x(6000, 6000)),
    ];
    for (index, (name, bytes)) in cases.into_iter().enumerate() {
        let output = root.output(&format!("output-{index}"));
        let source = root.file(name, &bytes);
        let error = convert(&ConvertRequest::new(
            source.as_path(),
            output.as_path(),
            format!("task-image-huge-extra-{index}"),
        ))
        .unwrap_err();
        assert_eq!(error.code(), "image_too_large", "{name}");
        assert_eq!(fs::read_dir(&output).unwrap().count(), 0, "{name}");
    }
}

#[test]
fn huge_png_is_rejected_before_decode() {
    let root = TempRoot::new("huge-png");
    let output = root.output("output");
    let mut png = vec![0u8; 24];
    png[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
    png[8..12].copy_from_slice(&13u32.to_be_bytes());
    png[12..16].copy_from_slice(b"IHDR");
    png[16..20].copy_from_slice(&6000u32.to_be_bytes());
    png[20..24].copy_from_slice(&6000u32.to_be_bytes());
    let source = root.file("besar.png", &png);

    let error = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-image-huge-png",
    ))
    .unwrap_err();
    assert_eq!(error.code(), "image_too_large");
    assert_eq!(fs::read_dir(&output).unwrap().count(), 0);
}

#[test]
fn huge_jpeg_is_rejected_before_decode() {
    let root = TempRoot::new("huge-jpeg");
    let output = root.output("output");
    let jpeg = [
        0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x11, 0x08, 0x4E, 0x20, 0x4E, 0x20, 0x03, 0x01, 0x11,
        0x00, 0x02, 0x11, 0x01, 0x03, 0x11, 0x01,
    ];
    let source = root.file("besar.jpg", &jpeg);

    let error = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-image-huge-jpg",
    ))
    .unwrap_err();
    assert_eq!(error.code(), "image_too_large");
    assert_eq!(fs::read_dir(&output).unwrap().count(), 0);
}

#[test]
fn png_image_is_decoded_and_metadata_is_written() {
    let root = TempRoot::new("png");
    let output = root.output("output");
    let source = root.file("putih.png", &one_pixel_png());

    let outcome = convert(
        &ConvertRequest::new(source.as_path(), output.as_path(), "task-image-png")
            .with_ocr_language(OcrLanguage::En),
    )
    .unwrap();

    let metadata_text =
        fs::read_to_string(outcome.package_dir.join("metadata/image.json")).unwrap();
    let metadata: serde_json::Value = serde_json::from_str(&metadata_text).unwrap();
    assert_eq!(metadata["format"], "png");
    assert_eq!(metadata["width"], 1);
    assert_eq!(metadata["height"], 1);
    assert_eq!(metadata["ocr"]["engine"], "Windows.Media.Ocr");
    assert!(outcome.package_dir.join("content.md").is_file());
    assert_eq!(outcome.manifest.status, Status::Partial);
}

#[test]
fn bmp_image_is_decoded_and_metadata_is_written() {
    let root = TempRoot::new("bmp");
    let output = root.output("output");
    let source = root.file("putih.bmp", &one_pixel_bmp());

    let outcome = convert(
        &ConvertRequest::new(source.as_path(), output.as_path(), "task-image-bmp")
            .with_ocr_language(OcrLanguage::En),
    )
    .unwrap();

    let metadata_text =
        fs::read_to_string(outcome.package_dir.join("metadata/image.json")).unwrap();
    let metadata: serde_json::Value = serde_json::from_str(&metadata_text).unwrap();
    assert_eq!(metadata["format"], "bmp");
    assert_eq!(metadata["width"], 1);
    assert_eq!(metadata["height"], 1);
    assert!(outcome.package_dir.join("content.md").is_file());
    assert_eq!(outcome.manifest.status, Status::Partial);
}

#[test]
fn gif_tiff_and_webp_fixtures_are_decoded_and_ocr_applied() {
    if !file_conversion_4llm::ocr_engine_available(OcrLanguage::En) {
        eprintln!("skipping OCR test: no English Windows OCR language pack is installed");
        return;
    }

    let root = TempRoot::new("extra-formats");
    let cases = [
        ("ocr_sample.gif", "gif"),
        ("ocr_sample.tiff", "tiff"),
        ("ocr_sample.webp", "webp"),
    ];
    for (index, (name, format)) in cases.into_iter().enumerate() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join(name);
        let source = root.file(name, &fs::read(&fixture).unwrap());
        let output = root.output(&format!("output-{index}"));
        let outcome = convert(
            &ConvertRequest::new(
                source.as_path(),
                output.as_path(),
                format!("task-image-{format}"),
            )
            .with_ocr_language(OcrLanguage::En),
        )
        .unwrap();

        let metadata_text =
            fs::read_to_string(outcome.package_dir.join("metadata/image.json")).unwrap();
        let metadata: serde_json::Value = serde_json::from_str(&metadata_text).unwrap();
        assert_eq!(metadata["format"], format, "{name}: {metadata_text}");
        assert_eq!(metadata["width"], 600, "{name}: {metadata_text}");
        assert_eq!(metadata["height"], 180, "{name}: {metadata_text}");
        assert_eq!(
            metadata["ocr"]["applied"], true,
            "{name}: {metadata_text}"
        );

        let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
        assert!(content.contains("## OCR Result"), "{name}: {content}");
        let upper = content.to_uppercase();
        assert!(upper.contains("OCR"), "{name}: {content}");
        assert!(upper.contains("12345"), "{name}: {content}");
    }
}

#[test]
fn scanned_jpeg_uses_english_ocr() {
    if !file_conversion_4llm::ocr_engine_available(OcrLanguage::En) {
        eprintln!("skipping OCR test: no English Windows OCR language pack is installed");
        return;
    }

    let root = TempRoot::new("jpg-ocr");
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("scanned.pdf");
    let pdf_source = root.file("scan.pdf", &fs::read(fixture).unwrap());
    let pdf_output = root.output("pdf-output");
    let pdf_outcome = convert(
        &ConvertRequest::new(pdf_source.as_path(), pdf_output.as_path(), "task-image-pdf")
            .with_ocr_language(OcrLanguage::En),
    )
    .unwrap();
    let image_artifact = pdf_outcome
        .manifest
        .artifacts
        .iter()
        .find(|artifact| artifact.kind == "image")
        .expect("the scanned PDF has an extracted image");
    let image_bytes = fs::read(pdf_outcome.package_dir.join(&image_artifact.path)).unwrap();
    assert!(image_artifact.path.ends_with(".jpg"), "{}", image_artifact.path);
    let jpg_source = root.file("scan.jpg", &image_bytes);

    let output = root.output("jpg-output");
    let outcome = convert(
        &ConvertRequest::new(jpg_source.as_path(), output.as_path(), "task-image-jpg")
            .with_ocr_language(OcrLanguage::En),
    )
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("## OCR Result"), "{content}");
    assert!(content.contains("12345"), "{content}");
    assert!(content.to_uppercase().contains("SCAN"), "{content}");

    let manifest = read_manifest(&outcome.package_dir);
    assert!(
        manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "OCR_APPLIED" && warning.message.contains("English")),
        "{:?}",
        manifest.warnings
    );
}
