use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use file_conversion_4llm::{
    ConvertError, ConvertRequest, Format, Manifest, Status, convert, detect_file,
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
            "fc4llm-formats-{}-{tag}-{nanos}-{unique}",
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
fn detects_csv_json_and_xml_extensions() {
    let root = TempRoot::new("detect");
    for (name, format) in [
        ("a.csv", Format::Csv),
        ("b.JSON", Format::Json),
        ("c.xml", Format::Xml),
    ] {
        let source = root.file(name, b"");
        assert_eq!(detect_file(&source).unwrap().format, format, "{name}");
    }
}

#[test]
fn csv_is_normalized_and_keeps_text_values() {
    let root = TempRoot::new("csv");
    let output = root.output();
    let bytes = "\u{feff}KODE,NAMA\r\n\"001\",\"Budi, S.\"\r\n002,\"Ani\nLine\"\r\n";
    let source = root.file("data.CSV", bytes.as_bytes());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-csv",
    ))
    .unwrap();

    let table = fs::read_to_string(outcome.package_dir.join("tables/data.csv")).unwrap();
    assert_eq!(
        table,
        "KODE,NAMA\n001,\"Budi, S.\"\n002,\"Ani\nLine\"\n"
    );

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.source.format, "csv");
    assert_eq!(manifest.status, Status::Success);
    assert_eq!(manifest.artifacts[0].kind, "table");
    assert_eq!(manifest.artifacts[0].path, "tables/data.csv");
    assert!(!outcome.package_dir.join("content.md").exists());
    assert_eq!(fs::read(&source).unwrap(), bytes.as_bytes());
}

#[test]
fn csv_ragged_rows_are_kept_with_a_warning() {
    let root = TempRoot::new("ragged");
    let output = root.output();
    let source = root.file("ragged.csv", b"a,b\n1\n");

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-ragged",
    ))
    .unwrap();

    let table = fs::read_to_string(outcome.package_dir.join("tables/ragged.csv")).unwrap();
    assert_eq!(table, "a,b\n1\n");
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial);
    assert_eq!(manifest.warnings[0].code, "RAGGED_ROWS");
}

#[test]
fn empty_csv_is_partial() {
    let root = TempRoot::new("empty-csv");
    let output = root.output();
    let source = root.file("empty.csv", b"");

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-empty-csv",
    ))
    .unwrap();
    assert_eq!(
        fs::read(outcome.package_dir.join("tables/empty.csv")).unwrap(),
        Vec::<u8>::new()
    );
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial);
    assert_eq!(manifest.warnings[0].code, "EMPTY_INPUT");
}

#[test]
fn json_flat_array_becomes_json_and_table() {
    let root = TempRoot::new("json");
    let output = root.output();
    let text = r#"[
        {"id": "001", "nama": "Budi", "umur": 30},
        {"id": "002", "nama": "Ani", "kota": "Bandung"}
    ]"#;
    let source = root.file("data.json", text.as_bytes());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-json",
    ))
    .unwrap();

    let data = fs::read_to_string(outcome.package_dir.join("metadata/data.json")).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&data).unwrap();
    assert_eq!(parsed.as_array().unwrap().len(), 2);

    let table = fs::read_to_string(outcome.package_dir.join("tables/data.csv")).unwrap();
    assert_eq!(
        table,
        "id,nama,umur,kota\n001,Budi,30,\n002,Ani,,Bandung\n"
    );

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.source.format, "json");
    assert_eq!(manifest.status, Status::Success);
    assert_eq!(manifest.artifacts[0].kind, "json");
    assert_eq!(manifest.artifacts[0].path, "metadata/data.json");
    assert_eq!(manifest.artifacts[1].kind, "table");
}

#[test]
fn json_nested_values_stay_json_only() {
    let root = TempRoot::new("json-nested");
    let output = root.output();
    let source = root.file(
        "nested.json",
        br#"{"user": {"id": 1}, "items": [1, 2, 3]}"#,
    );

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-json-nested",
    ))
    .unwrap();

    assert!(outcome.package_dir.join("metadata/data.json").is_file());
    assert!(!outcome.package_dir.join("tables").exists());
    assert_eq!(read_manifest(&outcome.package_dir).status, Status::Success);
}

#[test]
fn invalid_json_leaves_no_package() {
    let root = TempRoot::new("json-bad");
    let output = root.output();
    let source = root.file("bad.json", b"{ broken");

    assert!(matches!(
        convert(&ConvertRequest::new(
            source.as_path(),
            output.as_path(),
            "task-json-bad"
        )),
        Err(ConvertError::InvalidJson { .. })
    ));
    assert_eq!(fs::read_dir(&output).unwrap().count(), 0);
}

#[test]
fn xml_keeps_source_tree_and_builds_a_table() {
    let root = TempRoot::new("xml");
    let output = root.output();
    let text = r#"<?xml version="1.0" encoding="UTF-16"?>
<ROWSET xmlns:x="urn:test">
  <ROW id="1"><x:NAMA>Budi &amp; Ani</x:NAMA><KODE>001</KODE></ROW>
  <ROW id="2"><x:NAMA>Citra</x:NAMA><KODE>002</KODE></ROW>
</ROWSET>
"#;
    let source = root.file("report.xml", text.as_bytes());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-xml",
    ))
    .unwrap();

    let source_copy =
        fs::read_to_string(outcome.package_dir.join("metadata/source.xml")).unwrap();
    assert!(source_copy.starts_with(r#"<?xml version="1.0" encoding="UTF-8"?>"#));
    assert!(source_copy.contains(r#"<ROWSET xmlns:x="urn:test">"#));

    let tree_text =
        fs::read_to_string(outcome.package_dir.join("metadata/xml_tree.json")).unwrap();
    let tree: serde_json::Value = serde_json::from_str(&tree_text).unwrap();
    assert_eq!(tree["root"]["name"], "ROWSET");
    assert!(tree["root"]["attributes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|attribute| attribute["name"] == "xmlns:x" && attribute["value"] == "urn:test"));

    let table = fs::read_to_string(outcome.package_dir.join("tables/report.csv")).unwrap();
    assert_eq!(
        table,
        "@id,x:NAMA,KODE\n1,Budi & Ani,001\n2,Citra,002\n"
    );

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.source.format, "xml");
    assert_eq!(manifest.status, Status::Success);
    assert_eq!(manifest.artifacts[0].kind, "xml");
    assert_eq!(manifest.artifacts[1].kind, "xml_tree");
    assert_eq!(manifest.artifacts[2].kind, "table");
}

#[test]
fn xml_rejects_doctype_and_malformed_text() {
    let root = TempRoot::new("xml-bad");
    let output = root.output();
    let doctype = root.file(
        "xxe.xml",
        br#"<!DOCTYPE foo [<!ENTITY xxe SYSTEM "file:///c:/windows/win.ini">]><foo>&xxe;</foo>"#,
    );
    assert!(matches!(
        convert(&ConvertRequest::new(
            doctype.as_path(),
            output.as_path(),
            "task-xxe"
        )),
        Err(ConvertError::UnsafeXml { .. })
    ));
    assert_eq!(fs::read_dir(&output).unwrap().count(), 0);

    let malformed = root.file("bad.xml", b"<a><b></a>");
    assert!(matches!(
        convert(&ConvertRequest::new(
            malformed.as_path(),
            output.as_path(),
            "task-xml-bad"
        )),
        Err(ConvertError::InvalidXml { .. })
    ));
    assert_eq!(fs::read_dir(&output).unwrap().count(), 0);
}

#[test]
fn xml_nested_rows_do_not_force_a_table() {
    let root = TempRoot::new("xml-nested");
    let output = root.output();
    let source = root.file(
        "nested.xml",
        b"<root><item><sub><deep>1</deep></sub></item></root>",
    );

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-xml-nested",
    ))
    .unwrap();

    assert!(outcome.package_dir.join("metadata/source.xml").is_file());
    assert!(outcome.package_dir.join("metadata/xml_tree.json").is_file());
    assert!(!outcome.package_dir.join("tables").exists());
}

#[test]
fn empty_json_and_xml_are_errors() {
    let root = TempRoot::new("empty-structured");
    let output = root.output();

    let json = root.file("empty.json", b"");
    assert!(matches!(
        convert(&ConvertRequest::new(
            json.as_path(),
            output.as_path(),
            "task-empty-json"
        )),
        Err(ConvertError::InvalidJson { .. })
    ));

    let xml = root.file("empty.xml", b"");
    assert!(matches!(
        convert(&ConvertRequest::new(
            xml.as_path(),
            output.as_path(),
            "task-empty-xml"
        )),
        Err(ConvertError::InvalidXml { .. })
    ));
    assert_eq!(fs::read_dir(&output).unwrap().count(), 0);
}
