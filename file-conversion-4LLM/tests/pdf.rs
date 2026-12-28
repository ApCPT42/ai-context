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
            "fc4llm-pdf-test-{}-{tag}-{nanos}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn output(&self) -> PathBuf {
        let output = self.path.join("output");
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

/// Build a small PDF with one page per entry. `None` makes a page without a
/// text layer, like a scanned page.
fn build_pdf(pages: &[Option<&str>]) -> Vec<u8> {
    let count = pages.len();
    let page_ids: Vec<usize> = (0..count).map(|index| 5 + index * 2).collect();

    let mut objects: Vec<String> = Vec::new();
    objects.push("<< /Type /Catalog /Pages 2 0 R >>".to_string());
    let kids = page_ids
        .iter()
        .map(|id| format!("{id} 0 R"))
        .collect::<Vec<_>>()
        .join(" ");
    objects.push(format!(
        "<< /Type /Pages /Kids [{kids}] /Count {count} >>"
    ));
    objects.push(
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_string(),
    );
    objects.push("<< /Producer (AI Context test) >>".to_string());

    for (index, text) in pages.iter().enumerate() {
        let content_id = 6 + index * 2;
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents {content_id} 0 R >>"
        ));
        let stream = text
            .map(|value| format!("BT /F1 14 Tf 72 720 Td ({}) Tj ET", escape_pdf(value)))
            .unwrap_or_default();
        objects.push(format!(
            "<< /Length {} >>\nstream\n{stream}\nendstream",
            stream.len()
        ));
    }

    let objects: Vec<Vec<u8>> = objects.into_iter().map(String::into_bytes).collect();
    assemble_pdf(&objects)
}

fn assemble_pdf(objects: &[Vec<u8>]) -> Vec<u8> {
    let mut out = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        out.extend_from_slice(object);
        out.extend_from_slice(b"\nendobj\n");
    }

    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
    out.extend_from_slice(b"0000000000 65535 f \n");
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R /Info 4 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

fn build_pdf_with_image() -> Vec<u8> {
    let image = [0xFFu8, 0x00, 0x00];
    let content = b"BT /F1 14 Tf 72 720 Td (Halo gambar) Tj ET q 8 0 0 8 72 680 cm /Im1 Do Q";
    let mut image_object = format!(
        "<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length {} >>\nstream\n",
        image.len()
    )
    .into_bytes();
    image_object.extend_from_slice(&image);
    image_object.extend_from_slice(b"\nendstream");

    let mut content_object = format!("<< /Length {} >>\nstream\n", content.len()).into_bytes();
    content_object.extend_from_slice(content);
    content_object.extend_from_slice(b"\nendstream");

    assemble_pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [5 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_vec(),
        image_object,
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> /XObject << /Im1 4 0 R >> >> /Contents 6 0 R >>".to_vec(),
        content_object,
    ])
}

fn build_pdf_with_table() -> Vec<u8> {
    let content = b"BT /F1 10 Tf\n1 0 0 1 72 720 Tm (Laporan penjualan) Tj\n1 0 0 1 72 700 Tm (Wilayah) Tj\n1 0 0 1 200 700 Tm (Kuartal) Tj\n1 0 0 1 320 700 Tm (Nilai) Tj\n1 0 0 1 72 684 Tm (Jakarta) Tj\n1 0 0 1 200 684 Tm (Q1) Tj\n1 0 0 1 320 684 Tm (120) Tj\n1 0 0 1 72 668 Tm (Bandung) Tj\n1 0 0 1 200 668 Tm (Q2) Tj\n1 0 0 1 320 668 Tm (95) Tj\n1 0 0 1 72 640 Tm (Selesai) Tj\nET";
    let mut content_object = format!("<< /Length {} >>\nstream\n", content.len()).into_bytes();
    content_object.extend_from_slice(content);
    content_object.extend_from_slice(b"\nendstream");
    assemble_pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [4 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents 5 0 R >>".to_vec(),
        content_object,
    ])
}

fn build_pdf_with_links() -> Vec<u8> {
    let page_one_content = b"BT /F1 14 Tf 72 720 Td (Kunjungi situs) Tj ET\nBT /F1 14 Tf 72 690 Td (Lompat ke halaman dua) Tj ET";
    let page_two_content = b"BT /F1 14 Tf 72 720 Td (Halaman kedua) Tj ET";
    let stream = |content: &[u8]| {
        let mut object = format!("<< /Length {} >>\nstream\n", content.len()).into_bytes();
        object.extend_from_slice(content);
        object.extend_from_slice(b"\nendstream");
        object
    };
    assemble_pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [4 0 R 9 0 R] /Count 2 >>".to_vec(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents 5 0 R /Annots [6 0 R 7 0 R 8 0 R] >>".to_vec(),
        stream(page_one_content),
        b"<< /Type /Annot /Subtype /Link /Rect [72 712 220 740] /Border [0 0 0] /A << /S /URI /URI (https://example.com/laporan) >> >>".to_vec(),
        b"<< /Type /Annot /Subtype /Link /Rect [72 682 250 710] /Border [0 0 0] /Dest [9 0 R /Fit] >>".to_vec(),
        b"<< /Type /Annot /Subtype /Link /Rect [0 0 1 1] /Border [0 0 0] /A << /S /Launch /F (berkas.txt) >> >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents 10 0 R >>".to_vec(),
        stream(page_two_content),
    ])
}

fn build_pdf_with_outline() -> Vec<u8> {
    let page_one_content = b"BT /F1 14 Tf 72 720 Td (Bab satu) Tj ET";
    let page_two_content = b"BT /F1 14 Tf 72 720 Td (Bab dua) Tj ET";
    let stream = |content: &[u8]| {
        let mut object = format!("<< /Length {} >>\nstream\n", content.len()).into_bytes();
        object.extend_from_slice(content);
        object.extend_from_slice(b"\nendstream");
        object
    };
    assemble_pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R /Outlines 8 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [4 0 R 6 0 R] /Count 2 >>".to_vec(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents 5 0 R >>".to_vec(),
        stream(page_one_content),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents 7 0 R >>".to_vec(),
        stream(page_two_content),
        b"<< /Type /Outlines /First 9 0 R /Last 12 0 R /Count 4 >>".to_vec(),
        b"<< /Title (Bab Satu) /Parent 8 0 R /Dest [4 0 R /Fit] /Next 11 0 R /First 10 0 R /Last 10 0 R /Count 1 >>".to_vec(),
        b"<< /Title (Bagian A) /Parent 9 0 R /Dest [6 0 R /Fit] >>".to_vec(),
        b"<< /Title (Situs) /Parent 8 0 R /Prev 9 0 R /Next 12 0 R /A << /S /URI /URI (https://example.com/bab-dua) >> >>".to_vec(),
        b"<< /Title (Tanpa Tujuan) /Parent 8 0 R /Prev 11 0 R >>".to_vec(),
    ])
}

fn build_pdf_with_column_text(columns: &[(&[&str], f32)]) -> Vec<u8> {
    let mut stream = String::from("BT /F1 10 Tf\n");
    for (lines, x) in columns {
        for (row, line) in lines.iter().enumerate() {
            let y = 720.0 - row as f32 * 14.0;
            stream.push_str(&format!("1 0 0 1 {x} {y} Tm ({}) Tj\n", escape_pdf(line)));
        }
    }
    stream.push_str("ET");
    let content = stream.into_bytes();
    let mut content_object = format!("<< /Length {} >>\nstream\n", content.len()).into_bytes();
    content_object.extend_from_slice(&content);
    content_object.extend_from_slice(b"\nendstream");
    assemble_pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [4 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents 5 0 R >>".to_vec(),
        content_object,
    ])
}

fn build_pdf_with_large_image() -> Vec<u8> {
    let image = [0xFFu8, 0x00, 0x00];
    let content = b"BT /F1 14 Tf 72 720 Td (Halo besar) Tj ET q 8 0 0 8 72 680 cm /Im1 Do Q";
    let mut image_object = format!(
        "<< /Type /XObject /Subtype /Image /Width 6000 /Height 6000 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length {} >>\nstream\n",
        image.len()
    )
    .into_bytes();
    image_object.extend_from_slice(&image);
    image_object.extend_from_slice(b"\nendstream");

    let mut content_object = format!("<< /Length {} >>\nstream\n", content.len()).into_bytes();
    content_object.extend_from_slice(content);
    content_object.extend_from_slice(b"\nendstream");

    assemble_pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [5 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_vec(),
        image_object,
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> /XObject << /Im1 4 0 R >> >> /Contents 6 0 R >>".to_vec(),
        content_object,
    ])
}

fn scanned_pdf() -> Vec<u8> {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("scanned.pdf");
    fs::read(fixture).unwrap()
}

fn outline_pdf_fixture() -> Vec<u8> {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("pdf_outline.pdf");
    fs::read(fixture).unwrap()
}

fn escape_pdf(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('(', "\\(")
        .replace(')', "\\)")
}

#[test]
fn converts_pdf_text_and_warns_for_a_page_without_text() {
    let root = TempRoot::new("text");
    let output = root.output();
    let bytes = build_pdf(&[Some("Halo dunia"), Some("Baris kedua"), None]);
    let source = root.file("laporan.pdf", &bytes);

    assert_eq!(detect_file(&source).unwrap().format, Format::Pdf);
    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-pdf",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("## Page 1"), "{content}");
    assert!(content.contains("Halo dunia"), "{content}");
    assert!(content.contains("## Page 2"), "{content}");
    assert!(content.contains("Baris kedua"), "{content}");
    assert!(!content.contains("## Page 3"), "{content}");

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.source.format, "pdf");
    assert_eq!(manifest.status, Status::Partial);
    assert!(
        manifest
            .warnings
            .iter()
            .any(|item| item.code == "PAGE_NO_TEXT" && item.message.contains('3')),
        "{:?}",
        manifest.warnings
    );
    assert!(
        !manifest
            .warnings
            .iter()
            .any(|item| item.code == "OCR_APPLIED"),
        "{:?}",
        manifest.warnings
    );
    assert_eq!(fs::read(&source).unwrap(), bytes);
}

#[test]
fn installed_ocr_packs_have_supported_tags() {
    for pack in file_conversion_4llm::installed_ocr_packs() {
        assert!(
            pack.language.tags().contains(&pack.tag.as_str()),
            "unexpected OCR tag: {}",
            pack.tag
        );
    }
}

#[test]
fn pdf_large_image_is_skipped_before_render() {
    let root = TempRoot::new("large-image");
    let output = root.output();
    let source = root.file("besar.pdf", &build_pdf_with_large_image());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-pdf-large-image",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("Halo besar"), "{content}");
    assert!(!outcome.package_dir.join("images").exists());
    assert!(
        outcome
            .manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "IMAGES_NOT_EXTRACTED"
                && warning.message.contains("could not be extracted")),
        "{:?}",
        outcome.manifest.warnings
    );
}

#[test]
fn scanned_pdf_uses_the_chosen_english_ocr_pack() {
    if !file_conversion_4llm::ocr_engine_available(OcrLanguage::En) {
        eprintln!("skipping OCR test: no English Windows OCR language pack is installed");
        return;
    }

    let root = TempRoot::new("ocr");
    let output = root.output();
    let bytes = scanned_pdf();
    let source = root.file("scan-ocr.pdf", &bytes);

    let outcome = convert(
        &ConvertRequest::new(source.as_path(), output.as_path(), "task-pdf-ocr")
            .with_ocr_language(OcrLanguage::En),
    )
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("## Page 1 (OCR)"), "{content}");
    assert!(content.contains("12345"), "{content}");
    assert!(content.to_uppercase().contains("SCAN"), "{content}");

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial);
    assert!(
        manifest
            .warnings
            .iter()
            .any(|item| item.code == "OCR_APPLIED" && item.message.contains("English")),
        "{:?}",
        manifest.warnings
    );
    assert!(
        !manifest
            .warnings
            .iter()
            .any(|item| item.code == "OCR_UNAVAILABLE"),
        "{:?}",
        manifest.warnings
    );
}

#[test]
fn missing_chosen_ocr_pack_is_reported() {
    if file_conversion_4llm::ocr_engine_available(OcrLanguage::Id) {
        eprintln!("skipping missing-pack test: the Indonesian OCR pack is installed");
        return;
    }

    let root = TempRoot::new("ocr-missing");
    let output = root.output();
    let bytes = scanned_pdf();
    let source = root.file("scan-missing-id.pdf", &bytes);

    let outcome = convert(
        &ConvertRequest::new(source.as_path(), output.as_path(), "task-pdf-ocr-missing")
            .with_ocr_language(OcrLanguage::Id),
    )
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(!content.contains("## Page"), "{content}");
    assert!(content.contains("## Images"), "{content}");
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial);
    assert!(
        manifest.warnings.iter().any(|item| item.code == "OCR_UNAVAILABLE"
            && item.message.contains("Indonesian")),
        "{:?}",
        manifest.warnings
    );
    assert!(manifest.warnings.iter().any(|item| item.code == "PAGE_NO_TEXT"));
    assert!(manifest.warnings.iter().any(|item| item.code == "NO_TEXT"));
}

#[test]
fn pdf_table_is_reconstructed_as_markdown() {
    let root = TempRoot::new("table");
    let output = root.output();
    let source = root.file("tabel.pdf", &build_pdf_with_table());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-pdf-table",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("Laporan penjualan"), "{content}");
    assert!(
        content.contains(
            "| Wilayah | Kuartal | Nilai |\n| --- | --- | --- |\n| Jakarta | Q1 | 120 |\n| Bandung | Q2 | 95 |"
        ),
        "{content}"
    );
    assert!(content.contains("Selesai"), "{content}");

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial);
    assert!(
        manifest.warnings.iter().any(|warning| {
            warning.code == "LAYOUT_NOT_RECONSTRUCTED"
                && warning.message.contains("1 simple table(s)")
        }),
        "{:?}",
        manifest.warnings
    );
    let readme = fs::read_to_string(outcome.package_dir.join("README.md")).unwrap();
    assert!(readme.contains("Tables reconstructed: 1."), "{readme}");
}

#[test]
fn pdf_multi_column_text_is_not_turned_into_a_table() {
    let two_columns = build_pdf_with_column_text(&[
        (
            &[
                "Laporan tahunan ini memuat ringkasan",
                "kegiatan utama perusahaan selama satu",
                "tahun berjalan beserta rencana kerja",
                "yang sudah disetujui oleh direksi.",
            ],
            60.0,
        ),
        (
            &[
                "Bagian kedua menjelaskan hasil usaha",
                "dan perkembangan keuangan perusahaan",
                "pada semester pertama tahun ini,",
                "termasuk proyeksi untuk tahun depan.",
            ],
            330.0,
        ),
    ]);
    let three_columns = build_pdf_with_column_text(&[
        (
            &[
                "Laporan tahunan memuat",
                "ringkasan kegiatan utama",
                "perusahaan selama tahun",
                "berjalan dengan baik,",
                "kata direktur utama.",
            ],
            50.0,
        ),
        (
            &[
                "Pada bagian kedua dijelaskan",
                "hasil usaha dan kondisi",
                "keuangan perusahaan yang",
                "dicatat pada semester",
                "pertama tahun ini.",
            ],
            220.0,
        ),
        (
            &[
                "Rencana kerja berikutnya",
                "juga dibahas secara",
                "singkat termasuk target",
                "penjualan dan investasi",
                "untuk tahun depan.",
            ],
            390.0,
        ),
    ]);

    for (tag, bytes, fragment) in [
        ("two", two_columns, "Laporan tahunan ini memuat ringkasan"),
        ("three", three_columns, "Laporan tahunan memuat"),
    ] {
        let root = TempRoot::new(&format!("columns-{tag}"));
        let output = root.output();
        let source = root.file("kolom.pdf", &bytes);
        let outcome = convert(&ConvertRequest::new(
            source.as_path(),
            output.as_path(),
            &format!("task-pdf-columns-{tag}"),
        ))
        .unwrap();

        let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
        assert!(content.contains(fragment), "{tag}: {content}");
        assert!(!content.contains("| --- |"), "{tag}: {content}");

        let manifest = read_manifest(&outcome.package_dir);
        assert!(
            manifest.warnings.iter().any(|warning| {
                warning.code == "LAYOUT_NOT_RECONSTRUCTED"
                    && warning
                        .message
                        .contains("Layout and tables are not reconstructed")
            }),
            "{tag}: {:?}",
            manifest.warnings
        );
        let readme = fs::read_to_string(outcome.package_dir.join("README.md")).unwrap();
        assert!(!readme.contains("Tables reconstructed:"), "{tag}: {readme}");
    }
}

#[test]
fn pdf_links_are_extracted_to_markdown() {
    let root = TempRoot::new("links");
    let output = root.output();
    let source = root.file("tautan.pdf", &build_pdf_with_links());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-pdf-links",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(
        content.contains("## Links\n\n- Page 1: [Kunjungi situs](https://example.com/laporan)\n- Page 1: [Lompat ke halaman dua](#page-2)\n"),
        "{content}"
    );
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial);
    assert!(
        manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "LINKS_NOT_EXTRACTED"
                && warning.message.contains("1 link(s)")),
        "{:?}",
        manifest.warnings
    );
    let readme = fs::read_to_string(outcome.package_dir.join("README.md")).unwrap();
    assert!(readme.contains("Links extracted: 2."), "{readme}");
    assert!(readme.contains("Links not extracted: 1."), "{readme}");
}

#[test]
fn pdf_outline_is_extracted_to_markdown() {
    let root = TempRoot::new("outline");
    let output = root.output();
    let source = root.file("garis.pdf", &build_pdf_with_outline());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-pdf-outline",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(
        content.starts_with(
            "## Outline\n\n- [Bab Satu](#page-1)\n  - [Bagian A](#page-2)\n- [Situs](https://example.com/bab-dua)\n- Tanpa Tujuan\n\n## Page 1"
        ),
        "{content}"
    );
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial);
    assert!(
        manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "OUTLINE_NOT_EXTRACTED"
                && warning.message.contains("1 outline entries")),
        "{:?}",
        manifest.warnings
    );
    let readme = fs::read_to_string(outcome.package_dir.join("README.md")).unwrap();
    assert!(readme.contains("Outline entries extracted: 4."), "{readme}");
    assert!(readme.contains("Outline entries not extracted: 1."), "{readme}");
}

#[test]
fn real_pdf_outline_is_extracted() {
    let root = TempRoot::new("real-outline");
    let output = root.output();
    let source = root.file("garis-libreoffice.pdf", &outline_pdf_fixture());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-real-pdf-outline",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.starts_with("## Outline\n\n"), "{content}");
    assert!(content.contains("- [Bab Satu](#page-1)"), "{content}");
    assert!(content.contains("  - [Bagian A](#page-1)"), "{content}");
    assert!(content.contains("- [Bab Dua](#page-2)"), "{content}");
    let manifest = read_manifest(&outcome.package_dir);
    assert!(
        manifest
            .warnings
            .iter()
            .all(|warning| warning.code != "OUTLINE_NOT_EXTRACTED"),
        "{:?}",
        manifest.warnings
    );
    let readme = fs::read_to_string(outcome.package_dir.join("README.md")).unwrap();
    assert!(readme.contains("Outline entries extracted: 3."), "{readme}");
}

#[test]
fn pdf_images_are_extracted() {
    let root = TempRoot::new("images");
    let output = root.output();
    let bytes = build_pdf_with_image();
    let source = root.file("bergambar.pdf", &bytes);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-pdf-images",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("Halo gambar"), "{content}");
    assert!(content.contains("## Images"), "{content}");
    assert!(content.contains("![image](images/image_1.png)"), "{content}");

    let image = fs::read(outcome.package_dir.join("images/image_1.png")).unwrap();
    assert!(image.starts_with(b"\x89PNG\r\n\x1a\n"), "not a PNG image");

    let metadata_text =
        fs::read_to_string(outcome.package_dir.join("metadata/images.json")).unwrap();
    let metadata: serde_json::Value = serde_json::from_str(&metadata_text).unwrap();
    assert_eq!(metadata["images"][0]["page"], 1);
    assert_eq!(metadata["images"][0]["path"], "images/image_1.png");
    assert_eq!(metadata["images"][0]["width"], 1);
    assert_eq!(metadata["images"][0]["height"], 1);

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial);
    assert!(
        manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "LAYOUT_NOT_RECONSTRUCTED"),
        "{:?}",
        manifest.warnings
    );
    assert!(
        manifest
            .warnings
            .iter()
            .all(|warning| warning.code != "IMAGES_NOT_EXTRACTED"),
        "{:?}",
        manifest.warnings
    );

    let readme = fs::read_to_string(outcome.package_dir.join("README.md")).unwrap();
    assert!(
        readme.contains("Layout and tables are not reconstructed"),
        "{readme}"
    );
}

#[test]
fn scanned_pdf_is_partial_with_a_no_text_warning() {
    let root = TempRoot::new("scanned");
    let output = root.output();
    let source = root.file("scan.pdf", &build_pdf(&[None, None]));

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-scan",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.is_empty(), "{content}");
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial);
    assert!(manifest.warnings.iter().any(|item| item.code == "PAGE_NO_TEXT"));
    assert!(manifest.warnings.iter().any(|item| item.code == "NO_TEXT"));
}

#[test]
fn broken_pdf_leaves_no_package() {
    let root = TempRoot::new("broken");
    let output = root.output();
    let source = root.file("rusak.pdf", b"%PDF-1.7\nnot a real pdf\n");

    let error = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-broken",
    ))
    .unwrap_err();
    assert_eq!(error.code(), "invalid_pdf");
    assert_eq!(fs::read_dir(&output).unwrap().count(), 0);
}
