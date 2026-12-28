use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use file_conversion_4llm::{
    ConvertError, ConvertRequest, Format, Manifest, Status, convert, detect_file,
};

const SAMPLE: &[u8] = include_bytes!("fixtures/sample.xls");
const FEATURES: &[u8] = include_bytes!("fixtures/xls_features.xls");
const FORMATS: &[u8] = include_bytes!("fixtures/xls_formats.xls");
const IMAGES: &[u8] = include_bytes!("fixtures/xls_images.xls");
const CHARTS: &[u8] = include_bytes!("fixtures/xls_charts.xls");
const SCATTER: &[u8] = include_bytes!("fixtures/xls_scatter.xls");
const LINKS: &[u8] = include_bytes!("fixtures/xls_links.xls");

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
fn real_xls_merged_cells_and_comments_are_extracted() {
    let root = TempRoot::new("features");
    let output = root.output();
    let source = root.file("fitur.xls", FEATURES);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-xls-features",
    ))
    .unwrap();

    let workbook: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(outcome.package_dir.join("metadata/workbook.json")).unwrap(),
    )
    .unwrap();
    let sheets = workbook["sheets"].as_array().unwrap();
    let data = sheets
        .iter()
        .find(|sheet| sheet["name"] == "Data")
        .unwrap();
    assert_eq!(data["merged"][0], "A1:B1");
    assert_eq!(data["merged"][1], "A6:B6");
    assert_eq!(data["comments"][0]["cell"], "A3");
    assert_eq!(data["comments"][0]["author"], "VICTORIO");
    assert_eq!(data["comments"][0]["text"], "Nilai dicek ulang");
    assert_eq!(data["comments"][1]["cell"], "B4");
    assert_eq!(data["comments"][1]["text"], "Komentar kedua");
    assert_eq!(workbook["comment_count"], 2);

    let comments: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(outcome.package_dir.join("metadata/comments.json")).unwrap(),
    )
    .unwrap();
    let entries = comments["comments"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["kind"], "legacy");
    assert_eq!(entries[0]["sheet"], "Data");
    assert_eq!(entries[0]["cell"], "A3");
    assert_eq!(entries[0]["author"], "VICTORIO");
    assert_eq!(entries[0]["text"], "Nilai dicek ulang");

    let data_table = fs::read_to_string(outcome.package_dir.join("tables/Data.csv")).unwrap();
    assert!(data_table.contains("Laporan penjualan"), "{data_table}");

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial);
    assert!(
        manifest
            .artifacts
            .iter()
            .any(|item| item.kind == "comments" && item.path == "metadata/comments.json")
    );
    let limits = manifest
        .warnings
        .iter()
        .find(|warning| warning.code == "LEGACY_XLS_LIMITS")
        .unwrap();
    assert!(
        limits
            .message
            .contains("comments, cell display formats, images, chart data, and hyperlinks"),
        "{}",
        limits.message
    );
    assert!(
        limits.message.contains("chart data"),
        "{}",
        limits.message
    );
    let readme = fs::read_to_string(outcome.package_dir.join("README.md")).unwrap();
    assert!(readme.contains("Comments: 2."), "{readme}");
    assert!(readme.contains("Merged ranges: 2."), "{readme}");
}

#[test]
fn real_xls_cell_display_formats_are_extracted() {
    let root = TempRoot::new("formats");
    let output = root.output();
    let source = root.file("format.xls", FORMATS);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-xls-formats",
    ))
    .unwrap();

    let table = fs::read_to_string(outcome.package_dir.join("tables/Format.csv")).unwrap();
    assert!(
        table.starts_with("KODE,HARGA,PERSEN,TANGGAL,NILAI,TOTAL"),
        "{table}"
    );
    assert!(
        table.contains("00001,\"1,200.50\",12.5%,2027-01-15,1250.5,\"2,401.00\""),
        "{table}"
    );
    assert!(
        table.contains("00042,\"$1,234.50\",50%"),
        "{table}"
    );

    let formulas: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(outcome.package_dir.join("metadata/formulas.json")).unwrap(),
    )
    .unwrap();
    let entries = formulas["formulas"].as_array().unwrap();
    assert_eq!(entries.len(), 1, "{formulas}");
    assert_eq!(entries[0]["cell"], "F2");
    assert_eq!(entries[0]["formula"], "B2*2");
    assert_eq!(entries[0]["cached"], "2401");
    assert_eq!(entries[0]["cached_type"], "float");

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial);
    assert!(
        !manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "NUMBER_FORMAT_NOT_APPLIED"),
        "{:?}",
        manifest.warnings
    );
    let limits = manifest
        .warnings
        .iter()
        .find(|warning| warning.code == "LEGACY_XLS_LIMITS")
        .unwrap();
    assert!(limits.message.contains("chart data"));
}

#[test]
fn real_xls_chart_data_is_extracted() {
    let root = TempRoot::new("charts");
    let output = root.output();
    let source = root.file("grafik.xls", CHARTS);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-xls-charts",
    ))
    .unwrap();

    let chart_text = fs::read_to_string(outcome.package_dir.join("charts/chart_1.json")).unwrap();
    let chart: serde_json::Value = serde_json::from_str(&chart_text).unwrap();
    assert_eq!(chart["schema_version"], 1);
    assert_eq!(chart["sheet"], "Penjualan");
    assert!(chart["anchor"].is_null());
    assert_eq!(chart["type"], "bar");
    assert_eq!(chart["title"], "Penjualan Bulanan");
    assert_eq!(chart["render"], "unavailable");
    let series = chart["series"].as_array().unwrap();
    assert_eq!(series.len(), 2, "{chart}");
    assert_eq!(series[0]["name_ref"], "Penjualan!$B$1");
    assert_eq!(series[0]["category_ref"], "Penjualan!$A$2:$A$4");
    assert_eq!(series[0]["value_ref"], "Penjualan!$B$2:$B$4");
    assert_eq!(series[0]["cached_categories"], serde_json::json!(["Jan", "Feb", "Mar"]));
    assert_eq!(series[0]["cached"], serde_json::json!(["10", "20", "15"]));
    assert_eq!(series[1]["name_ref"], "Penjualan!$C$1");
    assert_eq!(series[1]["value_ref"], "Penjualan!$C$2:$C$4");
    assert_eq!(series[1]["cached"], serde_json::json!(["12", "18", "22"]));

    let workbook: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(outcome.package_dir.join("metadata/workbook.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(workbook["chart_count"], 1);
    assert_eq!(workbook["charts"][0]["path"], "charts/chart_1.json");

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial);
    assert!(
        manifest
            .artifacts
            .iter()
            .any(|item| item.kind == "chart" && item.path == "charts/chart_1.json")
    );
    let codes: Vec<&str> = manifest
        .warnings
        .iter()
        .map(|warning| warning.code.as_str())
        .collect();
    assert!(codes.contains(&"CHART_RENDER_UNAVAILABLE"), "{codes:?}");
    assert!(codes.contains(&"LEGACY_XLS_LIMITS"), "{codes:?}");
    assert!(!codes.contains(&"CHARTS_NOT_EXTRACTED"), "{codes:?}");
    let readme = fs::read_to_string(outcome.package_dir.join("README.md")).unwrap();
    assert!(readme.contains("Charts: 1."), "{readme}");
}

#[test]
fn real_xls_scatter_chart_keeps_value_series() {
    let root = TempRoot::new("scatter");
    let output = root.output();
    let source = root.file("sebar.xls", SCATTER);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-xls-scatter",
    ))
    .unwrap();

    let chart: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(outcome.package_dir.join("charts/chart_1.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(chart["type"], "scatter");
    let series = chart["series"].as_array().unwrap();
    assert_eq!(series.len(), 2, "{chart}");
    assert_eq!(series[0]["name_ref"], "Data!$A$1");
    assert_eq!(series[0]["value_ref"], "Data!$A$2:$A$4");
    assert!(series[0]["category_ref"].is_null());
    assert_eq!(series[0]["cached"], serde_json::json!(["1", "2", "3"]));
    assert_eq!(series[0]["cached_categories"], serde_json::json!([]));
    assert_eq!(series[1]["name_ref"], "Data!$B$1");
    assert_eq!(series[1]["cached"], serde_json::json!(["5", "8", "6"]));
}


#[test]
fn real_xls_images_are_extracted() {
    let root = TempRoot::new("images");
    let output = root.output();
    let source = root.file("gambar.xls", IMAGES);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-xls-images",
    ))
    .unwrap();

    let workbook: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(outcome.package_dir.join("metadata/workbook.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(workbook["image_count"], 2, "{workbook}");
    let images = workbook["images"].as_array().unwrap();
    assert_eq!(images.len(), 2);
    let paths: Vec<&str> = images
        .iter()
        .map(|entry| entry["path"].as_str().unwrap())
        .collect();
    assert!(paths.contains(&"images/image_1.png"), "{paths:?}");
    assert!(paths.contains(&"images/image_2.jpg"), "{paths:?}");
    let png = fs::read(outcome.package_dir.join("images/image_1.png")).unwrap();
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"), "png magic");
    assert!(png.ends_with(&[0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82]));
    let jpg = fs::read(outcome.package_dir.join("images/image_2.jpg")).unwrap();
    assert!(jpg.starts_with(&[0xFF, 0xD8, 0xFF]), "jpeg magic");
    assert!(jpg.ends_with(&[0xFF, 0xD9]), "jpeg end");
    let sheet = fs::read_to_string(outcome.package_dir.join("tables/Gambar.csv")).unwrap();
    assert!(sheet.contains("Laporan gambar"), "{sheet}");
    let foto = fs::read_to_string(outcome.package_dir.join("tables/Foto.csv")).unwrap();
    assert!(foto.contains("Foto contoh"), "{foto}");

    let manifest = read_manifest(&outcome.package_dir);
    assert!(
        manifest
            .warnings
            .iter()
            .all(|warning| warning.code != "IMAGES_NOT_EXTRACTED"),
        "{:?}",
        manifest.warnings
    );
    assert!(
        manifest
            .artifacts
            .iter()
            .any(|item| item.kind == "image" && item.path == "images/image_1.png")
    );
    assert!(
        manifest
            .artifacts
            .iter()
            .any(|item| item.kind == "image" && item.path == "images/image_2.jpg")
    );
    let readme = fs::read_to_string(outcome.package_dir.join("README.md")).unwrap();
    assert!(readme.contains("Images: 2."), "{readme}");
}

#[test]
fn real_xls_hyperlinks_are_extracted() {
    let root = TempRoot::new("links");
    let output = root.output();
    let source = root.file("tautan.xls", LINKS);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-xls-links",
    ))
    .unwrap();

    let workbook: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(outcome.package_dir.join("metadata/workbook.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(workbook["hyperlink_count"], 5, "{workbook}");
    let sheets = workbook["sheets"].as_array().unwrap();
    let sheet = sheets
        .iter()
        .find(|sheet| sheet["name"] == "Tautan")
        .unwrap();
    let links = sheet["hyperlinks"].as_array().unwrap();
    assert_eq!(links.len(), 5, "{sheet}");
    assert_eq!(links[0]["cell"], "A1");
    assert_eq!(links[0]["target"], "https://example.com/laporan");
    assert_eq!(links[1]["cell"], "A2");
    assert_eq!(links[1]["target"], "mailto:info@example.com");
    assert_eq!(links[2]["cell"], "A3");
    assert_eq!(links[2]["target"], "Data!A1");
    assert_eq!(links[3]["cell"], "B1");
    assert_eq!(links[3]["target"], "https://example.com/a b");
    assert_eq!(links[4]["cell"], "C1");
    assert_eq!(links[4]["target"], "https://example.com/a b");

    let metadata: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(outcome.package_dir.join("metadata/hyperlinks.json")).unwrap(),
    )
    .unwrap();
    let entries = metadata["hyperlinks"].as_array().unwrap();
    assert_eq!(entries.len(), 5);
    assert_eq!(entries[0]["sheet"], "Tautan");
    assert_eq!(entries[0]["cell"], "A1");
    assert_eq!(entries[0]["target"], "https://example.com/laporan");

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(
        content.contains("- Tautan!A1: [Situs Laporan](https://example.com/laporan)"),
        "{content}"
    );
    assert!(
        content.contains("- Tautan!A2: [Kirim Email](mailto:info@example.com)"),
        "{content}"
    );
    assert!(
        content.contains("- Tautan!A3: [Ke Data A1](#Data!A1)"),
        "{content}"
    );
    assert!(
        content.contains("- Tautan!B1: [Campuran](https://example.com/a%20b)"),
        "{content}"
    );
    assert!(
        content.contains("- Tautan!C1: [Sel gabungan](https://example.com/a%20b)"),
        "{content}"
    );

    let manifest = read_manifest(&outcome.package_dir);
    assert!(
        manifest
            .artifacts
            .iter()
            .any(|item| item.kind == "hyperlinks" && item.path == "metadata/hyperlinks.json")
    );
    assert!(
        manifest
            .artifacts
            .iter()
            .any(|item| item.kind == "content" && item.path == "content.md")
    );
    assert!(
        manifest
            .warnings
            .iter()
            .all(|warning| warning.code != "HYPERLINKS_NOT_EXTRACTED"),
        "{:?}",
        manifest.warnings
    );
    let readme = fs::read_to_string(outcome.package_dir.join("README.md")).unwrap();
    assert!(readme.contains("Hyperlinks: 5."), "{readme}");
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
