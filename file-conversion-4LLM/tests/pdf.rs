use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use file_conversion_4llm::{ConvertRequest, Format, Manifest, Status, convert, detect_file};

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

    let mut out = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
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
    assert_eq!(fs::read(&source).unwrap(), bytes);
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

    assert_eq!(
        fs::read(outcome.package_dir.join("content.md")).unwrap(),
        Vec::<u8>::new()
    );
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
