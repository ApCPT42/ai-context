use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use file_conversion_4llm::{
    ConvertError, ConvertRequest, Format, Manifest, Mode, Status, convert, detect_file,
    sha256_hex,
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
            "fc4llm-test-{}-{tag}-{nanos}-{unique}",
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

fn fixture(name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name);
    fs::read(&path).unwrap_or_else(|error| panic!("could not read {}: {error}", path.display()))
}

#[test]
fn converts_txt_into_readme_manifest_and_content() {
    let root = TempRoot::new("txt");
    let output = root.output();
    let bytes = "Halo\r\nDunia\r\n".as_bytes();
    let source = root.file("catatan 测试.txt", bytes);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-1",
    ))
    .unwrap();

    assert_eq!(outcome.package_dir.parent(), Some(output.as_path()));
    let folder = outcome
        .package_dir
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_string();
    assert!(folder.starts_with("catatan 测试__task-1"), "{folder}");

    assert_eq!(
        fs::read_to_string(outcome.package_dir.join("content.md")).unwrap(),
        "Halo\nDunia\n"
    );
    assert!(outcome.package_dir.join("README.md").is_file());

    let manifest_text = fs::read_to_string(outcome.package_dir.join("manifest.json")).unwrap();
    let manifest: Manifest = serde_json::from_str(&manifest_text).unwrap();
    assert_eq!(manifest.schema_version, 1);
    assert_eq!(manifest.task_id, "task-1");
    assert_eq!(manifest.source.name, "catatan 测试.txt");
    assert_eq!(manifest.source.format, "txt");
    assert_eq!(manifest.source.sha256, sha256_hex(bytes));
    assert_eq!(manifest.status, Status::Success);
    assert_eq!(manifest.mode, Mode::Smart);
    assert!(manifest.warnings.is_empty());
    assert_eq!(manifest.artifacts.len(), 1);
    assert_eq!(manifest.artifacts[0].kind, "content");
    assert_eq!(manifest.artifacts[0].path, "content.md");
    assert_eq!(manifest.engines[0].name, "file-conversion-4llm");

    let readme = fs::read_to_string(outcome.package_dir.join("README.md")).unwrap();
    assert!(readme.contains("# catatan 测试.txt"));
    assert!(readme.contains("`success`"));
    assert!(readme.contains("[manifest.json](manifest.json)"));
    assert!(!readme.contains(root.path.to_str().unwrap()));
    assert!(!manifest_text.contains(root.path.to_str().unwrap()));

    assert_eq!(fs::read(&source).unwrap(), bytes);
}

#[test]
fn manifest_json_uses_schema_keys_and_relative_paths() {
    let root = TempRoot::new("schema");
    let output = root.output();
    let source = root.file("sample.md", b"# Judul\n\nIsi\n");

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-2",
    ))
    .unwrap();
    let text = fs::read_to_string(outcome.package_dir.join("manifest.json")).unwrap();
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();

    assert_eq!(value["schema_version"], 1);
    assert_eq!(value["status"], "success");
    assert_eq!(value["mode"], "smart");
    assert_eq!(value["source"]["format"], "md");
    assert!(value["source"].get("path").is_none());
    assert_eq!(value["artifacts"][0]["path"], "content.md");
    assert!(!value["artifacts"][0]["path"]
        .as_str()
        .unwrap()
        .contains(':'));
    assert_eq!(value["warnings"], serde_json::json!([]));
}

#[test]
fn normalizes_markdown_bom_and_crlf() {
    let root = TempRoot::new("md");
    let output = root.output();
    let source = root.file(
        "readme.MARKDOWN",
        b"\xEF\xBB\xBF# Judul\r\n\r\nIsi\r\n",
    );

    let detection = detect_file(&source).unwrap();
    assert_eq!(detection.format, Format::Md);
    assert_eq!(detection.extension, "markdown");

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-md",
    ))
    .unwrap();

    assert_eq!(
        fs::read_to_string(outcome.package_dir.join("content.md")).unwrap(),
        "# Judul\n\nIsi\n"
    );
    assert_eq!(read_manifest(&outcome.package_dir).source.format, "md");
}

#[test]
fn passes_sql_text_through_content() {
    let root = TempRoot::new("sql");
    let output = root.output();
    let bytes: &[u8] =
        b"\xEF\xBB\xBFSELECT kode, nama\r\nFROM pelanggan\r\nWHERE aktif = 1; -- komentar\r\n";
    let source = root.file("laporan.SQL", bytes);

    let detection = detect_file(&source).unwrap();
    assert_eq!(detection.format, Format::Sql);
    assert_eq!(detection.extension, "sql");

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-sql",
    ))
    .unwrap();

    assert_eq!(
        fs::read_to_string(outcome.package_dir.join("content.md")).unwrap(),
        "SELECT kode, nama\nFROM pelanggan\nWHERE aktif = 1; -- komentar\n"
    );
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.source.format, "sql");
    assert_eq!(manifest.status, Status::Success);
    assert_eq!(manifest.artifacts[0].kind, "content");
    assert_eq!(manifest.artifacts[0].path, "content.md");
    assert_eq!(manifest.source.sha256, sha256_hex(bytes));
    assert_eq!(fs::read(&source).unwrap(), bytes);
}

#[test]
fn decodes_utf16le_with_bom() {
    let root = TempRoot::new("utf16");
    let output = root.output();
    let text = "Halo dunia\n";
    let mut bytes = vec![0xFF, 0xFE];
    for unit in text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    let source = root.file("utf16.TXT", &bytes);

    assert_eq!(detect_file(&source).unwrap().format, Format::Txt);
    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-16",
    ))
    .unwrap();

    assert_eq!(
        fs::read_to_string(outcome.package_dir.join("content.md")).unwrap(),
        text
    );
}

#[test]
fn rejects_binary_content_even_with_text_extension() {
    let root = TempRoot::new("binary");
    let output = root.output();
    let source = root.file("fake.txt", b"%PDF-1.7\n%\xE2\xE3\n");

    let error = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-bin",
    ))
    .unwrap_err();
    match error {
        ConvertError::BinaryInput { kind, .. } => assert!(kind.contains("PDF"), "{kind}"),
        other => panic!("unexpected error: {other:?}"),
    }
    assert_eq!(fs::read_dir(&output).unwrap().count(), 0);
}

#[test]
fn rejects_password_protected_office_files() {
    for (name, format) in [
        ("docx_password.docx", "DOCX"),
        ("xlsx_password.xlsx", "XLSX"),
        ("pptx_password.pptx", "PPTX"),
        ("doc_password.doc", "DOC"),
        ("xls_password.xls", "XLS"),
    ] {
        let root = TempRoot::new("password");
        let output = root.output();
        let source = root.file(name, &fixture(name));

        detect_file(&source).unwrap_or_else(|error| panic!("{name}: {error}"));
        let error = convert(&ConvertRequest::new(
            source.as_path(),
            output.as_path(),
            "task-password",
        ))
        .unwrap_err();
        assert_eq!(error.code(), "password_protected", "{name}: {error}");
        let message = error.to_string();
        assert!(message.contains("password"), "{name}: {message}");
        assert!(message.contains(format), "{name}: {message}");
        assert_eq!(fs::read_dir(&output).unwrap().count(), 0, "{name}");
    }
}

#[test]
fn rejects_unsupported_format_and_missing_source() {
    let root = TempRoot::new("errors");
    let output = root.output();
    let source = root.file("data.pages", b"unsupported document");
    let error = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-doc",
    ))
    .unwrap_err();
    assert!(matches!(&error, ConvertError::UnsupportedFormat { .. }));
    let message = error.to_string();
    assert!(message.contains(".csv"), "{message}");
    assert!(message.contains(".json"), "{message}");
    assert!(message.contains(".xml"), "{message}");
    assert!(message.contains(".xlsx"), "{message}");
    assert!(!message.contains("stage 1"), "{message}");

    assert!(matches!(
        convert(&ConvertRequest::new(
            root.path.join("missing.txt").as_path(),
            output.as_path(),
            "task-missing"
        )),
        Err(ConvertError::SourceNotFound { .. })
    ));
}

#[test]
fn second_conversion_does_not_overwrite_the_first_package() {
    let root = TempRoot::new("collision");
    let output = root.output();
    let source = root.file("same.txt", b"baris\n");
    let request = ConvertRequest::new(source.as_path(), output.as_path(), "task-same");

    let first = convert(&request).unwrap();
    fs::write(first.package_dir.join("content.md"), "sentinel\n").unwrap();

    let second = convert(&request).unwrap();
    assert_ne!(first.package_dir, second.package_dir);
    assert_eq!(
        fs::read_to_string(first.package_dir.join("content.md")).unwrap(),
        "sentinel\n"
    );
    assert_eq!(
        fs::read_to_string(second.package_dir.join("content.md")).unwrap(),
        "baris\n"
    );
}

#[test]
fn empty_input_is_partial_and_has_no_text() {
    let root = TempRoot::new("empty");
    let output = root.output();
    let source = root.file("empty.txt", b"");

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-empty",
    ))
    .unwrap();
    assert_eq!(
        fs::read(outcome.package_dir.join("content.md")).unwrap(),
        Vec::<u8>::new()
    );
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial);
    assert_eq!(manifest.warnings[0].code, "EMPTY_INPUT");
}

#[test]
fn invalid_utf8_leaves_no_package() {
    let root = TempRoot::new("utf8");
    let output = root.output();
    let source = root.file("bad.txt", b"bad \xFF\n");

    assert!(matches!(
        convert(&ConvertRequest::new(
            source.as_path(),
            output.as_path(),
            "task-bad"
        )),
        Err(ConvertError::TextEncoding { .. })
    ));
    assert_eq!(fs::read_dir(&output).unwrap().count(), 0);
}

#[test]
fn rejects_unsafe_task_id_before_writing() {
    let root = TempRoot::new("taskid");
    let output = root.output();
    let source = root.file("note.txt", b"isi\n");

    assert!(matches!(
        convert(&ConvertRequest::new(
            source.as_path(),
            output.as_path(),
            "../evil"
        )),
        Err(ConvertError::InvalidTaskId)
    ));
    assert_eq!(fs::read_dir(&output).unwrap().count(), 0);
}

#[test]
fn mode_is_written_to_manifest() {
    let root = TempRoot::new("mode");
    let output = root.output();
    let source = root.file("note.md", b"# Mode\n");

    let outcome = convert(
        &ConvertRequest::new(source.as_path(), output.as_path(), "task-mode")
            .with_mode(Mode::Complete),
    )
    .unwrap();
    assert_eq!(read_manifest(&outcome.package_dir).mode, Mode::Complete);
}
