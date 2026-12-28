use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use file_conversion_4llm::{
    ConvertError, ConvertRequest, Format, Status, convert, detect_file,
};
use zip::write::SimpleFileOptions;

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
            "fc4llm-xlsx-{}-{tag}-{nanos}-{unique}",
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

fn read_manifest(package: &Path) -> file_conversion_4llm::Manifest {
    let text = fs::read_to_string(package.join("manifest.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

fn real_fixture(name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name);
    fs::read(&path).unwrap_or_else(|error| panic!("could not read {}: {error}", path.display()))
}

fn xlsx(parts: &[(&str, &[u8])]) -> Vec<u8> {
    let mut buffer = Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut buffer);
        let options =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (name, bytes) in parts {
            writer.start_file(*name, options).unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap();
    }
    buffer.into_inner()
}

const CONTENT_TYPES: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
<Default Extension="xml" ContentType="application/xml"/>
<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
<Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
</Types>"#;

fn workbook_xml(sheets: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<workbookPr date1904="0"/>
<sheets>{sheets}</sheets>
</workbook>"#
    )
}

fn workbook_rels(sheet_count: usize) -> String {
    let mut rels = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
    );
    for index in 1..=sheet_count {
        rels.push_str(&format!(
            r#"<Relationship Id="rId{index}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet{index}.xml"/>"#
        ));
    }
    rels.push_str(
        r#"<Relationship Id="rId90" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings" Target="sharedStrings.xml"/>
<Relationship Id="rId91" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#,
    );
    rels
}

const SHARED_STRINGS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="3" uniqueCount="3">
<si><t>KODE</t></si><si><t>PREMI</t></si><si><t>TANGGAL</t></si>
</sst>"#;

const STYLES: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
<numFmts count="2">
<numFmt numFmtId="164" formatCode="00000"/>
<numFmt numFmtId="165" formatCode="yyyy-mm-dd"/>
</numFmts>
<fonts count="1"><font/></fonts>
<fills count="1"><fill/></fills>
<borders count="1"><border/></borders>
<cellStyleXfs count="1"><xf numFmtId="0"/></cellStyleXfs>
<cellXfs count="4">
<xf numFmtId="0"/><xf numFmtId="164"/><xf numFmtId="4"/><xf numFmtId="165"/>
</cellXfs>
<dxfs count="1"><dxf><font><b/><color rgb="FF9C0006"/></font><fill><patternFill><bgColor rgb="FFFFC7CE"/></patternFill></fill></dxf></dxfs>
</styleSheet>"#;

const BUILTIN_STYLES: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
<fonts count="1"><font/></fonts>
<fills count="1"><fill/></fills>
<borders count="1"><border/></borders>
<cellStyleXfs count="1"><xf numFmtId="0"/></cellStyleXfs>
<cellXfs count="3"><xf numFmtId="0"/><xf numFmtId="7"/><xf numFmtId="46"/></cellXfs>
</styleSheet>"#;

const BUILTIN_SHEET: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
<sheetData>
<row r="1"><c r="A1" t="inlineStr"><is><t>HARGA</t></is></c><c r="B1" t="inlineStr"><is><t>WAKTU</t></is></c></row>
<row r="2"><c r="A2" s="1"><v>125000.5</v></c><c r="B2" s="2"><v>0.5</v></c></row>
</sheetData>
</worksheet>"#;

fn builtin_format_workbook() -> Vec<u8> {
    let workbook = workbook_xml(r#"<sheet name="Builtin" sheetId="1" r:id="rId1"/>"#);
    let rels = workbook_rels(1);
    xlsx(&[
        ("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
        ("xl/workbook.xml", workbook.as_bytes()),
        ("xl/_rels/workbook.xml.rels", rels.as_bytes()),
        ("xl/styles.xml", BUILTIN_STYLES.as_bytes()),
        ("xl/worksheets/sheet1.xml", BUILTIN_SHEET.as_bytes()),
    ])
}

const SHEET_ONE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<dimension ref="A1:C5"/>
<sheetData>
<row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c><c r="C1" t="s"><v>2</v></c></row>
<row r="2"><c r="A2" s="1"><v>1</v></c><c r="B2" s="2"><v>125000.5</v></c><c r="C2" s="3"><v>45292</v></c></row>
<row r="3"><c r="A3" s="1"><f>A2+1</f><v>2</v></c></row>
<row r="4" hidden="1"><c r="B4" t="inlineStr"><is><t>catatan</t></is></c></row>
</sheetData>
<cols><col min="4" max="4" hidden="1"/></cols>
<mergeCells count="1"><mergeCell ref="A5:B5"/></mergeCells>
<conditionalFormatting sqref="B2"><cfRule type="cellIs" dxfId="0" priority="1" operator="greaterThan"><formula>1000</formula></cfRule></conditionalFormatting>
<dataValidations count="1"><dataValidation type="list" allowBlank="1" showErrorMessage="1" showDropDown="1" errorStyle="warning" errorTitle="Pilih" error="Nilai tidak valid" promptTitle="Pilihan" prompt="Pilih salah satu" sqref="C2:C4"><formula1>"Ya,Tidak"</formula1></dataValidation></dataValidations>
<hyperlinks><hyperlink ref="A2" r:id="rId1"/></hyperlinks>
</worksheet>"#;

const SHEET_ONE_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.com/report" TargetMode="External"/>
</Relationships>"#;

const SHEET_TWO: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
<sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>SELECT * FROM demo</t></is></c></row></sheetData>
</worksheet>"#;

fn basic_workbook() -> Vec<u8> {
    let workbook = workbook_xml(
        r#"<sheet name="Premium" sheetId="1" r:id="rId1"/><sheet name="Query" sheetId="2" state="hidden" r:id="rId2"/>"#,
    );
    let rels = workbook_rels(2);
    xlsx(&[
        ("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
        ("xl/workbook.xml", workbook.as_bytes()),
        ("xl/_rels/workbook.xml.rels", rels.as_bytes()),
        ("xl/sharedStrings.xml", SHARED_STRINGS.as_bytes()),
        ("xl/styles.xml", STYLES.as_bytes()),
        ("xl/worksheets/sheet1.xml", SHEET_ONE.as_bytes()),
        ("xl/worksheets/_rels/sheet1.xml.rels", SHEET_ONE_RELS.as_bytes()),
        ("xl/worksheets/sheet2.xml", SHEET_TWO.as_bytes()),
    ])
}

const DRAWING_SHEET: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<sheetData>
<row r="1"><c r="A1" t="inlineStr"><is><t>KODE</t></is></c><c r="B1" t="inlineStr"><is><t>PREMI</t></is></c></row>
<row r="2"><c r="A2"><v>1</v></c><c r="B2"><v>10</v></c></row>
<row r="3"><c r="A3"><v>2</v></c><c r="B3"><v>20</v></c></row>
</sheetData>
<drawing r:id="rId1"/>
</worksheet>"#;

const DRAWING_SHEET_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/drawing" Target="../drawings/drawing1.xml"/>
</Relationships>"#;

const DRAWING: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<xdr:wsDr xmlns:xdr="http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart">
<xdr:twoCellAnchor>
<xdr:from><xdr:col>3</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>1</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:from>
<xdr:to><xdr:col>6</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>10</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:to>
<xdr:pic><xdr:blipFill><a:blip r:embed="rId1"/></xdr:blipFill></xdr:pic>
<xdr:graphicFrame><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/chart"><c:chart r:id="rId2"/></a:graphicData></a:graphic></xdr:graphicFrame>
</xdr:twoCellAnchor>
</xdr:wsDr>"#;

const DRAWING_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../media/image1.png"/>
<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/chart" Target="../charts/chart1.xml"/>
</Relationships>"#;

const CHART: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
<c:chart>
<c:title><c:tx><c:rich><a:bodyPr/><a:p><a:r><a:t>Premi</a:t></a:r></a:p></c:rich></c:tx></c:title>
<c:plotArea><c:barChart><c:barDir val="col"/>
<c:ser>
<c:idx val="0"/>
<c:tx><c:strRef><c:f>Premium!$B$1</c:f></c:strRef></c:tx>
<c:cat><c:strRef><c:f>Premium!$A$2:$A$3</c:f></c:strRef></c:cat>
<c:val><c:numRef><c:f>Premium!$B$2:$B$3</c:f><c:numCache><c:ptCount val="2"/><c:pt idx="0"><c:v>10</c:v></c:pt><c:pt idx="1"><c:v>20</c:v></c:pt></c:numCache></c:numRef></c:val>
</c:ser>
</c:barChart></c:plotArea>
</c:chart>
</c:chartSpace>"#;

const IMAGE: &[u8] = b"\x89PNG\r\n\x1a\nfake-image-bytes";

fn drawing_workbook(image: &[u8]) -> Vec<u8> {
    let workbook = workbook_xml(r#"<sheet name="Premium" sheetId="1" r:id="rId1"/>"#);
    let rels = workbook_rels(1);
    xlsx(&[
        ("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
        ("xl/workbook.xml", workbook.as_bytes()),
        ("xl/_rels/workbook.xml.rels", rels.as_bytes()),
        ("xl/styles.xml", STYLES.as_bytes()),
        ("xl/worksheets/sheet1.xml", DRAWING_SHEET.as_bytes()),
        (
            "xl/worksheets/_rels/sheet1.xml.rels",
            DRAWING_SHEET_RELS.as_bytes(),
        ),
        ("xl/drawings/drawing1.xml", DRAWING.as_bytes()),
        ("xl/drawings/_rels/drawing1.xml.rels", DRAWING_RELS.as_bytes()),
        ("xl/charts/chart1.xml", CHART.as_bytes()),
        ("xl/media/image1.png", image),
    ])
}

#[test]
fn xlsx_two_sheets_become_tables_and_formulas() {
    let root = TempRoot::new("basic");
    let output = root.output();
    let bytes = basic_workbook();
    let source = root.file("Laporan 2026.xlsx", &bytes);

    assert_eq!(detect_file(&source).unwrap().format, Format::Xlsx);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-xlsx",
    ))
    .unwrap();

    let table = fs::read_to_string(outcome.package_dir.join("tables/Premium.csv")).unwrap();
    assert_eq!(
        table,
        "KODE,PREMI,TANGGAL\n00001,\"125,000.50\",2024-01-01\n00002,,\n,catatan,\n"
    );

    let query = fs::read_to_string(outcome.package_dir.join("tables/Query.csv")).unwrap();
    assert_eq!(query, "SELECT * FROM demo\n");

    let workbook_text =
        fs::read_to_string(outcome.package_dir.join("metadata/workbook.json")).unwrap();
    let workbook: serde_json::Value = serde_json::from_str(&workbook_text).unwrap();
    assert_eq!(workbook["sheet_count"], 2);
    assert_eq!(workbook["sheets"][0]["name"], "Premium");
    assert_eq!(workbook["sheets"][0]["merged"][0], "A5:B5");
    assert_eq!(workbook["sheets"][0]["hidden_rows"][0], 3);
    assert_eq!(workbook["sheets"][0]["hidden_columns"][0], "D");
    assert_eq!(
        workbook["sheets"][0]["hyperlinks"][0]["target"],
        "https://example.com/report"
    );
    assert_eq!(workbook["sheets"][1]["state"], "hidden");

    let formulas_text =
        fs::read_to_string(outcome.package_dir.join("metadata/formulas.json")).unwrap();
    let formulas: serde_json::Value = serde_json::from_str(&formulas_text).unwrap();
    assert_eq!(formulas["formulas"][0]["cell"], "A3");
    assert_eq!(formulas["formulas"][0]["formula"], "A2+1");
    assert_eq!(formulas["formulas"][0]["cached"], "2");
    assert_eq!(formulas["formulas"][0]["status"], "cached");

    let conditional_text = fs::read_to_string(
        outcome.package_dir.join("metadata/conditional_formatting.json"),
    )
    .unwrap();
    let conditional: serde_json::Value = serde_json::from_str(&conditional_text).unwrap();
    let rule = &conditional["rules"][0];
    assert_eq!(rule["sheet"], "Premium");
    assert_eq!(rule["sqref"], "B2");
    assert_eq!(rule["type"], "cellIs");
    assert_eq!(rule["priority"], 1);
    assert_eq!(rule["operator"], "greaterThan");
    assert_eq!(rule["formulas"][0], "1000");
    assert_eq!(rule["dxf_id"], 0);
    assert_eq!(rule["style"]["bold"], true);
    assert_eq!(rule["style"]["font_color"], "FF9C0006");
    assert_eq!(rule["style"]["fill_color"], "FFFFC7CE");
    assert_eq!(workbook["conditional_formatting_count"], 1);
    assert_eq!(workbook["sheets"][0]["conditional_formatting"][0]["sqref"], "B2");

    let validation_text =
        fs::read_to_string(outcome.package_dir.join("metadata/data_validations.json")).unwrap();
    let validations: serde_json::Value = serde_json::from_str(&validation_text).unwrap();
    let validation = &validations["validations"][0];
    assert_eq!(validation["sheet"], "Premium");
    assert_eq!(validation["sqref"], "C2:C4");
    assert_eq!(validation["type"], "list");
    assert_eq!(validation["formula1"], "\"Ya,Tidak\"");
    assert!(validation["formula2"].is_null());
    assert_eq!(validation["allow_blank"], true);
    assert_eq!(validation["hide_drop_down"], true);
    assert_eq!(validation["show_error_message"], true);
    assert_eq!(validation["error_style"], "warning");
    assert_eq!(validation["error_title"], "Pilih");
    assert_eq!(validation["prompt"], "Pilih salah satu");
    assert_eq!(workbook["data_validation_count"], 1);
    assert_eq!(workbook["sheets"][0]["data_validations"][0]["sqref"], "C2:C4");

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.source.format, "xlsx");
    assert_eq!(manifest.status, Status::Success);
    let codes: Vec<&str> = manifest
        .warnings
        .iter()
        .map(|warning| warning.code.as_str())
        .collect();
    assert!(!codes.contains(&"CONDITIONAL_FORMATTING_NOT_EXTRACTED"));
    assert!(!codes.contains(&"DATA_VALIDATION_NOT_EXTRACTED"));
    assert!(outcome.package_dir.join("tables/Premium.csv").is_file());
    assert_eq!(fs::read(&source).unwrap(), bytes);
}

const LINKED_SHEET: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<sheetData>
<row r="1"><c r="A1" t="inlineStr"><is><t>Situs</t></is></c><c r="B1" t="inlineStr"><is><t>Kiri</t></is></c><c r="C1" t="inlineStr"><is><t>Kanan</t></is></c></row>
<row r="2"><c r="A2" t="inlineStr"><is><t>Email</t></is></c></row>
<row r="3"><c r="A3" t="inlineStr"><is><t>Internal</t></is></c></row>
<row r="4"><c r="A4" t="inlineStr"><is><t>Rusak</t></is></c></row>
<row r="5"><c r="A5" t="inlineStr"><is><t>Jenis</t></is></c></row>
<row r="7"><c r="A7" t="inlineStr"><is><t>https://example.com/sama</t></is></c></row>
</sheetData>
<hyperlinks>
<hyperlink ref="A1" r:id="rId1"/>
<hyperlink ref="B1:C1" r:id="rId4"/>
<hyperlink ref="A2" r:id="rId2"/>
<hyperlink ref="A3" location="Data!A1"/>
<hyperlink ref="A4" r:id="rIdMissing"/>
<hyperlink ref="A5" r:id="rId3"/>
<hyperlink ref="A7" r:id="rId5"/>
</hyperlinks>
</worksheet>"#;

const LINKED_SHEET_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.com/a (b)" TargetMode="External"/>
<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="mailto:halo@example.com" TargetMode="External"/>
<Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="ftp://example.com/file" TargetMode="External"/>
<Relationship Id="rId4" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.com/rentang" TargetMode="External"/>
<Relationship Id="rId5" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.com/sama" TargetMode="External"/>
</Relationships>"#;

fn linked_workbook() -> Vec<u8> {
    let workbook = workbook_xml(
        r#"<sheet name="Tautan" sheetId="1" r:id="rId1"/><sheet name="Data" sheetId="2" r:id="rId2"/>"#,
    );
    let rels = workbook_rels(2);
    let data_sheet = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
<sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Isi data</t></is></c></row></sheetData>
</worksheet>"#;
    xlsx(&[
        ("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
        ("xl/workbook.xml", workbook.as_bytes()),
        ("xl/_rels/workbook.xml.rels", rels.as_bytes()),
        ("xl/styles.xml", STYLES.as_bytes()),
        ("xl/worksheets/sheet1.xml", LINKED_SHEET.as_bytes()),
        ("xl/worksheets/_rels/sheet1.xml.rels", LINKED_SHEET_RELS.as_bytes()),
        ("xl/worksheets/sheet2.xml", data_sheet.as_bytes()),
    ])
}

#[test]
fn xlsx_hyperlinks_are_written_to_markdown_and_metadata() {
    let root = TempRoot::new("links");
    let output = root.output();
    let source = root.file("tautan.xlsx", &linked_workbook());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-xlsx-links",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    let expected = "## Hyperlinks\n\n\
- Tautan!A1: [Situs](https://example.com/a%20%28b%29)\n\
- Tautan!B1: [Kiri](https://example.com/rentang)\n\
- Tautan!C1: [Kanan](https://example.com/rentang)\n\
- Tautan!A2: [Email](mailto:halo@example.com)\n\
- Tautan!A3: [Internal](#Data!A1)\n\
- Tautan!A7: <https://example.com/sama>\n";
    assert_eq!(content, expected);

    let links_text =
        fs::read_to_string(outcome.package_dir.join("metadata/hyperlinks.json")).unwrap();
    let links: serde_json::Value = serde_json::from_str(&links_text).unwrap();
    let entries = links["hyperlinks"].as_array().unwrap();
    assert_eq!(entries.len(), 6);
    assert_eq!(entries[4]["sheet"], "Tautan");
    assert_eq!(entries[4]["cell"], "A3");
    assert_eq!(entries[4]["target"], "Data!A1");

    let workbook_text =
        fs::read_to_string(outcome.package_dir.join("metadata/workbook.json")).unwrap();
    let workbook: serde_json::Value = serde_json::from_str(&workbook_text).unwrap();
    assert_eq!(workbook["hyperlink_count"], 6);
    assert_eq!(workbook["sheets"][0]["hyperlinks"][4]["target"], "Data!A1");

    let manifest = read_manifest(&outcome.package_dir);
    assert!(
        manifest.warnings.iter().any(|warning| {
            warning.code == "HYPERLINKS_NOT_EXTRACTED"
                && warning.message.contains("2 hyperlink record(s)")
        }),
        "{:?}",
        manifest.warnings
    );
    assert!(manifest
        .artifacts
        .iter()
        .any(|item| item.kind == "content" && item.path == "content.md"));
    assert!(manifest.artifacts.iter().any(|item| {
        item.kind == "hyperlinks" && item.path == "metadata/hyperlinks.json"
    }));
    let readme = fs::read_to_string(outcome.package_dir.join("README.md")).unwrap();
    assert!(readme.contains("Hyperlinks: 6."), "{readme}");
}

#[test]
fn real_xlsx_hyperlinks_are_written_to_markdown_and_metadata() {
    let root = TempRoot::new("links-real");
    let output = root.output();
    let source = root.file("tautan.xlsx", &real_fixture("xlsx_links.xlsx"));

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-xlsx-links-real",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    let expected = "## Hyperlinks\n\n\
- Tautan!A1: [Situs Laporan](https://example.com/laporan)\n\
- Tautan!A2: [Kirim Email](mailto:info@example.com)\n\
- Tautan!A3: [Ke Data A1](#Data!A1)\n\
- Tautan!B1: [Campuran](https://example.com/a%20b)\n\
- Tautan!C1: [Sel gabungan](https://example.com/a%20b)\n";
    assert_eq!(content, expected);

    let links_text =
        fs::read_to_string(outcome.package_dir.join("metadata/hyperlinks.json")).unwrap();
    let links: serde_json::Value = serde_json::from_str(&links_text).unwrap();
    let entries = links["hyperlinks"].as_array().unwrap();
    assert_eq!(entries.len(), 5);
    assert_eq!(entries[2]["sheet"], "Tautan");
    assert_eq!(entries[2]["cell"], "A3");
    assert_eq!(entries[2]["target"], "Data!A1");

    let workbook_text =
        fs::read_to_string(outcome.package_dir.join("metadata/workbook.json")).unwrap();
    let workbook: serde_json::Value = serde_json::from_str(&workbook_text).unwrap();
    assert_eq!(workbook["hyperlink_count"], 5);
    let manifest = read_manifest(&outcome.package_dir);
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

const RICH_FORMATTING_SHEET: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:x14="http://schemas.microsoft.com/office/spreadsheetml/2009/9/main">
<sheetData>
<row r="1"><c r="A1"><v>10</v></c></row>
</sheetData>
<conditionalFormatting sqref="A1:A3">
<cfRule type="colorScale" priority="1">
<colorScale><cfvo type="min"/><cfvo type="percentile" val="50"/><cfvo type="max"/><color rgb="FFF8696B"/><color rgb="FFFFEB84"/><color rgb="FF63BE7B"/></colorScale>
</cfRule>
</conditionalFormatting>
<conditionalFormatting sqref="B1:B3">
<cfRule type="containsText" operator="containsText" text="catatan" priority="2"><formula>NOT(ISERROR(SEARCH("catatan",B1)))</formula></cfRule>
</conditionalFormatting>
<conditionalFormatting sqref="D1:D3">
<cfRule type="iconSet" priority="3"><iconSet iconSet="3Arrows" showValue="0" reverse="1"><cfvo type="percent" val="0"/><cfvo type="percent" val="33"/><cfvo type="percent" val="67"/></iconSet></cfRule>
</conditionalFormatting>
<extLst>
<ext uri="{78C0D931-6437-407d-A8EE-F0AAD7539E65}">
<x14:dataValidations count="1"><x14:dataValidation type="list" sqref="C1"><x14:formula1><xm:f xmlns:xm="http://schemas.microsoft.com/office/excel/2006/main">Sheet1!$A$1:$A$2</xm:f></x14:formula1></x14:dataValidation></x14:dataValidations>
<x14:conditionalFormattings xmlns:xm="http://schemas.microsoft.com/office/excel/2006/main">
<x14:conditionalFormatting>
<x14:cfRule type="expression" priority="4" dxfId="0"><xm:f>AND(A1&gt;0,A1&lt;100)</xm:f></x14:cfRule>
<xm:sqref>E1:E3</xm:sqref>
</x14:conditionalFormatting>
<x14:conditionalFormatting>
<x14:cfRule type="dataBar" priority="5">
<x14:dataBar minLength="0" maxLength="90" showValue="0">
<x14:cfvo type="autoMin"/>
<x14:cfvo type="autoMax"/>
<x14:fillColor rgb="FF638EC6"/>
</x14:dataBar>
</x14:cfRule>
<xm:sqref>F1:F3</xm:sqref>
</x14:conditionalFormatting>
</x14:conditionalFormattings>
</ext>
</extLst>
</worksheet>"#;

#[test]
fn xlsx_extracts_color_scales_text_rules_and_extension_rules() {
    let root = TempRoot::new("rich-conditional");
    let output = root.output();
    let workbook = workbook_xml(r#"<sheet name="Format" sheetId="1" r:id="rId1"/>"#);
    let rels = workbook_rels(1);
    let bytes = xlsx(&[
        ("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
        ("xl/workbook.xml", workbook.as_bytes()),
        ("xl/_rels/workbook.xml.rels", rels.as_bytes()),
        ("xl/styles.xml", STYLES.as_bytes()),
        ("xl/worksheets/sheet1.xml", RICH_FORMATTING_SHEET.as_bytes()),
    ]);
    let source = root.file("format-rule.xlsx", &bytes);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-xlsx-rich-conditional",
    ))
    .unwrap();

    let conditional_text = fs::read_to_string(
        outcome.package_dir.join("metadata/conditional_formatting.json"),
    )
    .unwrap();
    let conditional: serde_json::Value = serde_json::from_str(&conditional_text).unwrap();
    let rules = conditional["rules"].as_array().unwrap();
    assert_eq!(rules.len(), 5);
    assert_eq!(rules[0]["type"], "colorScale");
    assert_eq!(rules[0]["cfvo"][0]["type"], "min");
    assert_eq!(rules[0]["cfvo"][1]["type"], "percentile");
    assert_eq!(rules[0]["cfvo"][1]["value"], "50");
    assert_eq!(rules[0]["colors"][0], "FFF8696B");
    assert_eq!(rules[0]["colors"][2], "FF63BE7B");
    assert_eq!(rules[1]["type"], "containsText");
    assert_eq!(rules[1]["text"], "catatan");
    assert_eq!(rules[1]["formulas"][0], "NOT(ISERROR(SEARCH(\"catatan\",B1)))");
    assert_eq!(rules[2]["type"], "iconSet");
    assert_eq!(rules[2]["icon_set"], "3Arrows");
    assert_eq!(rules[2]["show_value"], false);
    assert_eq!(rules[2]["reverse"], true);
    assert_eq!(rules[2]["cfvo"][2]["value"], "67");
    assert_eq!(rules[3]["sqref"], "E1:E3");
    assert_eq!(rules[3]["type"], "expression");
    assert_eq!(rules[3]["priority"], 4);
    assert_eq!(rules[3]["formulas"][0], "AND(A1>0,A1<100)");
    assert!(!rules[3]["style"].is_null());
    assert_eq!(rules[4]["sqref"], "F1:F3");
    assert_eq!(rules[4]["type"], "dataBar");
    assert_eq!(rules[4]["cfvo"][0]["type"], "autoMin");
    assert_eq!(rules[4]["cfvo"][1]["type"], "autoMax");
    assert_eq!(rules[4]["colors"][0], "FF638EC6");
    assert_eq!(rules[4]["show_value"], false);
    assert_eq!(rules[4]["min_length"], 0);
    assert_eq!(rules[4]["max_length"], 90);

    let validation_text =
        fs::read_to_string(outcome.package_dir.join("metadata/data_validations.json")).unwrap();
    let validations: serde_json::Value = serde_json::from_str(&validation_text).unwrap();
    let validation = &validations["validations"][0];
    assert_eq!(validation["sheet"], "Format");
    assert_eq!(validation["sqref"], "C1");
    assert_eq!(validation["type"], "list");
    assert_eq!(validation["formula1"], "Sheet1!$A$1:$A$2");

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success);
    let codes: Vec<&str> = manifest
        .warnings
        .iter()
        .map(|warning| warning.code.as_str())
        .collect();
    assert!(!codes.contains(&"CONDITIONAL_FORMATTING_NOT_EXTRACTED"));
    assert!(!codes.contains(&"DATA_VALIDATION_NOT_EXTRACTED"));
}

#[test]
fn xlsx_extracts_images_and_chart_references() {
    let root = TempRoot::new("drawing");
    let output = root.output();
    let source = root.file("grafik.xlsx", &drawing_workbook(IMAGE));

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-xlsx-drawing",
    ))
    .unwrap();

    let images: Vec<_> = outcome
        .manifest
        .artifacts
        .iter()
        .filter(|artifact| artifact.kind == "image")
        .collect();
    assert_eq!(images.len(), 1);
    assert_eq!(
        fs::read(outcome.package_dir.join(&images[0].path)).unwrap(),
        IMAGE
    );

    let charts: Vec<_> = outcome
        .manifest
        .artifacts
        .iter()
        .filter(|artifact| artifact.kind == "chart")
        .collect();
    assert_eq!(charts.len(), 1);
    let chart_text = fs::read_to_string(outcome.package_dir.join(&charts[0].path)).unwrap();
    let chart: serde_json::Value = serde_json::from_str(&chart_text).unwrap();
    assert_eq!(chart["type"], "bar");
    assert_eq!(chart["title"], "Premi");
    assert_eq!(chart["series"][0]["name_ref"], "Premium!$B$1");
    assert_eq!(chart["series"][0]["category_ref"], "Premium!$A$2:$A$3");
    assert_eq!(chart["series"][0]["cached"][1], "20");

    let workbook_text =
        fs::read_to_string(outcome.package_dir.join("metadata/workbook.json")).unwrap();
    let workbook: serde_json::Value = serde_json::from_str(&workbook_text).unwrap();
    assert_eq!(workbook["images"][0]["anchor"]["from"], "D2");
    assert_eq!(workbook["images"][0]["anchor"]["to"], "G11");
    assert_eq!(workbook["sheets"][0]["images"][0]["sheet"], "Premium");

    let codes: Vec<&str> = outcome
        .manifest
        .warnings
        .iter()
        .map(|warning| warning.code.as_str())
        .collect();
    assert!(codes.contains(&"CHART_RENDER_UNAVAILABLE"));
    assert_eq!(outcome.manifest.status, Status::Partial);
}

#[test]
fn xlsx_applies_builtin_currency_and_time_formats() {
    let root = TempRoot::new("builtin-formats");
    let output = root.output();
    let source = root.file("format.xlsx", &builtin_format_workbook());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-xlsx-format",
    ))
    .unwrap();

    let table = fs::read_to_string(outcome.package_dir.join("tables/Builtin.csv")).unwrap();
    assert_eq!(table, "HARGA,WAKTU\n\"$125,000.50\",12:00:00\n");
    assert_eq!(outcome.manifest.status, Status::Success);
    assert!(
        outcome
            .manifest
            .warnings
            .iter()
            .all(|warning| warning.code != "NUMBER_FORMAT_NOT_APPLIED")
    );
}

#[test]
fn large_images_are_skipped_with_a_warning() {
    let root = TempRoot::new("large-image");
    let output = root.output();
    let large = vec![0u8; 16 * 1024 * 1024 + 1];
    let source = root.file("besar.xlsx", &drawing_workbook(&large));

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-xlsx-large",
    ))
    .unwrap();

    assert_eq!(outcome.manifest.status, Status::Partial);
    assert!(
        outcome
            .manifest
            .artifacts
            .iter()
            .all(|artifact| artifact.kind != "image")
    );
    assert!(
        outcome
            .manifest
            .artifacts
            .iter()
            .any(|artifact| artifact.kind == "chart")
    );
    assert!(
        outcome
            .manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "IMAGE_TOO_LARGE")
    );
    assert!(!outcome.package_dir.join("images").exists());

    let table = fs::read_to_string(outcome.package_dir.join("tables/Premium.csv")).unwrap();
    assert!(table.contains("KODE,PREMI"));
}

const SHARED_FORMULA_SHEET: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
<sheetData>
<row r="1"><c r="A1" t="inlineStr"><is><t>NILAI</t></is></c><c r="B1" t="inlineStr"><is><t>KALI DUA</t></is></c></row>
<row r="2"><c r="A2"><v>2</v></c><c r="B2"><f t="shared" ref="B2:B3" si="0">A2*2</f><v>4</v></c></row>
<row r="3"><c r="A3"><v>3</v></c><c r="B3"><f t="shared" si="0"/><v>6</v></c></row>
<row r="4"><c r="A4"><v>5</v></c><c r="B4"><f t="shared" ref="B4:B4" si="1">$A$2+A4</f><v>7</v></c></row>
</sheetData>
</worksheet>"#;

#[test]
fn xlsx_expands_shared_formulas() {
    let root = TempRoot::new("shared-formula");
    let output = root.output();
    let workbook = workbook_xml(r#"<sheet name="Hitung" sheetId="1" r:id="rId1"/>"#);
    let rels = workbook_rels(1);
    let bytes = xlsx(&[
        ("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
        ("xl/workbook.xml", workbook.as_bytes()),
        ("xl/_rels/workbook.xml.rels", rels.as_bytes()),
        ("xl/worksheets/sheet1.xml", SHARED_FORMULA_SHEET.as_bytes()),
    ]);
    let source = root.file("hitung.xlsx", &bytes);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-xlsx-shared",
    ))
    .unwrap();

    let formulas_text =
        fs::read_to_string(outcome.package_dir.join("metadata/formulas.json")).unwrap();
    let formulas: serde_json::Value = serde_json::from_str(&formulas_text).unwrap();
    let records = formulas["formulas"].as_array().unwrap();
    assert_eq!(records.len(), 3);
    assert_eq!(records[0]["cell"], "B2");
    assert_eq!(records[0]["formula"], "A2*2");
    assert_eq!(records[1]["cell"], "B3");
    assert_eq!(records[1]["formula"], "A3*2");
    assert_eq!(records[1]["status"], "cached");
    assert_eq!(records[2]["formula"], "$A$2+A4");
    assert!(
        outcome
            .manifest
            .warnings
            .iter()
            .all(|warning| warning.code != "SHARED_FORMULA_NOT_EXPANDED"),
        "{:?}",
        outcome.manifest.warnings
    );
}

const COMMENTS_SHEET: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
<sheetData>
<row r="1"><c r="A1" t="inlineStr"><is><t>HARGA</t></is></c></row>
<row r="2"><c r="A2"><v>100</v></c></row>
</sheetData>
</worksheet>"#;

const COMMENTS_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="../comments1.xml"/>
</Relationships>"#;

const COMMENTS_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<comments xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
<authors><author>Ana</author><author>Budi</author></authors>
<commentList>
<comment ref="A2" authorId="1"><text><r><t>Periksa harga ini</t></r></text></comment>
</commentList>
</comments>"#;

#[test]
fn xlsx_extracts_legacy_cell_comments() {
    let root = TempRoot::new("comments");
    let output = root.output();
    let workbook = workbook_xml(r#"<sheet name="Harga" sheetId="1" r:id="rId1"/>"#);
    let rels = workbook_rels(1);
    let bytes = xlsx(&[
        ("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
        ("xl/workbook.xml", workbook.as_bytes()),
        ("xl/_rels/workbook.xml.rels", rels.as_bytes()),
        ("xl/worksheets/sheet1.xml", COMMENTS_SHEET.as_bytes()),
        ("xl/worksheets/_rels/sheet1.xml.rels", COMMENTS_RELS.as_bytes()),
        ("xl/comments1.xml", COMMENTS_XML.as_bytes()),
    ]);
    let source = root.file("komentar.xlsx", &bytes);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-xlsx-comments",
    ))
    .unwrap();

    let comments_text =
        fs::read_to_string(outcome.package_dir.join("metadata/comments.json")).unwrap();
    let comments: serde_json::Value = serde_json::from_str(&comments_text).unwrap();
    assert_eq!(comments["comments"][0]["sheet"], "Harga");
    assert_eq!(comments["comments"][0]["cell"], "A2");
    assert_eq!(comments["comments"][0]["author"], "Budi");
    assert_eq!(comments["comments"][0]["text"], "Periksa harga ini");

    let workbook_text =
        fs::read_to_string(outcome.package_dir.join("metadata/workbook.json")).unwrap();
    let workbook: serde_json::Value = serde_json::from_str(&workbook_text).unwrap();
    assert_eq!(workbook["comment_count"], 1);
    assert_eq!(workbook["sheets"][0]["comments"][0]["cell"], "A2");
    assert_eq!(outcome.manifest.status, Status::Success);
    assert!(
        outcome
            .manifest
            .warnings
            .iter()
            .all(|warning| warning.code != "COMMENTS_NOT_EXTRACTED")
    );
}

const THREADED_COMMENTS_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.microsoft.com/office/2017/10/relationships/threadedComment" Target="../threadedComments/threadedComment1.xml"/>
<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="../comments1.xml"/>
</Relationships>"#;

const PERSONS_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<personList xmlns="http://schemas.microsoft.com/office/spreadsheetml/2018/threadedcomments">
<person displayName="Ana" id="{11111111-1111-1111-1111-111111111111}" userId="ana@example.com"/>
<person displayName="Budi" id="{22222222-2222-2222-2222-222222222222}"/>
</personList>"#;

const THREADED_COMMENTS_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<ThreadedComments xmlns="http://schemas.microsoft.com/office/spreadsheetml/2018/threadedcomments">
<threadedComment ref="A2" dT="2026-12-16T08:00:00Z" personId="{11111111-1111-1111-1111-111111111111}" id="{aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa}" done="1">
<text>Cek harga @Budi</text>
<mentions><mention mentionpersonId="{22222222-2222-2222-2222-222222222222}" mentionId="{cccccccc-cccc-cccc-cccc-cccccccccccc}" startIndex="10" length="5"/></mentions>
</threadedComment>
<threadedComment dT="2026-12-16T09:30:00Z" personId="{22222222-2222-2222-2222-222222222222}" id="{bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb}" parentId="{aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa}">
<text>Sudah dicek</text>
</threadedComment>
</ThreadedComments>"#;

const THREADED_FALLBACK_COMMENTS_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<comments xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
<authors><author>tc={aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa}</author><author>Ana</author></authors>
<commentList>
<comment ref="A2" authorId="0"><text><r><t>[Threaded comment]

Your version of Excel allows you to read this threaded comment; however, any changes you make to it will be lost.</t></r></text></comment>
<comment ref="B2" authorId="1"><text><r><t>Catatan lama</t></r></text></comment>
</commentList>
</comments>"#;

#[test]
fn xlsx_extracts_threaded_comments_without_legacy_fallback_duplicates() {
    let root = TempRoot::new("threaded-comments");
    let output = root.output();
    let workbook = workbook_xml(r#"<sheet name="Harga" sheetId="1" r:id="rId1"/>"#);
    let rels = workbook_rels(1).replace(
        "</Relationships>",
        "<Relationship Id=\"rId92\" Type=\"http://schemas.microsoft.com/office/2017/10/relationships/person\" Target=\"persons/person.xml\"/>\n</Relationships>",
    );
    let bytes = xlsx(&[
        ("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
        ("xl/workbook.xml", workbook.as_bytes()),
        ("xl/_rels/workbook.xml.rels", rels.as_bytes()),
        ("xl/worksheets/sheet1.xml", COMMENTS_SHEET.as_bytes()),
        ("xl/worksheets/_rels/sheet1.xml.rels", THREADED_COMMENTS_RELS.as_bytes()),
        ("xl/threadedComments/threadedComment1.xml", THREADED_COMMENTS_XML.as_bytes()),
        ("xl/comments1.xml", THREADED_FALLBACK_COMMENTS_XML.as_bytes()),
        ("xl/persons/person.xml", PERSONS_XML.as_bytes()),
    ]);
    let source = root.file("komentar-thread.xlsx", &bytes);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-xlsx-threaded-comments",
    ))
    .unwrap();

    let comments_text =
        fs::read_to_string(outcome.package_dir.join("metadata/comments.json")).unwrap();
    let comments: serde_json::Value = serde_json::from_str(&comments_text).unwrap();
    let entries = comments["comments"].as_array().unwrap();
    assert_eq!(entries.len(), 3);

    let thread_root = entries
        .iter()
        .find(|entry| entry["id"] == "{aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa}")
        .unwrap();
    assert_eq!(thread_root["kind"], "threaded");
    assert_eq!(thread_root["sheet"], "Harga");
    assert_eq!(thread_root["cell"], "A2");
    assert_eq!(thread_root["author"], "Ana");
    assert_eq!(thread_root["text"], "Cek harga @Budi");
    assert_eq!(thread_root["thread_id"], "{aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa}");
    assert!(thread_root["parent_id"].is_null());
    assert_eq!(thread_root["created_at"], "2026-12-16T08:00:00Z");
    assert_eq!(thread_root["resolved"], true);
    assert_eq!(thread_root["mentions"][0]["person"], "Budi");
    assert_eq!(
        thread_root["mentions"][0]["person_id"],
        "{22222222-2222-2222-2222-222222222222}"
    );
    assert_eq!(thread_root["mentions"][0]["start_index"], 10);
    assert_eq!(thread_root["mentions"][0]["length"], 5);

    let reply = entries
        .iter()
        .find(|entry| entry["id"] == "{bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb}")
        .unwrap();
    assert_eq!(reply["kind"], "threaded");
    assert_eq!(reply["cell"], "A2");
    assert_eq!(reply["author"], "Budi");
    assert_eq!(reply["parent_id"], "{aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa}");
    assert_eq!(reply["thread_id"], "{aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa}");
    assert_eq!(reply["created_at"], "2026-12-16T09:30:00Z");
    assert_eq!(reply["resolved"], true);
    assert!(reply["mentions"].as_array().unwrap().is_empty());

    let legacy = entries
        .iter()
        .find(|entry| entry["kind"] == "legacy")
        .unwrap();
    assert_eq!(legacy["cell"], "B2");
    assert_eq!(legacy["author"], "Ana");
    assert_eq!(legacy["text"], "Catatan lama");
    assert!(
        entries
            .iter()
            .all(|entry| !entry["text"].as_str().unwrap_or_default().contains("Your version of Excel"))
    );

    let workbook_text =
        fs::read_to_string(outcome.package_dir.join("metadata/workbook.json")).unwrap();
    let workbook: serde_json::Value = serde_json::from_str(&workbook_text).unwrap();
    assert_eq!(workbook["comment_count"], 3);
    assert_eq!(workbook["sheets"][0]["comments"].as_array().unwrap().len(), 3);
    assert_eq!(outcome.manifest.status, Status::Success);
    assert!(
        outcome
            .manifest
            .warnings
            .iter()
            .all(|warning| warning.code != "COMMENTS_NOT_EXTRACTED")
    );
}

#[test]
fn xlsx_warns_for_unreferenced_threaded_comment_part() {
    let root = TempRoot::new("orphan-threaded-comments");
    let output = root.output();
    let workbook = workbook_xml(r#"<sheet name="Harga" sheetId="1" r:id="rId1"/>"#);
    let rels = workbook_rels(1);
    let bytes = xlsx(&[
        ("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
        ("xl/workbook.xml", workbook.as_bytes()),
        ("xl/_rels/workbook.xml.rels", rels.as_bytes()),
        ("xl/worksheets/sheet1.xml", COMMENTS_SHEET.as_bytes()),
        (
            "xl/threadedComments/threadedComment1.xml",
            THREADED_COMMENTS_XML.as_bytes(),
        ),
    ]);
    let source = root.file("komentar-yatim.xlsx", &bytes);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-xlsx-orphan-threaded",
    ))
    .unwrap();

    assert!(
        outcome
            .manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "COMMENTS_NOT_EXTRACTED"),
        "{:?}",
        outcome.manifest.warnings
    );
}

const PIVOT_DATA_SHEET: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
<sheetData>
<row r="1"><c r="A1" t="inlineStr"><is><t>KODE</t></is></c><c r="B1" t="inlineStr"><is><t>PREMI</t></is></c></row>
<row r="2"><c r="A2" t="inlineStr"><is><t>A</t></is></c><c r="B2"><v>10</v></c></row>
<row r="3"><c r="A3" t="inlineStr"><is><t>B</t></is></c><c r="B3"><v>20</v></c></row>
</sheetData>
</worksheet>"#;

const PIVOT_SHEET: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<sheetData>
<row r="1"><c r="A1" t="inlineStr"><is><t>Ringkasan</t></is></c></row>
</sheetData>
<pivotTableParts count="1"><pivotTablePart r:id="rId1"/></pivotTableParts>
</worksheet>"#;

const PIVOT_SHEET_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/pivotTable" Target="../pivotTables/pivotTable1.xml"/>
</Relationships>"#;

const PIVOT_TABLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<pivotTableDefinition xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" name="PivotPremi" cacheId="7" dataCaption="Values" useAutoFormatting="1" itemPrintTitles="0" outline="1" outlineData="1" multipleFieldFilters="0" compactData="1" rowGrandTotals="0" colGrandTotals="1">
<location ref="E3:G7" firstHeaderRow="1" firstDataRow="1" firstDataCol="1" rowPageCount="1" colPageCount="0"/>
<pivotFields count="2">
<pivotField name="KODE" axis="axisRow" showAll="0" sortType="ascending" includeNewItemsInFilter="1"><items count="3"><item x="0"/><item x="1"/><item t="default"/></items></pivotField>
<pivotField name="PREMI" dataField="1" showAll="0"><items count="1"><item x="0"/></items></pivotField>
</pivotFields>
<rowFields count="1"><field x="0"/></rowFields>
<colFields count="0"/>
<pageFields count="1"><pageField fld="0" item="1" hier="-1"/></pageFields>
<dataFields count="1"><dataField name="Sum of PREMI" fld="1" subtotal="sum" showDataAs="normal" baseField="0" baseItem="0" numFmtId="4"/></dataFields>
<pivotTableStyleInfo name="PivotStyleLight16" showRowHeaders="1" showColHeaders="1" showRowStripes="0" showColStripes="1" showLastColumn="1"/>
</pivotTableDefinition>"#;

const PIVOT_TABLE_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/pivotCacheDefinition" Target="../pivotCache/pivotCacheDefinition1.xml"/>
</Relationships>"#;

const PIVOT_CACHE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<pivotCacheDefinition xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" refreshedBy="Ana" refreshedDate="46000.5" refreshedDateIso="2025-12-01T12:00:00Z" createdVersion="6" refreshedVersion="6" recordCount="3" refreshOnLoad="1">
<cacheSource type="worksheet"><worksheetSource ref="A1:B3" sheet="Data"/></cacheSource>
<cacheFields count="2">
<cacheField name="KODE" numFmtId="0"><sharedItems count="2"><s v="A"/><s v="B"/></sharedItems></cacheField>
<cacheField name="PREMI" numFmtId="0"><sharedItems count="3"><n v="10"/><n v="20"/><m/></sharedItems></cacheField>
</cacheFields>
</pivotCacheDefinition>"#;

fn pivot_workbook(include_table_rels: bool) -> Vec<u8> {
    let workbook = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<workbookPr date1904="0"/>
<sheets><sheet name="Data" sheetId="1" r:id="rId1"/><sheet name="Ringkasan" sheetId="2" r:id="rId2"/></sheets>
<pivotCaches><pivotCache cacheId="7" r:id="rId92"/></pivotCaches>
</workbook>"#
    );
    let rels = workbook_rels(2).replace(
        "</Relationships>",
        r#"<Relationship Id="rId92" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/pivotCacheDefinition" Target="pivotCache/pivotCacheDefinition1.xml"/></Relationships>"#,
    );
    let mut parts: Vec<(&str, &[u8])> = vec![
        ("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
        ("xl/workbook.xml", workbook.as_bytes()),
        ("xl/_rels/workbook.xml.rels", rels.as_bytes()),
        ("xl/worksheets/sheet1.xml", PIVOT_DATA_SHEET.as_bytes()),
        ("xl/worksheets/sheet2.xml", PIVOT_SHEET.as_bytes()),
        (
            "xl/worksheets/_rels/sheet2.xml.rels",
            PIVOT_SHEET_RELS.as_bytes(),
        ),
        ("xl/pivotTables/pivotTable1.xml", PIVOT_TABLE.as_bytes()),
        (
            "xl/pivotCache/pivotCacheDefinition1.xml",
            PIVOT_CACHE.as_bytes(),
        ),
    ];
    if include_table_rels {
        parts.push((
            "xl/pivotTables/_rels/pivotTable1.xml.rels",
            PIVOT_TABLE_RELS.as_bytes(),
        ));
    }
    xlsx(&parts)
}

#[test]
fn xlsx_extracts_pivot_table_definition_and_cache_metadata() {
    let root = TempRoot::new("pivot");
    let output = root.output();
    let bytes = pivot_workbook(true);
    let source = root.file("pivot.xlsx", &bytes);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-xlsx-pivot",
    ))
    .unwrap();

    let pivot_text =
        fs::read_to_string(outcome.package_dir.join("metadata/pivot_tables.json")).unwrap();
    let pivot_file: serde_json::Value = serde_json::from_str(&pivot_text).unwrap();
    let pivot = &pivot_file["pivot_tables"][0];
    assert_eq!(pivot["sheet"], "Ringkasan");
    assert_eq!(pivot["part"], "xl/pivotTables/pivotTable1.xml");
    assert_eq!(pivot["name"], "PivotPremi");
    assert_eq!(pivot["cache_id"], 7);
    assert_eq!(pivot["data_caption"], "Values");
    assert_eq!(pivot["use_auto_formatting"], true);
    assert_eq!(pivot["item_print_titles"], false);
    assert_eq!(pivot["row_grand_totals"], false);
    assert_eq!(pivot["col_grand_totals"], true);
    assert_eq!(pivot["location"]["ref"], "E3:G7");
    assert_eq!(pivot["location"]["first_header_row"], 1);
    assert_eq!(pivot["location"]["first_data_col"], 1);
    assert_eq!(pivot["location"]["col_page_count"], 0);

    let fields = pivot["pivot_fields"].as_array().unwrap();
    assert_eq!(fields.len(), 2);
    assert_eq!(fields[0]["name"], "KODE");
    assert_eq!(fields[0]["axis"], "axisRow");
    assert_eq!(fields[0]["show_all"], false);
    assert_eq!(fields[0]["sort_type"], "ascending");
    assert_eq!(fields[0]["include_new_items_in_filter"], true);
    assert_eq!(fields[0]["items"][1]["index"], 1);
    assert_eq!(fields[0]["items"][2]["type"], "default");
    assert_eq!(fields[1]["data_field"], true);
    assert_eq!(pivot["row_fields"][0], 0);
    assert!(pivot["col_fields"].as_array().unwrap().is_empty());
    assert_eq!(pivot["page_fields"][0]["field"], 0);
    assert_eq!(pivot["page_fields"][0]["item"], 1);
    assert_eq!(pivot["page_fields"][0]["hierarchy"], -1);
    assert_eq!(pivot["data_fields"][0]["name"], "Sum of PREMI");
    assert_eq!(pivot["data_fields"][0]["field"], 1);
    assert_eq!(pivot["data_fields"][0]["subtotal"], "sum");
    assert_eq!(pivot["data_fields"][0]["number_format_id"], 4);
    assert_eq!(pivot["style"]["name"], "PivotStyleLight16");
    assert_eq!(pivot["style"]["show_col_stripes"], true);

    let cache = &pivot["cache"];
    assert_eq!(cache["part"], "xl/pivotCache/pivotCacheDefinition1.xml");
    assert_eq!(cache["source"]["type"], "worksheet");
    assert_eq!(cache["source"]["sheet"], "Data");
    assert_eq!(cache["source"]["ref"], "A1:B3");
    assert_eq!(cache["record_count"], 3);
    assert_eq!(cache["refreshed_by"], "Ana");
    assert_eq!(cache["refreshed_date"], "2025-12-01T12:00:00Z");
    assert_eq!(cache["refresh_on_load"], true);
    assert_eq!(cache["fields"][0]["name"], "KODE");
    assert_eq!(cache["fields"][0]["shared_item_count"], 2);
    assert_eq!(cache["fields"][0]["shared_items"][1], "B");
    assert_eq!(cache["fields"][1]["shared_items"][1], "20");
    assert!(cache["fields"][1]["shared_items"][2].is_null());

    let workbook_text =
        fs::read_to_string(outcome.package_dir.join("metadata/workbook.json")).unwrap();
    let workbook: serde_json::Value = serde_json::from_str(&workbook_text).unwrap();
    assert_eq!(workbook["pivot_table_count"], 1);
    assert_eq!(workbook["sheets"][1]["pivot_tables"][0]["name"], "PivotPremi");
    assert!(
        outcome
            .manifest
            .artifacts
            .iter()
            .any(|artifact| artifact.kind == "pivot_tables"
                && artifact.path == "metadata/pivot_tables.json")
    );
    assert_eq!(outcome.manifest.status, Status::Success);
    assert!(
        outcome
            .manifest
            .warnings
            .iter()
            .all(|warning| warning.code != "PIVOT_NOT_EXTRACTED")
    );
}

#[test]
fn xlsx_finds_pivot_cache_through_workbook_relationship() {
    let root = TempRoot::new("pivot-cache-fallback");
    let output = root.output();
    let source = root.file("pivot-fallback.xlsx", &pivot_workbook(false));

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-xlsx-pivot-fallback",
    ))
    .unwrap();

    let pivot_text =
        fs::read_to_string(outcome.package_dir.join("metadata/pivot_tables.json")).unwrap();
    let pivot_file: serde_json::Value = serde_json::from_str(&pivot_text).unwrap();
    assert_eq!(
        pivot_file["pivot_tables"][0]["cache"]["part"],
        "xl/pivotCache/pivotCacheDefinition1.xml"
    );
    assert_eq!(pivot_file["pivot_tables"][0]["cache"]["record_count"], 3);
}

#[test]
fn xlsx_warns_when_a_pivot_definition_part_is_missing() {
    let root = TempRoot::new("pivot-missing");
    let output = root.output();
    let workbook = workbook_xml(r#"<sheet name="Ringkasan" sheetId="1" r:id="rId1"/>"#);
    let rels = workbook_rels(1);
    let bytes = xlsx(&[
        ("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
        ("xl/workbook.xml", workbook.as_bytes()),
        ("xl/_rels/workbook.xml.rels", rels.as_bytes()),
        ("xl/worksheets/sheet1.xml", PIVOT_SHEET.as_bytes()),
        ("xl/worksheets/_rels/sheet1.xml.rels", PIVOT_SHEET_RELS.as_bytes()),
    ]);
    let source = root.file("pivot-missing.xlsx", &bytes);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-xlsx-pivot-missing",
    ))
    .unwrap();

    assert_eq!(outcome.manifest.status, Status::Partial);
    assert!(
        outcome
            .manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "PIVOT_NOT_EXTRACTED")
    );
    let workbook_text =
        fs::read_to_string(outcome.package_dir.join("metadata/workbook.json")).unwrap();
    let workbook: serde_json::Value = serde_json::from_str(&workbook_text).unwrap();
    assert_eq!(workbook["pivot_table_count"], 0);
    assert!(!outcome.package_dir.join("metadata/pivot_tables.json").exists());
}

#[test]
fn xlsx_without_a_workbook_part_is_rejected() {
    let root = TempRoot::new("not-xlsx");
    let output = root.output();
    let source = root.file("fake.xlsx", &xlsx(&[("mimetype", b"plain" as &[u8])]));

    assert!(matches!(
        convert(&ConvertRequest::new(
            source.as_path(),
            output.as_path(),
            "task-xlsx-bad"
        )),
        Err(ConvertError::InvalidXlsx { .. })
    ));
    assert_eq!(fs::read_dir(&output).unwrap().count(), 0);
}

#[test]
fn xlsx_extension_with_pdf_bytes_is_rejected() {
    let root = TempRoot::new("pdf-xlsx");
    let source = root.file("fake.xlsx", b"%PDF-1.7\n");

    assert!(matches!(
        detect_file(&source),
        Err(ConvertError::BinaryInput { .. })
    ));
}
