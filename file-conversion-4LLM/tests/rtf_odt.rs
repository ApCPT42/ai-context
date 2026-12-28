use std::fs;
use std::io::{Cursor, Write};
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
            "fc4llm-rtf-odt-{}-{tag}-{nanos}-{unique}",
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

fn package_bytes(parts: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Stored);
    for (name, bytes) in parts {
        writer.start_file(*name, options).unwrap();
        writer.write_all(bytes).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

fn png() -> &'static [u8] {
    b"\x89PNG\r\n\x1a\nfake-image-bytes"
}

fn rtf() -> &'static [u8] {
    br"{\rtf1\ansi\ansicpg1252
{\fonttbl{\f0 Arial;}}
{\info{\title Hidden}}
\pard\outlinelevel0 Laporan\par
Halo \{dunia\} \u233?t\u233?\par
Baris\line dua\par
{\pict\pngblip 89504e47}\par
}"
}

fn odt_with_password() -> Vec<u8> {
    let manifest = r#"<?xml version="1.0" encoding="UTF-8"?>
<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.2">
 <manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.text"/>
 <manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml">
  <manifest:encryption-data manifest:checksum-type="SHA256" manifest:checksum="abc"/>
 </manifest:file-entry>
</manifest:manifest>"#;
    package_bytes(&[
        ("mimetype", b"application/vnd.oasis.opendocument.text"),
        ("META-INF/manifest.xml", manifest.as_bytes()),
        ("content.xml", b"<encrypted/>"),
    ])
}

#[test]
fn odt_with_password_is_rejected() {
    let root = TempRoot::new("odt-password");
    let output = root.output();
    let source = root.file("rahasia.odt", &odt_with_password());

    detect_file(&source).unwrap();
    let error = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-odt-password",
    ))
    .unwrap_err();
    assert!(matches!(&error, ConvertError::PasswordProtected { .. }));
    assert_eq!(error.code(), "password_protected");
    let message = error.to_string();
    assert!(message.contains("password"), "{message}");
    assert!(message.contains("ODT"), "{message}");
    assert_eq!(fs::read_dir(&output).unwrap().count(), 0);
}

fn odt() -> Vec<u8> {
    let content = r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
  xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
  xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"
  xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0"
  xmlns:xlink="http://www.w3.org/1999/xlink">
<office:body><office:text>
  <text:h text:outline-level="1">Laporan</text:h>
  <text:p>Halo <text:span>dunia</text:span> dan <text:a xlink:href="https://example.com/a">tautan</text:a>.<text:s text:c="2"/>Akhir</text:p>
  <text:list><text:list-item><text:p>Butir satu</text:p></text:list-item></text:list>
  <table:table>
    <table:table-row>
      <table:table-cell><text:p>Nama</text:p></table:table-cell>
      <table:table-cell><text:p>Nilai</text:p></table:table-cell>
    </table:table-row>
    <table:table-row>
      <table:table-cell><text:p>A</text:p></table:table-cell>
      <table:table-cell><text:p>1</text:p></table:table-cell>
    </table:table-row>
  </table:table>
  <text:p><draw:frame><draw:image xlink:href="Pictures/grafik.png" draw:name="grafik"/></draw:frame></text:p>
</office:text></office:body>
</office:document-content>"#;

    package_bytes(&[
        (
            "mimetype",
            b"application/vnd.oasis.opendocument.text",
        ),
        ("content.xml", content.as_bytes()),
        ("Pictures/grafik.png", png()),
    ])
}

fn odt_with_header_footer() -> Vec<u8> {
    let content = r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
  xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">
<office:body><office:text>
  <text:h text:outline-level="1">Laporan</text:h>
  <text:p>Isi dokumen</text:p>
</office:text></office:body>
</office:document-content>"#;
    let styles = r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-styles
  xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0"
  xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
  xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"
  xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0"
  xmlns:xlink="http://www.w3.org/1999/xlink">
<office:master-styles>
  <style:master-page style:name="Standard">
    <style:header>
      <text:p>Header ODT</text:p>
      <text:p>Halaman <text:page-number text:select-page="current">1</text:page-number></text:p>
      <text:p><draw:frame><draw:image xlink:href="Pictures/header.png" draw:name="logo-header"/></draw:frame></text:p>
    </style:header>
    <style:footer>
      <table:table>
        <table:table-row>
          <table:table-cell><text:p>Footer</text:p></table:table-cell>
          <table:table-cell><text:p>Rahasia</text:p></table:table-cell>
        </table:table-row>
      </table:table>
    </style:footer>
  </style:master-page>
</office:master-styles>
</office:document-styles>"#;

    package_bytes(&[
        (
            "mimetype",
            b"application/vnd.oasis.opendocument.text",
        ),
        ("content.xml", content.as_bytes()),
        ("styles.xml", styles.as_bytes()),
        ("Pictures/header.png", png()),
    ])
}

#[test]
fn detects_rtf_and_odt_files() {
    let root = TempRoot::new("detect");
    let rtf = root.file("catatan.rtf", rtf());
    let odt = root.file("catatan.odt", &odt());
    assert_eq!(detect_file(&rtf).unwrap().format, Format::Rtf);
    assert_eq!(detect_file(&odt).unwrap().format, Format::Odt);
}

#[test]
fn converts_rtf_text_headings_and_escapes() {
    let root = TempRoot::new("rtf");
    let output = root.output();
    let bytes = rtf();
    let source = root.file("catatan.rtf", bytes);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-rtf",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert_eq!(
        content,
        "# Laporan\n\nHalo {dunia} été\n\nBaris\ndua\n"
    );
    assert!(!content.contains("Arial"), "{content}");
    assert!(!content.contains("Hidden"), "{content}");

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.source.format, "rtf");
    assert_eq!(manifest.status, Status::Partial);
    assert_eq!(manifest.warnings[0].code, "IMAGES_NOT_EXTRACTED");
    assert_eq!(fs::read(&source).unwrap(), bytes);
}

#[test]
fn converts_odt_headings_lists_tables_and_images() {
    let root = TempRoot::new("odt");
    let output = root.output();
    let bytes = odt();
    let source = root.file("laporan.odt", &bytes);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-odt",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("# Laporan"), "{content}");
    assert!(content.contains("Halo dunia"), "{content}");
    assert!(
        content.contains("[tautan](https://example.com/a)"),
        "{content}"
    );
    assert!(content.contains("- Butir satu"), "{content}");
    assert!(content.contains("| Nama | Nilai |"), "{content}");
    assert!(content.contains("| A | 1 |"), "{content}");
    assert!(
        content.contains("![grafik](images/grafik.png)"),
        "{content}"
    );
    assert_eq!(
        fs::read(outcome.package_dir.join("images/grafik.png")).unwrap(),
        png()
    );

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.source.format, "odt");
    assert_eq!(manifest.status, Status::Success);
    assert_eq!(manifest.artifacts[0].kind, "content");
    assert_eq!(manifest.artifacts[1].kind, "image");
    assert_eq!(manifest.artifacts[1].path, "images/grafik.png");
    assert_eq!(fs::read(&source).unwrap(), bytes);
}

#[test]
fn odt_headers_and_footers_are_extracted() {
    let root = TempRoot::new("odt-header-footer");
    let output = root.output();
    let source = root.file("berheader.odt", &odt_with_header_footer());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-odt-header-footer",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("# Laporan"), "{content}");
    assert!(content.contains("Isi dokumen"), "{content}");
    assert!(
        content.contains("## Header\n\nHeader ODT\n\nHalaman 1\n\n![logo-header](images/header.png)"),
        "{content}"
    );
    assert!(
        content.contains("## Footer\n\n| Footer | Rahasia |\n| --- | --- |"),
        "{content}"
    );
    assert_eq!(
        fs::read(outcome.package_dir.join("images/header.png")).unwrap(),
        png()
    );

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success, "{:?}", manifest.warnings);
    let readme = fs::read_to_string(outcome.package_dir.join("README.md")).unwrap();
    assert!(
        readme.contains("Headers extracted: 1, footers extracted: 1."),
        "{readme}"
    );
}

#[test]
fn real_odt_headers_and_footers_are_extracted() {
    let root = TempRoot::new("real-odt-header-footer");
    let output = root.output();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("header_footer.odt");
    let source = root.file("header-footer.odt", &fs::read(fixture).unwrap());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-real-odt-header-footer",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("Laporan dengan header dan footer"), "{content}");
    assert!(content.contains("Isi utama dokumen."), "{content}");
    assert!(
        content.contains("## Header\n\nHeader Word Nyata"),
        "{content}"
    );
    assert!(
        content.contains("## Footer\n\nFooter Word Nyata"),
        "{content}"
    );
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success, "{:?}", manifest.warnings);
    assert!(
        manifest
            .warnings
            .iter()
            .all(|warning| warning.code != "HEADERS_FOOTERS_NOT_EXTRACTED")
    );
    let readme = fs::read_to_string(outcome.package_dir.join("README.md")).unwrap();
    assert!(
        readme.contains("Headers extracted: 1, footers extracted: 1."),
        "{readme}"
    );
}

#[test]
fn real_rtf_embedded_objects_are_extracted() {
    let root = TempRoot::new("real-rtf-embedded");
    let output = root.output();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("embedded_objects.rtf");
    let source = root.file("objek.rtf", &fs::read(fixture).unwrap());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-real-rtf-embedded",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("Laporan dengan objek tertanam"), "{content}");
    assert!(
        content.contains("Embedded file: object-1.bin ([converted](embedded/1/tables/Data.csv), [original](embeddings/object-1.bin))"),
        "{content}"
    );
    let table = fs::read_to_string(outcome.package_dir.join("embedded/1/tables/Data.csv")).unwrap();
    assert!(table.contains("Kode,Nilai"), "{table}");
    assert!(table.contains("A,10"), "{table}");
    assert!(table.contains("B,20"), "{table}");
    assert!(outcome.package_dir.join("embeddings/object-1.bin").is_file());
    let metadata = fs::read_to_string(outcome.package_dir.join("metadata/embeddings.json")).unwrap();
    assert!(metadata.contains("\"prog_id\": \"Excel.Sheet.12\""), "{metadata}");
    assert!(metadata.contains("\"converted\": true"), "{metadata}");

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial, "{:?}", manifest.warnings);
    assert!(
        manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "IMAGES_NOT_EXTRACTED"),
        "{:?}",
        manifest.warnings
    );
    assert!(
        !manifest.warnings.iter().any(|warning| {
            warning.code == "OBJECTS_NOT_EXTRACTED"
                || warning.code == "EMBEDDED_OBJECTS_SKIPPED"
                || warning.code == "EMBEDDED_OBJECTS_NOT_CONVERTED"
        }),
        "{:?}",
        manifest.warnings
    );
    let readme = fs::read_to_string(outcome.package_dir.join("README.md")).unwrap();
    assert!(
        readme.contains("Embedded files extracted: 1 (converted: 1)."),
        "{readme}"
    );
}

#[test]
fn rtf_headers_and_footers_are_extracted() {
    let root = TempRoot::new("rtf-header-footer");
    let output = root.output();
    let rtf = br"{\rtf1\ansi Isi utama\par{\header\pard\plain Header RTF\par}{\headerr\pard\plain Header RTF\par}{\footer\pard\plain\pard\intbl Kiri\cell Kanan\cell\row\pard Footer RTF\par}}";
    let source = root.file("berheader.rtf", rtf);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-rtf-header-footer",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert_eq!(
        content,
        "Isi utama\n\n## Header\n\nHeader RTF\n\n## Footer\n\n| Kiri | Kanan |\n| --- | --- |\n\nFooter RTF\n"
    );
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success, "{:?}", manifest.warnings);
    let readme = fs::read_to_string(outcome.package_dir.join("README.md")).unwrap();
    assert!(
        readme.contains("Headers extracted: 1, footers extracted: 1."),
        "{readme}"
    );
}

#[test]
fn real_rtf_text_boxes_are_extracted() {
    let root = TempRoot::new("real-rtf-textbox");
    let output = root.output();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("rtf_textbox.rtf");
    let source = root.file("kotak.rtf", &fs::read(fixture).unwrap());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-real-rtf-textbox",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("Isi utama dokumen."), "{content}");
    assert!(content.contains("Teks dalam kotak teks"), "{content}");
    assert!(content.contains("Baris satu kotak"), "{content}");
    assert!(content.contains("Baris dua kotak"), "{content}");
    assert_eq!(content.matches("Teks dalam kotak teks").count(), 1, "{content}");
    assert_eq!(content.matches("Baris satu kotak").count(), 1, "{content}");
    assert!(!content.contains("shapeType"), "{content}");
    assert!(!content.contains("251658240"), "{content}");
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success, "{:?}", manifest.warnings);
    let readme = fs::read_to_string(outcome.package_dir.join("README.md")).unwrap();
    assert!(readme.contains("Text boxes extracted: 2."), "{readme}");
}

#[test]
fn real_rtf_inline_formatting_is_extracted() {
    let root = TempRoot::new("real-rtf-formatting");
    let output = root.output();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("rtf_formatting.rtf");
    let source = root.file("format.rtf", &fs::read(fixture).unwrap());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-real-rtf-formatting",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert_eq!(
        content,
        "Laporan format teks\n\n**Teks tebal** biasa *teks miring* dan ~~teks coret~~.\n\n***Tebal dan miring***\n\nSelesai.\n"
    );
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success, "{:?}", manifest.warnings);
}

#[test]
fn rtf_hyperlinks_are_extracted() {
    let root = TempRoot::new("rtf-links");
    let output = root.output();
    let rtf = br#"{\rtf1\ansi Lihat {\field{\*\fldinst HYPERLINK "https://example.com/a b (c)"}{\fldrslt situs}} dan {\field{\*\fldinst {\rtlch HYPERLINK "mailto:info@example.com" }}{\fldrslt {\b email}}}.\par Halaman {\field{\*\fldinst PAGE}{\fldrslt 3}}.\par}"#;
    let source = root.file("tautan.rtf", rtf);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-rtf-links",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert_eq!(
        content,
        "Lihat [situs](https://example.com/a%20b%20%28c%29) dan [**email**](mailto:info@example.com).\n\nHalaman 3.\n"
    );
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success, "{:?}", manifest.warnings);
    let readme = fs::read_to_string(outcome.package_dir.join("README.md")).unwrap();
    assert!(readme.contains("Hyperlinks extracted: 2."), "{readme}");
}

#[test]
fn rtf_unresolved_hyperlink_keeps_text_with_warning() {
    let root = TempRoot::new("rtf-links-failed");
    let output = root.output();
    let rtf = br#"{\rtf1\ansi Buka {\field{\*\fldinst HYPERLINK \l "bagian1"}{\fldrslt bagian pertama}} dan {\field{\*\fldinst HYPERLINK "ftp://example.com/file"}{\fldrslt berkas}} sekarang.\par}"#;
    let source = root.file("gagal.rtf", rtf);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-rtf-links-failed",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert_eq!(content, "Buka bagian pertama dan berkas sekarang.\n");
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial, "{:?}", manifest.warnings);
    assert!(
        manifest.warnings.iter().any(|warning| {
            warning.code == "LINKS_NOT_EXTRACTED"
                && warning.message.contains("2 hyperlink(s)")
        }),
        "{:?}",
        manifest.warnings
    );
}

#[test]
fn real_rtf_hyperlinks_are_extracted() {
    let root = TempRoot::new("real-rtf-links");
    let output = root.output();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("rtf_links.rtf");
    let source = root.file("tautan.rtf", &fs::read(fixture).unwrap());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-real-rtf-links",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(
        content.contains(
            "Kunjungi [situs contoh](https://example.com/halaman) dan [kirim email](mailto:info@example.com)."
        ),
        "{content}"
    );
    assert!(
        content.contains(
            "Buka [tautan berspasi](https://example.com/a%20b) lalu [**tautan tebal**](https://example.com/tebal)."
        ),
        "{content}"
    );
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success, "{:?}", manifest.warnings);
    let readme = fs::read_to_string(outcome.package_dir.join("README.md")).unwrap();
    assert!(readme.contains("Hyperlinks extracted: 4."), "{readme}");
}

#[test]
fn real_rtf_headers_and_footers_are_extracted() {
    let root = TempRoot::new("real-rtf-header-footer");
    let output = root.output();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("header_footer.rtf");
    let source = root.file("header-footer.rtf", &fs::read(fixture).unwrap());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-real-rtf-header-footer",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("Isi utama dokumen."), "{content}");
    assert!(
        content.contains("## Header\n\nHeader RTF Nyata"),
        "{content}"
    );
    assert!(
        content.contains("## Footer\n\nFooter RTF Nyata"),
        "{content}"
    );
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success, "{:?}", manifest.warnings);
    let readme = fs::read_to_string(outcome.package_dir.join("README.md")).unwrap();
    assert!(
        readme.contains("Headers extracted: 1, footers extracted: 1."),
        "{readme}"
    );
}

#[test]
fn rtf_tables_become_markdown() {
    let root = TempRoot::new("rtf-table");
    let output = root.output();
    let rtf = br"{\rtf1\ansi\trowd\pard\intbl Nama\cell Nilai\cell\row\pard\intbl A\cell 1\cell\row\pard Selesai\par}";
    let source = root.file("tabel.rtf", rtf);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-rtf-table",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert_eq!(
        content,
        "| Nama | Nilai |\n| --- | --- |\n| A | 1 |\n\nSelesai\n"
    );
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success, "{:?}", manifest.warnings);
    let readme = fs::read_to_string(outcome.package_dir.join("README.md")).unwrap();
    assert!(readme.contains("Tables extracted: 1."), "{readme}");
}

#[test]
fn real_rtf_table_is_extracted() {
    let root = TempRoot::new("real-rtf-table");
    let output = root.output();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("rtf_table.rtf");
    let source = root.file("tabel.rtf", &fs::read(fixture).unwrap());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-real-rtf-table",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("Laporan tabel"), "{content}");
    assert!(
        content.contains("| Nama | Nilai |\n| --- | --- |\n| A | 10 |"),
        "{content}"
    );
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success, "{:?}", manifest.warnings);
    let readme = fs::read_to_string(outcome.package_dir.join("README.md")).unwrap();
    assert!(readme.contains("Tables extracted: 1."), "{readme}");
}

#[test]
fn rtf_extracts_list_numbering_and_labels() {
    let root = TempRoot::new("rtf-list");
    let output = root.output();
    let rtf = br#"{\rtf1\ansi
{\*\listtable{\list\listtemplateid1{\listlevel\levelnfc23\levelstartat1{\leveltext\'01\'b7;}{\levelnumbers;}}{\listlevel\levelnfc0\levelstartat3{\leveltext\'02\'01.;}{\levelnumbers\'01;}}\listid1}{\list\listtemplateid2{\listlevel\levelnfc0\levelstartat3{\leveltext\'02\'00.;}{\levelnumbers\'01;}}\listid2}}
{\*\listoverridetable{\listoverride\listid1\listoverridecount0\ls1}{\listoverride\listid2\listoverridecount0\ls2}}
\pard\ls1\ilvl0{\listtext \'B7\tab}Butir satu\par
\pard\ls1\ilvl1{\listtext 3.\tab}Sub butir\par
\pard\ls2\ilvl0 Tanpa label\par
\pard\ls2\ilvl0 Tanpa label dua\par
}"#;
    let source = root.file("daftar.rtf", rtf);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-rtf-list",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert_eq!(
        content,
        "- Butir satu\n\n  3. Sub butir\n\n3. Tanpa label\n\n4. Tanpa label dua\n"
    );
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success);
    assert!(
        manifest
            .warnings
            .iter()
            .all(|warning| warning.code != "LIST_NUMBERING_NOT_EXTRACTED")
    );
}

#[test]
fn rtf_extracts_legacy_pn_lists() {
    let root = TempRoot::new("rtf-legacy-list");
    let output = root.output();
    let rtf = br#"{\rtf1\ansi
\pard{\pntext 1.\tab}{\*\pn\pnlvlbody\pnindent0\pnstart1\pndec{\pntxta.}}Satu\par
\pard{\pntext 2.\tab}{\*\pn\pnlvlbody\pnindent0\pnstart1\pndec{\pntxta.}}Dua\par
\pard{\*\pn\pnlvlblt{\pntxtb\'B7}}Bullet\par
\pard Biasa.\par
\pard{\*\pn\pnlvlbody\pnstart3\pnucltr{\pntxta.}}Huruf\par
}"#;
    let source = root.file("lama.rtf", rtf);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-rtf-legacy-list",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert_eq!(
        content,
        "1. Satu\n\n2. Dua\n\n- Bullet\n\nBiasa.\n\nC. Huruf\n"
    );
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success, "{:?}", manifest.warnings);
    assert!(
        manifest
            .warnings
            .iter()
            .all(|warning| warning.code != "LIST_NUMBERING_NOT_EXTRACTED")
    );
}

#[test]
fn real_rtf_legacy_pn_lists_are_extracted() {
    let root = TempRoot::new("real-rtf-legacy-list");
    let output = root.output();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("rtf_legacy_list.rtf");
    let source = root.file("lama.rtf", &fs::read(fixture).unwrap());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-real-rtf-legacy-list",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert_eq!(
        content,
        "Laporan daftar lama\n\n1. Butir satu\n\n2. Butir dua\n\na. Huruf satu\n\ni. Romawi satu\n\n- Bullet satu\n\nTeks biasa.\n\nIV. Tanpa pntext\n\nV. Tanpa pntext dua\n\n- Bullet tanpa pntext\n"
    );
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success, "{:?}", manifest.warnings);
    assert!(
        manifest
            .warnings
            .iter()
            .all(|warning| warning.code != "LIST_NUMBERING_NOT_EXTRACTED")
    );
}

#[test]
fn rtf_extracts_footnotes_and_endnotes() {
    let root = TempRoot::new("rtf-notes");
    let output = root.output();
    let rtf = br#"{\rtf1\ansi
Halo{\super\chftn}{\footnote\pard\plain{\up6\chftn} Catatan kaki pertama.} dunia.\par
Penutup{\chftn}{\*\footnote\ftnalt\pard\plain Catatan akhir.}.\par
}"#;
    let source = root.file("catatan.rtf", rtf);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-rtf-notes",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert_eq!(
        content,
        "Halo[^1] dunia.\n\nPenutup[^e1].\n\n## Footnotes\n\n[^1]: Catatan kaki pertama.\n\n## Endnotes\n\n[^e1]: Catatan akhir.\n"
    );
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success);
    assert!(
        manifest
            .warnings
            .iter()
            .all(|warning| warning.code != "NOTES_NOT_EXTRACTED")
    );
}

#[test]
fn rtf_extracts_annotations_into_markdown() {
    let root = TempRoot::new("rtf-annotations");
    let output = root.output();
    let rtf = br#"{\rtf1\ansi
Halo{\atnid bz}{\atnauthor Ana}\chatn{\*\annotation{\*\atnref 42}Perlu dicek.\par Baris dua.} dunia.\par
Penutup\chatn{\*\annotation Tanpa penulis.}.\par
}"#;
    let source = root.file("berkomentar.rtf", rtf);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-rtf-annotations",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert_eq!(
        content,
        "Halo[^c1] dunia.\n\nPenutup[^c2].\n\n## Comments\n\n[^c1]: Ana: Perlu dicek. Baris dua.\n\n[^c2]: Tanpa penulis.\n"
    );
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success);
    assert!(
        manifest
            .warnings
            .iter()
            .all(|warning| warning.code != "NOTES_NOT_EXTRACTED")
    );
}

#[test]
fn rtf_annotation_date_is_written() {
    let root = TempRoot::new("rtf-annotation-date");
    let output = root.output();
    let rtf = br#"{\rtf1\ansi
Halo{\atnauthor Ana}\chatn{\*\annotation{\*\atndate 669835992}Perlu dicek.} dunia.\par
}"#;
    let source = root.file("berkomentar.rtf", rtf);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-rtf-annotation-date",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("Halo[^c1] dunia."), "{content}");
    assert!(
        content.contains("## Comments\n\n[^c1]: Ana (2026-12-28T11:24:00): Perlu dicek."),
        "{content}"
    );
}

#[test]
fn real_rtf_comment_dates_are_extracted() {
    let root = TempRoot::new("real-rtf-comments");
    let output = root.output();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("rtf_comments.rtf");
    let source = root.file("komentar.rtf", &fs::read(fixture).unwrap());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-real-rtf-comments",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(
        content.contains("[^c1]: Ana (2026-12-28T11:24:00): Perlu dicek ulang"),
        "{content}"
    );
    assert!(
        content.contains("[^c2]: Budi (2026-12-28T11:24:00): Komentar kedua"),
        "{content}"
    );
}

fn real_png() -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, 1, 1);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[255, 0, 0, 255]).unwrap();
        writer.finish().unwrap();
    }
    out
}

#[test]
fn rtf_extracts_png_images() {
    let root = TempRoot::new("rtf-images");
    let output = root.output();
    let png = real_png();
    let hex: String = png.iter().map(|byte| format!("{byte:02x}")).collect();
    let bytes = format!("{{\\rtf1\\ansi Halo\\par{{\\pict\\pngblip {hex}}}\\par}}");
    let source = root.file("bergambar.rtf", bytes.as_bytes());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-rtf-images",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("Halo"), "{content}");
    assert!(
        content.contains("![image](images/image_1.png)"),
        "{content}"
    );
    assert_eq!(
        fs::read(outcome.package_dir.join("images/image_1.png")).unwrap(),
        png
    );
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success);
    assert!(
        manifest
            .artifacts
            .iter()
            .any(|artifact| artifact.kind == "image" && artifact.path == "images/image_1.png")
    );
}

fn odt_with_image(href: &str, include_part: bool) -> Vec<u8> {
    let content = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
  xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
  xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0"
  xmlns:xlink="http://www.w3.org/1999/xlink">
<office:body><office:text>
  <text:p>Halo</text:p>
  <text:p><draw:frame><draw:image xlink:href="{href}" draw:name="grafik"/></draw:frame></text:p>
</office:text></office:body>
</office:document-content>"#
    );

    let mut parts: Vec<(&str, &[u8])> = vec![
        ("mimetype", b"application/vnd.oasis.opendocument.text"),
        ("content.xml", content.as_bytes()),
    ];
    if include_part {
        parts.push(("Pictures/grafik.bin", b"raw-media"));
    }
    package_bytes(&parts)
}

#[test]
fn odt_ordered_list_numbering_is_kept() {
    let root = TempRoot::new("odt-ordered");
    let output = root.output();
    let content = r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
  xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
  xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0">
<office:automatic-styles>
  <text:list-style style:name="L1">
    <text:list-level-style-number text:level="1" style:num-format="1"/>
  </text:list-style>
</office:automatic-styles>
<office:body><office:text>
  <text:list text:style-name="L1" text:start-value="3">
    <text:list-item><text:p>Satu</text:p></text:list-item>
    <text:list-item><text:p>Dua</text:p></text:list-item>
  </text:list>
</office:text></office:body>
</office:document-content>"#;

    let bytes = package_bytes(&[
        (
            "mimetype",
            b"application/vnd.oasis.opendocument.text",
        ),
        ("content.xml", content.as_bytes()),
    ]);
    let source = root.file("angka.odt", &bytes);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-odt-ordered",
    ))
    .unwrap();

    let markdown = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert_eq!(markdown, "3. Satu\n\n4. Dua\n");
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success);
    assert!(
        manifest
            .warnings
            .iter()
            .all(|warning| warning.code != "LIST_NUMBERING_NOT_EXTRACTED")
    );
}

#[test]
fn odt_ordered_list_alpha_and_roman_formats_are_kept() {
    let root = TempRoot::new("odt-list-formats");
    let output = root.output();
    let content = r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
  xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
  xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0">
<office:automatic-styles>
  <text:list-style style:name="La">
    <text:list-level-style-number text:level="1" style:num-format="a"/>
  </text:list-style>
  <text:list-style style:name="LA">
    <text:list-level-style-number text:level="1" style:num-format="A"/>
  </text:list-style>
  <text:list-style style:name="Li">
    <text:list-level-style-number text:level="1" style:num-format="i"/>
  </text:list-style>
  <text:list-style style:name="LI">
    <text:list-level-style-number text:level="1" style:num-format="I"/>
  </text:list-style>
</office:automatic-styles>
<office:body><office:text>
  <text:list text:style-name="La">
    <text:list-item><text:p>Satu</text:p></text:list-item>
    <text:list-item><text:p>Dua</text:p></text:list-item>
  </text:list>
  <text:list text:style-name="LA">
    <text:list-item><text:p>Satu</text:p></text:list-item>
    <text:list-item><text:p>Dua</text:p></text:list-item>
  </text:list>
  <text:list text:style-name="Li">
    <text:list-item><text:p>Satu</text:p></text:list-item>
    <text:list-item><text:p>Dua</text:p></text:list-item>
  </text:list>
  <text:list text:style-name="LI">
    <text:list-item><text:p>Satu</text:p></text:list-item>
    <text:list-item><text:p>Dua</text:p></text:list-item>
  </text:list>
</office:text></office:body>
</office:document-content>"#;
    let bytes = package_bytes(&[
        (
            "mimetype",
            b"application/vnd.oasis.opendocument.text",
        ),
        ("content.xml", content.as_bytes()),
    ]);
    let source = root.file("format.odt", &bytes);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-odt-list-formats",
    ))
    .unwrap();

    let markdown = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert_eq!(
        markdown,
        "a. Satu\n\nb. Dua\n\nA. Satu\n\nB. Dua\n\ni. Satu\n\nii. Dua\n\nI. Satu\n\nII. Dua\n"
    );
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success, "{:?}", manifest.warnings);
    assert!(
        manifest
            .warnings
            .iter()
            .all(|warning| warning.code != "LIST_FORMAT_SIMPLIFIED")
    );
}

#[test]
fn odt_ordered_list_prefix_and_suffix_are_kept() {
    let root = TempRoot::new("odt-list-prefix");
    let output = root.output();
    let content = r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
  xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
  xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0">
<office:automatic-styles>
  <text:list-style style:name="L1">
    <text:list-level-style-number text:level="1" style:num-format="1" style:num-prefix="Bab " style:num-suffix=")"/>
  </text:list-style>
  <text:list-style style:name="L2">
    <text:list-level-style-number text:level="1" style:num-format="a" style:num-prefix="(" style:num-suffix=")"/>
  </text:list-style>
  <text:list-style style:name="L3">
    <text:list-level-style-number text:level="1" style:num-format="1" style:num-suffix=""/>
  </text:list-style>
</office:automatic-styles>
<office:body><office:text>
  <text:list text:style-name="L1">
    <text:list-item><text:p>Satu</text:p></text:list-item>
    <text:list-item><text:p>Dua</text:p></text:list-item>
  </text:list>
  <text:list text:style-name="L2">
    <text:list-item><text:p>Satu</text:p></text:list-item>
    <text:list-item><text:p>Dua</text:p></text:list-item>
  </text:list>
  <text:list text:style-name="L3">
    <text:list-item><text:p>Satu</text:p></text:list-item>
    <text:list-item><text:p>Dua</text:p></text:list-item>
  </text:list>
</office:text></office:body>
</office:document-content>"#;
    let bytes = package_bytes(&[
        (
            "mimetype",
            b"application/vnd.oasis.opendocument.text",
        ),
        ("content.xml", content.as_bytes()),
    ]);
    let source = root.file("prefix.odt", &bytes);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-odt-list-prefix",
    ))
    .unwrap();

    let markdown = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert_eq!(
        markdown,
        "Bab 1) Satu\n\nBab 2) Dua\n\n(a) Satu\n\n(b) Dua\n\n1 Satu\n\n2 Dua\n"
    );
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success, "{:?}", manifest.warnings);
}

#[test]
fn real_odt_list_prefix_and_suffix_are_kept() {
    let root = TempRoot::new("real-odt-list-prefix");
    let output = root.output();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("odt_list_prefix.odt");
    let source = root.file("prefix.odt", &fs::read(fixture).unwrap());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-real-odt-list-prefix",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert_eq!(
        content,
        "Bab 1) satu\n\nBab 2) dua\n\n(a) satu\n\n(b) dua\n\n1 satu\n\n2 dua\n"
    );
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success, "{:?}", manifest.warnings);
}

#[test]
fn odt_unsupported_list_format_falls_back_with_warning() {
    let root = TempRoot::new("odt-list-format-fallback");
    let output = root.output();
    let content = r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
  xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
  xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0">
<office:automatic-styles>
  <text:list-style style:name="L1">
    <text:list-level-style-number text:level="1" style:num-format="01"/>
  </text:list-style>
</office:automatic-styles>
<office:body><office:text>
  <text:list text:style-name="L1">
    <text:list-item><text:p>Satu</text:p></text:list-item>
  </text:list>
</office:text></office:body>
</office:document-content>"#;
    let bytes = package_bytes(&[
        (
            "mimetype",
            b"application/vnd.oasis.opendocument.text",
        ),
        ("content.xml", content.as_bytes()),
    ]);
    let source = root.file("fallback.odt", &bytes);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-odt-list-format-fallback",
    ))
    .unwrap();

    let markdown = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert_eq!(markdown, "1. Satu\n");
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial, "{:?}", manifest.warnings);
    assert!(
        manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "LIST_FORMAT_SIMPLIFIED")
    );
}

#[test]
fn real_odt_list_formats_are_kept() {
    let root = TempRoot::new("real-odt-list-formats");
    let output = root.output();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("odt_list_formats.odt");
    let source = root.file("format.odt", &fs::read(fixture).unwrap());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-real-odt-list-formats",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert_eq!(
        content,
        "# Format daftar\n\na. satu\n\nb. dua\n\nA. satu\n\nB. dua\n\ni. satu\n\nii. dua\n\nI. satu\n\nII. dua\n"
    );
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success, "{:?}", manifest.warnings);
}

fn odt_with_emphasis() -> Vec<u8> {
    let content = r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
  xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
  xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0"
  xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0">
<office:automatic-styles>
  <style:style style:name="T1" style:family="text"><style:text-properties fo:font-weight="bold"/></style:style>
  <style:style style:name="T2" style:family="text"><style:text-properties fo:font-style="italic"/></style:style>
  <style:style style:name="T3" style:family="text" style:parent-style-name="T1"><style:text-properties style:text-line-through-style="solid"/></style:style>
</office:automatic-styles>
<office:body><office:text>
  <text:p>Halo <text:span text:style-name="T1">tebal</text:span> dan <text:span text:style-name="T2">miring</text:span> serta <text:span text:style-name="T3">coret</text:span>.</text:p>
  <text:p><text:span text:style-name="T1">tebal <text:span text:style-name="T2">miring</text:span></text:span></text:p>
</office:text></office:body>
</office:document-content>"#;
    package_bytes(&[
        (
            "mimetype",
            b"application/vnd.oasis.opendocument.text",
        ),
        ("content.xml", content.as_bytes()),
    ])
}

#[test]
fn odt_extracts_inline_emphasis() {
    let root = TempRoot::new("odt-emphasis");
    let output = root.output();
    let source = root.file("format.odt", &odt_with_emphasis());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-odt-emphasis",
    ))
    .unwrap();

    let markdown = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert_eq!(
        markdown,
        "Halo **tebal** dan *miring* serta ~~**coret**~~.\n\n**tebal *miring***\n"
    );
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success, "{:?}", manifest.warnings);
}

#[test]
fn real_odt_inline_formatting_is_extracted() {
    let root = TempRoot::new("real-odt-formatting");
    let output = root.output();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("odt_formatting.odt");
    let source = root.file("format.odt", &fs::read(fixture).unwrap());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-real-odt-formatting",
    ))
    .unwrap();

    let markdown = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert_eq!(
        markdown,
        "Laporan format teks\n\n**Teks tebal** biasa *teks miring* dan ~~teks coret~~.\n\n***Tebal dan miring***\n\nSelesai.\n"
    );
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success, "{:?}", manifest.warnings);
}

#[test]
fn real_odt_embedded_objects_are_extracted() {
    let root = TempRoot::new("real-odt-embedded");
    let output = root.output();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("odt_embedded_objects.odt");
    let source = root.file("objek.odt", &fs::read(fixture).unwrap());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-real-odt-embedded",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("Laporan dengan objek tertanam"), "{content}");
    assert!(content.contains("Isi utama dokumen."), "{content}");
    assert!(
        content.contains("Embedded file: Object 1.xml ([converted](embedded/1/tables/Data.csv), [original](embeddings/Object%201.xml))"),
        "{content}"
    );
    assert!(
        content.contains("Embedded file: Obj101 ([converted](embedded/2/content.md), [original](embeddings/Obj101))"),
        "{content}"
    );
    let table = fs::read_to_string(outcome.package_dir.join("embedded/1/tables/Data.csv")).unwrap();
    assert!(table.contains("Kode,Nilai"), "{table}");
    assert!(table.contains("A,10"), "{table}");
    assert!(table.contains("B,20"), "{table}");
    let pdf = fs::read_to_string(outcome.package_dir.join("embedded/2/content.md")).unwrap();
    assert!(pdf.contains("Laporan PDF tertanam"), "{pdf}");
    assert!(pdf.contains("Isi PDF dari LibreOffice."), "{pdf}");
    assert!(outcome.package_dir.join("embeddings/Object 1.xml").is_file());
    assert!(outcome.package_dir.join("embeddings/Obj101").is_file());

    let manifest = read_manifest(&outcome.package_dir);
    assert!(
        !manifest
            .warnings
            .iter()
            .any(|warning| warning.code.starts_with("EMBEDDED_OBJECTS_")),
        "{:?}",
        manifest.warnings
    );
    let embeddings = fs::read_to_string(outcome.package_dir.join("metadata/embeddings.json")).unwrap();
    assert!(embeddings.contains("\"count\": 2"), "{embeddings}");
    assert!(embeddings.contains("\"converted\": 2"), "{embeddings}");
}

#[test]
fn odt_extracts_footnotes_and_endnotes() {
    let root = TempRoot::new("odt-notes");
    let output = root.output();
    let content = r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
  xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">
<office:body><office:text>
  <text:p>Halo<text:note text:note-class="footnote" text:id="ftn1"><text:note-citation>1</text:note-citation><text:note-body><text:p>Catatan kaki pertama.</text:p></text:note-body></text:note> dunia.</text:p>
  <text:p>Penutup<text:note text:note-class="endnote" text:id="edn1"><text:note-citation>i</text:note-citation><text:note-body><text:p>Catatan akhir.</text:p></text:note-body></text:note>.</text:p>
</office:text></office:body>
</office:document-content>"#;
    let bytes = package_bytes(&[
        (
            "mimetype",
            b"application/vnd.oasis.opendocument.text",
        ),
        ("content.xml", content.as_bytes()),
    ]);
    let source = root.file("catatan.odt", &bytes);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-odt-notes",
    ))
    .unwrap();

    let markdown = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(markdown.contains("Halo[^1] dunia."), "{markdown}");
    assert!(markdown.contains("Penutup[^e1]."), "{markdown}");
    assert!(markdown.contains("## Footnotes\n\n[^1]: Catatan kaki pertama."), "{markdown}");
    assert!(markdown.contains("## Endnotes\n\n[^e1]: Catatan akhir."), "{markdown}");
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success);
    assert!(
        manifest
            .warnings
            .iter()
            .all(|warning| warning.code != "NOTES_NOT_EXTRACTED")
    );
}

#[test]
fn odt_extracts_annotations_into_markdown() {
    let root = TempRoot::new("odt-annotations");
    let output = root.output();
    let content = r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
  xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
  xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"
  xmlns:dc="http://purl.org/dc/elements/1.1/"
  xmlns:loext="urn:org:documentfoundation:names:experimental:office:xmlns:loext:1.0">
<office:body><office:text>
  <text:p>Halo <text:span>dunia<office:annotation office:name="c1"><dc:creator>Ana</dc:creator><dc:date>2026-12-16T08:00:00</dc:date><text:p>Perlu <text:span>dicek</text:span>.</text:p><text:p>Baris dua.</text:p></office:annotation></text:span> dan <office:annotation office:name="c2"><dc:creator>Budi</dc:creator><text:p>Komentar kedua</text:p><text:list><text:list-item><text:p>Butir satu</text:p></text:list-item><text:list-item><text:p>Butir dua</text:p></text:list-item></text:list></office:annotation>selesai.</text:p>
  <text:p>Teks <office:annotation office:name="c3"><text:p>Komentar rentang</text:p></office:annotation>dianotasi<office:annotation-end office:name="c3"/> selesai.</text:p>
  <table:table><table:table-row><table:table-cell><office:annotation office:name="c4" loext:resolved="true"><dc:creator>Citra</dc:creator><text:p>Komentar sel</text:p></office:annotation><text:p>Nilai sel</text:p></table:table-cell></table:table-row></table:table>
</office:text></office:body>
</office:document-content>"#;
    let bytes = package_bytes(&[
        (
            "mimetype",
            b"application/vnd.oasis.opendocument.text",
        ),
        ("content.xml", content.as_bytes()),
    ]);
    let source = root.file("berkomentar.odt", &bytes);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-odt-annotations",
    ))
    .unwrap();

    let markdown = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert_eq!(
        markdown,
        "Halo dunia[^c1] dan [^c2]selesai.\n\nTeks [^c3]dianotasi selesai.\n\n| [^c4] Nilai sel |\n| --- |\n\n## Comments\n\n[^c1]: Ana (2026-12-16T08:00:00): Perlu dicek. Baris dua.\n\n[^c2]: Budi: Komentar kedua Butir satu Butir dua\n\n[^c3]: Komentar rentang\n\n[^c4]: Citra [resolved]: Komentar sel\n"
    );
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success);
    assert!(
        manifest
            .warnings
            .iter()
            .all(|warning| warning.code != "ANNOTATIONS_NOT_EXTRACTED")
    );
}

#[test]
fn real_odt_comment_dates_are_extracted() {
    let root = TempRoot::new("real-odt-comments");
    let output = root.output();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("odt_comments.odt");
    let source = root.file("komentar.odt", &fs::read(fixture).unwrap());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-real-odt-comments",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(
        content.contains("[^c1]: Ana (2026-12-28T11:24:00): Perlu dicek ulang"),
        "{content}"
    );
    assert!(
        content.contains("[^c2]: Budi (2026-12-28T11:24:00): Komentar kedua"),
        "{content}"
    );
}

#[test]
fn odt_unsupported_media_is_not_reported_as_missing() {
    let root = TempRoot::new("odt-media");
    let output = root.output();
    let source = root.file("media.odt", &odt_with_image("Pictures/grafik.bin", true));

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-odt-media",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(!content.contains("!["), "{content}");
    let manifest = read_manifest(&outcome.package_dir);
    let codes: Vec<&str> = manifest
        .warnings
        .iter()
        .map(|warning| warning.code.as_str())
        .collect();
    assert_eq!(codes, ["MEDIA_TYPE_SKIPPED"]);
}

#[test]
fn odt_missing_image_is_reported_once() {
    let root = TempRoot::new("odt-missing");
    let output = root.output();
    let source = root.file("missing.odt", &odt_with_image("Pictures/gone.png", false));

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-odt-missing",
    ))
    .unwrap();

    let manifest = read_manifest(&outcome.package_dir);
    let codes: Vec<&str> = manifest
        .warnings
        .iter()
        .map(|warning| warning.code.as_str())
        .collect();
    assert_eq!(codes, ["IMAGE_NOT_EXTRACTED"]);
}

#[test]
fn odt_merged_table_cells_are_flattened_with_warning() {
    let root = TempRoot::new("odt-merged");
    let output = root.output();
    let content = r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
  xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
  xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0">
<office:body><office:text>
  <table:table>
    <table:table-row>
      <table:table-cell table:number-columns-spanned="2"><text:p>Gabungan</text:p></table:table-cell>
      <table:covered-table-cell/>
      <table:table-cell><text:p>Kanan</text:p></table:table-cell>
    </table:table-row>
    <table:table-row>
      <table:table-cell table:number-rows-spanned="2"><text:p>Kiri</text:p></table:table-cell>
      <table:table-cell><text:p>Tengah</text:p></table:table-cell>
      <table:table-cell><text:p>Kanan 2</text:p></table:table-cell>
    </table:table-row>
    <table:table-row>
      <table:covered-table-cell/>
      <table:table-cell><text:p>Bawah</text:p></table:table-cell>
      <table:table-cell><text:p>Kanan 3</text:p></table:table-cell>
    </table:table-row>
  </table:table>
</office:text></office:body>
</office:document-content>"#;
    let bytes = package_bytes(&[
        (
            "mimetype",
            b"application/vnd.oasis.opendocument.text",
        ),
        ("content.xml", content.as_bytes()),
    ]);
    let source = root.file("gabungan.odt", &bytes);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-odt-merged",
    ))
    .unwrap();

    let markdown = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert_eq!(
        markdown,
        "| Gabungan |  | Kanan |\n| --- | --- | --- |\n| Kiri | Tengah | Kanan 2 |\n|  | Bawah | Kanan 3 |\n"
    );
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial);
    assert!(
        manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "MERGED_CELLS_FLATTENED"),
        "{:?}",
        manifest.warnings
    );
}

#[test]
fn real_odt_merged_table_cells_are_flattened() {
    let root = TempRoot::new("real-odt-merged");
    let output = root.output();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("odt_merged_cells.odt");
    let source = root.file("gabungan.odt", &fs::read(fixture).unwrap());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-real-odt-merged",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("# Laporan tabel gabungan"), "{content}");
    assert!(
        content.contains("| Gabungan Kolom |  | Kanan |\n| --- | --- | --- |"),
        "{content}"
    );
    assert!(
        content.contains("| Gabungan Baris | Tengah | Kanan 2 |\n|  | Bawah | Kanan 3 |"),
        "{content}"
    );
    assert!(content.contains("Selesai."), "{content}");
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial, "{:?}", manifest.warnings);
    assert!(
        manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "MERGED_CELLS_FLATTENED"),
        "{:?}",
        manifest.warnings
    );
}

#[test]
fn odt_table_row_containers_are_extracted() {
    let root = TempRoot::new("odt-row-containers");
    let output = root.output();
    let content = r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
  xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
  xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0">
<office:body><office:text>
  <table:table>
    <table:table-header-rows>
      <table:table-row>
        <table:table-cell><text:p>Nama</text:p></table:table-cell>
        <table:table-cell><text:p>Nilai</text:p></table:table-cell>
      </table:table-row>
    </table:table-header-rows>
    <table:table-row>
      <table:table-cell><text:p>Alpha</text:p></table:table-cell>
      <table:table-cell><text:p>1</text:p></table:table-cell>
    </table:table-row>
    <table:table-rows>
      <table:table-row>
        <table:table-cell><text:p>Beta</text:p></table:table-cell>
        <table:table-cell><text:p>2</text:p></table:table-cell>
      </table:table-row>
    </table:table-rows>
    <table:table-footer-rows>
      <table:table-row>
        <table:table-cell><text:p>Total</text:p></table:table-cell>
        <table:table-cell><text:p>3</text:p></table:table-cell>
      </table:table-row>
    </table:table-footer-rows>
  </table:table>
</office:text></office:body>
</office:document-content>"#;
    let bytes = package_bytes(&[
        (
            "mimetype",
            b"application/vnd.oasis.opendocument.text",
        ),
        ("content.xml", content.as_bytes()),
    ]);
    let source = root.file("baris.odt", &bytes);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-odt-row-containers",
    ))
    .unwrap();

    let markdown = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert_eq!(
        markdown,
        "| Nama | Nilai |\n| --- | --- |\n| Alpha | 1 |\n| Beta | 2 |\n| Total | 3 |\n"
    );
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success, "{:?}", manifest.warnings);
}

#[test]
fn real_odt_table_header_rows_are_extracted() {
    let root = TempRoot::new("real-odt-table-rows");
    let output = root.output();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("odt_table_rows.odt");
    let source = root.file("baris.odt", &fs::read(fixture).unwrap());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-real-odt-table-rows",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("# Laporan tabel berjudul"), "{content}");
    assert!(
        content.contains("| Nama | Nilai | Keterangan |\n| --- | --- | --- |\n| Alpha | 1 | OK |\n| Beta | 2 | OK |"),
        "{content}"
    );
    assert!(content.contains("Selesai."), "{content}");
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success, "{:?}", manifest.warnings);
}

#[test]
fn odt_nested_table_is_flattened_into_the_cell() {
    let root = TempRoot::new("odt-nested-table");
    let output = root.output();
    let content = r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
  xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
  xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0">
<office:body><office:text>
  <table:table>
    <table:table-row>
      <table:table-cell><text:p>Kelompok</text:p></table:table-cell>
      <table:table-cell><text:p>Total</text:p></table:table-cell>
    </table:table-row>
    <table:table-row>
      <table:table-cell>
        <text:p>Rincian</text:p>
        <table:table>
          <table:table-row>
            <table:table-cell><text:p>Komponen</text:p></table:table-cell>
            <table:table-cell><text:p>Nilai</text:p></table:table-cell>
          </table:table-row>
          <table:table-row>
            <table:table-cell><text:p>A</text:p></table:table-cell>
            <table:table-cell><text:p>10</text:p></table:table-cell>
          </table:table-row>
        </table:table>
        <text:p>Selesai</text:p>
      </table:table-cell>
      <table:table-cell><text:p>10</text:p></table:table-cell>
    </table:table-row>
  </table:table>
</office:text></office:body>
</office:document-content>"#;
    let bytes = package_bytes(&[
        (
            "mimetype",
            b"application/vnd.oasis.opendocument.text",
        ),
        ("content.xml", content.as_bytes()),
    ]);
    let source = root.file("bersarang.odt", &bytes);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-odt-nested-table",
    ))
    .unwrap();

    let markdown = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert_eq!(
        markdown,
        "| Kelompok | Total |\n| --- | --- |\n| Rincian<br>Komponen \\| Nilai<br>A \\| 10<br>Selesai | 10 |\n"
    );
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial, "{:?}", manifest.warnings);
    assert!(
        manifest.warnings.iter().any(|warning| {
            warning.code == "NESTED_TABLE_FLATTENED"
                && warning.message.contains("1 nested table(s)")
        }),
        "{:?}",
        manifest.warnings
    );
}

#[test]
fn real_odt_nested_table_is_flattened() {
    let root = TempRoot::new("real-odt-nested-table");
    let output = root.output();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("odt_nested_table.odt");
    let source = root.file("bersarang.odt", &fs::read(fixture).unwrap());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-real-odt-nested-table",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("# Laporan tabel bersarang"), "{content}");
    assert!(
        content.contains("Rincian<br>Komponen \\| Nilai<br>A \\| 10<br>Selesai"),
        "{content}"
    );
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial, "{:?}", manifest.warnings);
    assert!(
        manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "NESTED_TABLE_FLATTENED"),
        "{:?}",
        manifest.warnings
    );
}

#[test]
fn broken_rtf_and_odt_leave_no_package() {
    let root = TempRoot::new("broken");
    let output = root.output();

    let plain = root.file("plain.rtf", b"just text");
    assert!(matches!(
        convert(&ConvertRequest::new(
            plain.as_path(),
            output.as_path(),
            "task-rtf-bad"
        )),
        Err(ConvertError::InvalidRtf { .. })
    ));

    let empty = package_bytes(&[("mimetype", b"application/vnd.oasis.opendocument.text")]);
    let odt = root.file("empty.odt", &empty);
    assert!(matches!(
        convert(&ConvertRequest::new(
            odt.as_path(),
            output.as_path(),
            "task-odt-bad"
        )),
        Err(ConvertError::InvalidOdt { .. })
    ));

    let sheet = package_bytes(&[
        (
            "mimetype",
            b"application/vnd.oasis.opendocument.spreadsheet",
        ),
        ("content.xml", b"<office:document-content/>"),
    ]);
    let wrong = root.file("sheet.odt", &sheet);
    assert!(matches!(
        convert(&ConvertRequest::new(
            wrong.as_path(),
            output.as_path(),
            "task-odt-sheet"
        )),
        Err(ConvertError::InvalidOdt { .. })
    ));

    assert_eq!(fs::read_dir(&output).unwrap().count(), 0);
}
