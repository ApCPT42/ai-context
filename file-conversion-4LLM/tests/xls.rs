use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use file_conversion_4llm::{
    ConvertError, ConvertRequest, Format, Manifest, Status, convert, detect_file,
};

const SAMPLE: &[u8] = include_bytes!("fixtures/sample.xls");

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
            "fc4llm-xls-{}-{tag}-{nanos}-{unique}",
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
fn detects_legacy_xls_files() {
    let root = TempRoot::new("detect");
    let source = root.file("laporan.xls", SAMPLE);
    let detection = detect_file(&source).unwrap();
    assert_eq!(detection.format, Format::Xls);
    assert_eq!(detection.extension, "xls");
}

#[test]
fn converts_xls_sheets_values_and_formulas() {
    let root = TempRoot::new("convert");
    let output = root.output();
    let source = root.file("laporan.xls", SAMPLE);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-xls",
    ))
    .unwrap();

    let data = fs::read_to_string(outcome.package_dir.join("tables/Data.csv")).unwrap();
    assert!(data.starts_with("KODE,NILAI,TANGGAL,AKTIF"), "{data}");
    assert!(
        data.contains("00042,1250.5,2024-01-15,TRUE"),
        "{data}"
    );
    assert!(data.contains("00043,"), "{data}");

    let note = fs::read_to_string(outcome.package_dir.join("tables/Catatan.csv")).unwrap();
    assert_eq!(note, "Halo\n");

    let workbook: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(outcome.package_dir.join("metadata/workbook.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(workbook["date_system"], "1900");
    assert_eq!(workbook["sheet_count"], 2);

    let formulas = fs::read_to_string(outcome.package_dir.join("metadata/formulas.json")).unwrap();
    assert!(formulas.contains("\"cell\": \"B3\""), "{formulas}");
    assert!(formulas.contains("B2*2"), "{formulas}");

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.source.format, "xls");
    assert_eq!(manifest.status, Status::Partial);
    assert!(
        manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "LEGACY_XLS_LIMITS"),
        "{:?}",
        manifest.warnings
    );
    assert_eq!(fs::read(&source).unwrap(), SAMPLE);
}

#[test]
fn xls_without_a_workbook_is_rejected() {
    let root = TempRoot::new("broken");
    let output = root.output();
    let source = root.file("rusak.xls", &SAMPLE[..600]);

    let error = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-xls-broken",
    ))
    .unwrap_err();
    assert_eq!(error.code(), "invalid_xls");
    assert!(!output.join("rusak__task-xls-broken").exists());
}

#[test]
fn xls_extension_with_pdf_bytes_is_rejected() {
    let root = TempRoot::new("mismatch");
    let output = root.output();
    let source = root.file("palsu.xls", b"%PDF-1.7\nnot a workbook\n");

    let error = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-xls-pdf",
    ))
    .unwrap_err();
    assert!(matches!(error, ConvertError::BinaryInput { .. }));
    assert_eq!(error.code(), "binary_input");
}
