use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use file_conversion_4llm::{
    ConvertError, ConvertRequest, Format, Manifest, Status, convert, detect_file,
};

const SAMPLE: &[u8] = include_bytes!("fixtures/sample.doc");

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
            "fc4llm-doc-{}-{tag}-{nanos}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn output(&self) -> PathBuf {
        let output = self.path.join("output folder");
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

#[test]
fn detects_legacy_doc_files() {
    let root = TempRoot::new("detect");
    let source = root.file("laporan.doc", SAMPLE);
    let detection = detect_file(&source).unwrap();
    assert_eq!(detection.format, Format::Doc);
    assert_eq!(detection.extension, "doc");
}

#[test]
fn converts_doc_with_libreoffice() {
    let root = TempRoot::new("convert");
    let output = root.output();
    let source = root.file("laporan.doc", SAMPLE);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-doc",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("# Laporan"), "{content}");
    assert!(content.contains("Halo dunia."), "{content}");
    assert!(content.contains("Butir satu"), "{content}");
    assert!(content.contains("Nama"), "{content}");
    assert!(content.contains("Nilai"), "{content}");
    assert!(content.contains("Penutup."), "{content}");

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.source.format, "doc");
    assert_eq!(manifest.status, Status::Partial);
    assert!(
        manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "LEGACY_DOC_LIMITS"),
        "{:?}",
        manifest.warnings
    );
    assert_eq!(fs::read(&source).unwrap(), SAMPLE);
}

#[test]
fn broken_doc_is_rejected() {
    let root = TempRoot::new("broken");
    let output = root.output();
    let source = root.file("rusak.doc", &SAMPLE[..600]);

    let error = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-doc-broken",
    ))
    .unwrap_err();
    assert_eq!(error.code(), "invalid_doc");
    assert!(!output.join("rusak__task-doc-broken").exists());
}

#[test]
fn doc_extension_with_pdf_bytes_is_rejected() {
    let root = TempRoot::new("mismatch");
    let output = root.output();
    let source = root.file("palsu.doc", b"%PDF-1.7\nnot a document\n");

    let error = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-doc-pdf",
    ))
    .unwrap_err();
    assert!(matches!(error, ConvertError::BinaryInput { .. }));
    assert_eq!(error.code(), "binary_input");
}
