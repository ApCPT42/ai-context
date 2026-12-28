use std::fs;
use std::io::{Cursor, Write};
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
            "fc4llm-doc-test-{}-{tag}-{nanos}-{unique}",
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

fn real_fixture(name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name);
    fs::read(&path).unwrap_or_else(|error| panic!("could not read {}: {error}", path.display()))
}

fn docx() -> Vec<u8> {
    let document = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
<w:body>
  <w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Laporan</w:t></w:r></w:p>
  <w:p><w:r><w:rPr><w:b/></w:rPr><w:t>Tebal</w:t></w:r><w:r><w:t xml:space="preserve"> biasa</w:t></w:r></w:p>
  <w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>Butir satu</w:t></w:r></w:p>
  <w:tbl>
    <w:tr><w:tc><w:p><w:r><w:t>Nama</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>Nilai</w:t></w:r></w:p></w:tc></w:tr>
    <w:tr><w:tc><w:p><w:r><w:t>A</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>1</w:t></w:r></w:p></w:tc></w:tr>
  </w:tbl>
  <w:p><w:r><w:drawing><wp:inline xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"><wp:docPr id="1" name="Gambar" descr="grafik"/><a:graphic><a:graphicData><a:blip r:embed="rIdImg"/></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>
</w:body>
</w:document>"#;
    let rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rIdImg" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/grafik.png"/>
</Relationships>"#;
    let styles = r#"<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:style w:type="paragraph" w:styleId="Heading1"><w:name w:val="heading 1"/></w:style>
</w:styles>"#;
    let numbering = r#"<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:numFmt w:val="bullet"/></w:lvl></w:abstractNum>
<w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>
</w:numbering>"#;

    package_bytes(&[
        ("word/document.xml", document.as_bytes()),
        ("word/_rels/document.xml.rels", rels.as_bytes()),
        ("word/styles.xml", styles.as_bytes()),
        ("word/numbering.xml", numbering.as_bytes()),
        ("word/media/grafik.png", png()),
    ])
}

fn docx_with_notes() -> Vec<u8> {
    let document = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:body><w:p><w:r><w:t>Halo</w:t><w:footnoteReference w:id="1"/><w:endnoteReference w:id="2"/></w:r></w:p></w:body>
</w:document>"#;
    let footnotes = r#"<w:footnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:footnote w:id="1"><w:p><w:r><w:t>Catatan kaki</w:t></w:r></w:p></w:footnote>
</w:footnotes>"#;
    let endnotes = r#"<w:endnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:endnote w:id="2"><w:p><w:r><w:t>Catatan akhir</w:t></w:r></w:p></w:endnote>
</w:endnotes>"#;

    package_bytes(&[
        ("word/document.xml", document.as_bytes()),
        ("word/footnotes.xml", footnotes.as_bytes()),
        ("word/endnotes.xml", endnotes.as_bytes()),
    ])
}

fn docx_with_unreferenced_note() -> Vec<u8> {
    let document = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:body><w:p><w:r><w:t>Halo</w:t></w:r></w:p></w:body>
</w:document>"#;
    let footnotes = r#"<w:footnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:footnote w:id="1"><w:p><w:r><w:t>Tanpa rujukan</w:t></w:r></w:p></w:footnote>
</w:footnotes>"#;

    package_bytes(&[
        ("word/document.xml", document.as_bytes()),
        ("word/footnotes.xml", footnotes.as_bytes()),
    ])
}

fn docx_with_comments() -> Vec<u8> {
    let document = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:body><w:p><w:r><w:t xml:space="preserve">Halo </w:t></w:r><w:commentRangeStart w:id="1"/><w:r><w:t>dunia</w:t></w:r><w:commentRangeEnd w:id="1"/><w:r><w:commentReference w:id="1"/></w:r></w:p></w:body>
</w:document>"#;
    let comments = r#"<w:comments xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:comment w:id="1" w:author="Ana" w:date="2026-12-15T09:00:00Z">
  <w:p><w:r><w:t>Perlu dicek</w:t></w:r></w:p>
</w:comment>
</w:comments>"#;

    package_bytes(&[
        ("word/document.xml", document.as_bytes()),
        ("word/comments.xml", comments.as_bytes()),
    ])
}

fn docx_with_resolved_comment() -> Vec<u8> {
    let document = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:body><w:p><w:r><w:t xml:space="preserve">Halo </w:t></w:r><w:commentRangeStart w:id="5"/><w:r><w:t>dunia</w:t></w:r><w:commentRangeEnd w:id="5"/><w:r><w:commentReference w:id="5"/></w:r></w:p></w:body>
</w:document>"#;
    let comments = r#"<w:comments xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml">
<w:comment w:id="5" w:author="Ana" w:date="2026-12-15T09:00:00Z"><w:p w14:paraId="1A2B3C4D"><w:r><w:t>Sudah beres</w:t></w:r></w:p></w:comment>
</w:comments>"#;
    let extended = r#"<w15:commentsEx xmlns:w15="http://schemas.microsoft.com/office/word/2012/wordml">
<w15:commentEx w15:paraId="1a2b3c4d" w15:done="1"/>
</w15:commentsEx>"#;

    package_bytes(&[
        ("word/document.xml", document.as_bytes()),
        ("word/comments.xml", comments.as_bytes()),
        ("word/commentsExtended.xml", extended.as_bytes()),
    ])
}

fn docx_with_unreferenced_comment() -> Vec<u8> {
    let document = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:body><w:p><w:r><w:t>Halo</w:t></w:r></w:p></w:body>
</w:document>"#;
    let comments = r#"<w:comments xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:comment w:id="1" w:author="Ana"><w:p><w:r><w:t>Tanpa rujukan</w:t></w:r></w:p></w:comment>
</w:comments>"#;

    package_bytes(&[
        ("word/document.xml", document.as_bytes()),
        ("word/comments.xml", comments.as_bytes()),
    ])
}

fn docx_with_empty_notes() -> Vec<u8> {
    let document = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:body><w:p><w:r><w:t>Halo</w:t></w:r></w:p></w:body>
</w:document>"#;
    let footnotes = r#"<w:footnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:footnote w:id="-1"><w:p><w:r><w:separator/></w:r></w:p></w:footnote>
<w:footnote w:id="0"><w:p><w:r><w:continuationSeparator/></w:r></w:p></w:footnote>
</w:footnotes>"#;

    package_bytes(&[
        ("word/document.xml", document.as_bytes()),
        ("word/footnotes.xml", footnotes.as_bytes()),
    ])
}

fn docx_with_style_numbering() -> Vec<u8> {
    let document = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:body>
  <w:p><w:pPr><w:pStyle w:val="ListBullet"/></w:pPr><w:r><w:t>Butir gaya</w:t></w:r></w:p>
</w:body>
</w:document>"#;
    let styles = r#"<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:style w:type="paragraph" w:styleId="ListBullet">
  <w:name w:val="List Bullet"/>
  <w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr>
</w:style>
</w:styles>"#;
    let numbering = r#"<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:numFmt w:val="bullet"/></w:lvl></w:abstractNum>
<w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>
</w:numbering>"#;

    package_bytes(&[
        ("word/document.xml", document.as_bytes()),
        ("word/styles.xml", styles.as_bytes()),
        ("word/numbering.xml", numbering.as_bytes()),
    ])
}

fn docx_with_list_format() -> Vec<u8> {
    let document = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:body>
  <w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>Huruf satu</w:t></w:r></w:p>
  <w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>Huruf dua</w:t></w:r></w:p>
  <w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="2"/></w:numPr></w:pPr><w:r><w:t>Romawi satu</w:t></w:r></w:p>
  <w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="2"/></w:numPr></w:pPr><w:r><w:t>Romawi dua</w:t></w:r></w:p>
  <w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="3"/></w:numPr></w:pPr><w:r><w:t>Induk</w:t></w:r></w:p>
  <w:p><w:pPr><w:numPr><w:ilvl w:val="1"/><w:numId w:val="3"/></w:numPr></w:pPr><w:r><w:t>Anak satu</w:t></w:r></w:p>
  <w:p><w:pPr><w:numPr><w:ilvl w:val="1"/><w:numId w:val="3"/></w:numPr></w:pPr><w:r><w:t>Anak dua</w:t></w:r></w:p>
  <w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="4"/></w:numPr></w:pPr><w:r><w:t>Huruf besar</w:t></w:r></w:p>
  <w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="5"/></w:numPr></w:pPr><w:r><w:t>Nomor ordinal</w:t></w:r></w:p>
</w:body>
</w:document>"#;
    let numbering = r#"<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:abstractNum w:abstractNumId="0">
  <w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="lowerLetter"/><w:lvlText w:val="Bab %1)"/></w:lvl>
</w:abstractNum>
<w:abstractNum w:abstractNumId="1">
  <w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="upperRoman"/><w:lvlText w:val="%1."/></w:lvl>
</w:abstractNum>
<w:abstractNum w:abstractNumId="2">
  <w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1)"/></w:lvl>
  <w:lvl w:ilvl="1"><w:start w:val="1"/><w:numFmt w:val="lowerLetter"/><w:lvlText w:val="%1.%2."/></w:lvl>
</w:abstractNum>
<w:abstractNum w:abstractNumId="3">
  <w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="upperRoman"/><w:lvlText w:val="%1."/></w:lvl>
</w:abstractNum>
<w:abstractNum w:abstractNumId="4">
  <w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="ordinal"/><w:lvlText w:val="%1."/></w:lvl>
</w:abstractNum>
<w:num w:numId="1"><w:abstractNumId w:val="0"/><w:lvlOverride w:ilvl="0"><w:startOverride w:val="3"/></w:lvlOverride></w:num>
<w:num w:numId="2"><w:abstractNumId w:val="1"/></w:num>
<w:num w:numId="3"><w:abstractNumId w:val="2"/></w:num>
<w:num w:numId="4"><w:abstractNumId w:val="3"/></w:num>
<w:num w:numId="5"><w:abstractNumId w:val="4"/></w:num>
</w:numbering>"#;

    package_bytes(&[
        ("word/document.xml", document.as_bytes()),
        ("word/numbering.xml", numbering.as_bytes()),
    ])
}

fn docx_with_merged_table_cell() -> Vec<u8> {
    let document = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:body><w:tbl>
  <w:tr>
    <w:tc><w:p><w:r><w:t>Nama</w:t></w:r></w:p></w:tc>
    <w:tc><w:p><w:r><w:t>Kuartal</w:t></w:r></w:p></w:tc>
    <w:tc><w:p><w:r><w:t>Nilai</w:t></w:r></w:p></w:tc>
  </w:tr>
  <w:tr>
    <w:tc><w:tcPr><w:gridSpan w:val="2"/></w:tcPr><w:p><w:r><w:t>Total</w:t></w:r></w:p></w:tc>
    <w:tc><w:p><w:r><w:t>1500</w:t></w:r></w:p></w:tc>
  </w:tr>
</w:tbl></w:body>
</w:document>"#;

    package_bytes(&[("word/document.xml", document.as_bytes())])
}

fn docx_with_nested_table() -> Vec<u8> {
    let document = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:body><w:tbl>
  <w:tr>
    <w:tc><w:p><w:r><w:t>Kelompok</w:t></w:r></w:p></w:tc>
    <w:tc><w:p><w:r><w:t>Total</w:t></w:r></w:p></w:tc>
  </w:tr>
  <w:tr>
    <w:tc>
      <w:p><w:r><w:t>Rincian</w:t></w:r></w:p>
      <w:tbl>
        <w:tr><w:tc><w:p><w:r><w:t>Komponen</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>Nilai</w:t></w:r></w:p></w:tc></w:tr>
        <w:tr><w:tc><w:p><w:r><w:t>A</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>10</w:t></w:r></w:p></w:tc></w:tr>
      </w:tbl>
      <w:p><w:r><w:t>Selesai</w:t></w:r></w:p>
    </w:tc>
    <w:tc><w:p><w:r><w:t>10</w:t></w:r></w:p></w:tc>
  </w:tr>
</w:tbl></w:body>
</w:document>"#;

    package_bytes(&[("word/document.xml", document.as_bytes())])
}

fn docx_with_adjacent_bold_and_italic_runs() -> Vec<u8> {
    let document = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:body>
  <w:p><w:r><w:rPr><w:b/></w:rPr><w:t>Tebal</w:t></w:r><w:r><w:rPr><w:i/></w:rPr><w:t xml:space="preserve"> dan miring</w:t></w:r></w:p>
</w:body>
</w:document>"#;

    package_bytes(&[("word/document.xml", document.as_bytes())])
}

fn docx_with_links() -> Vec<u8> {
    let document = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<w:body>
  <w:p><w:bookmarkStart w:id="1" w:name="Bagian1"/><w:r><w:t>Bagian satu</w:t></w:r><w:bookmarkEnd w:id="1"/></w:p>
  <w:p><w:r><w:t xml:space="preserve">Kunjungi </w:t></w:r><w:hyperlink r:id="rId1"><w:r><w:rPr><w:b/></w:rPr><w:t>Situs</w:t></w:r></w:hyperlink><w:r><w:t xml:space="preserve"> biasa</w:t></w:r></w:p>
  <w:p><w:hyperlink r:id="rId2"><w:r><w:t>Email</w:t></w:r></w:hyperlink></w:p>
  <w:p><w:hyperlink w:anchor="Bagian1"><w:r><w:t>Ke bagian</w:t></w:r></w:hyperlink></w:p>
  <w:p><w:hyperlink w:anchor="Hilang"><w:r><w:t>Tautan hilang</w:t></w:r></w:hyperlink></w:p>
  <w:p><w:hyperlink r:id="rId3"><w:r><w:t>FTP</w:t></w:r></w:hyperlink></w:p>
  <w:p><w:fldSimple w:instr=' HYPERLINK "https://example.com/field" '><w:r><w:rPr><w:b/></w:rPr><w:t>Field</w:t></w:r></w:fldSimple></w:p>
  <w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> HYPERLINK "https://example.com/complex" \o "tip" </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:rPr><w:b/></w:rPr><w:t>Kompleks</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>
  <w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText> HYPERLINK \l "Bagian1" </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>Ke bookmark</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>
  <w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText> HYPERLINK "ftp://example.com/file" </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>Field rusak</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>
  <w:p><w:r><w:t xml:space="preserve">Halaman </w:t></w:r><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText> PAGE </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>2</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>
</w:body>
</w:document>"#;
    let rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.com/a (b)" TargetMode="External"/>
<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="mailto:halo@example.com" TargetMode="External"/>
<Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="ftp://example.com/file" TargetMode="External"/>
</Relationships>"#;

    package_bytes(&[
        ("word/document.xml", document.as_bytes()),
        ("word/_rels/document.xml.rels", rels.as_bytes()),
    ])
}

fn docx_with_header_footer() -> Vec<u8> {
    let document = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<w:body>
  <w:p><w:r><w:t>Isi dokumen</w:t></w:r></w:p>
  <w:sectPr>
    <w:headerReference w:type="default" r:id="rIdHeader"/>
    <w:footerReference w:type="default" r:id="rIdFooter"/>
  </w:sectPr>
</w:body>
</w:document>"#;
    let rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rIdHeader" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>
<Relationship Id="rIdFooter" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer" Target="footer1.xml"/>
</Relationships>"#;
    let header = r#"<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing">
<w:p><w:r><w:t>Header Laporan</w:t></w:r></w:p>
<w:p><w:r><w:t xml:space="preserve">Halaman </w:t></w:r><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText> PAGE </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>2</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>
<w:p><w:r><w:drawing><wp:inline><wp:docPr id="1" name="Logo" descr="logo"/><a:graphic><a:graphicData><a:blip r:embed="rIdLogo"/></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>
</w:hdr>"#;
    let header_rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rIdLogo" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/header.png"/>
</Relationships>"#;
    let footer = r#"<w:ftr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:tbl>
  <w:tr><w:tc><w:p><w:r><w:t>Footer</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>Rahasia</w:t></w:r></w:p></w:tc></w:tr>
  <w:tr><w:tc><w:p><w:r><w:t>Halaman</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>2</w:t></w:r></w:p></w:tc></w:tr>
</w:tbl>
</w:ftr>"#;

    package_bytes(&[
        ("word/document.xml", document.as_bytes()),
        ("word/_rels/document.xml.rels", rels.as_bytes()),
        ("word/header1.xml", header.as_bytes()),
        ("word/_rels/header1.xml.rels", header_rels.as_bytes()),
        ("word/footer1.xml", footer.as_bytes()),
        ("word/media/header.png", png()),
    ])
}

fn docx_with_missing_header() -> Vec<u8> {
    let document = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<w:body>
  <w:p><w:r><w:t>Isi dokumen</w:t></w:r></w:p>
  <w:sectPr><w:headerReference w:type="default" r:id="rIdHeader"/></w:sectPr>
</w:body>
</w:document>"#;
    let rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rIdHeader" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>
</Relationships>"#;

    package_bytes(&[
        ("word/document.xml", document.as_bytes()),
        ("word/_rels/document.xml.rels", rels.as_bytes()),
    ])
}

fn docx_with_chart() -> Vec<u8> {
    docx_chart_fixture(true)
}

fn docx_with_missing_chart() -> Vec<u8> {
    docx_chart_fixture(false)
}

fn docx_chart_fixture(include_chart_part: bool) -> Vec<u8> {
    let document = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing">
<w:body>
  <w:p><w:r><w:t>Laporan penjualan</w:t></w:r></w:p>
  <w:p><w:r><w:drawing><wp:inline><wp:docPr id="1" name="Grafik"/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/chart"><c:chart r:id="rId5"/></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>
</w:body>
</w:document>"#;
    let rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId5" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/chart" Target="charts/chart1.xml"/>
</Relationships>"#;
    let chart = r#"<c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
<c:chart>
  <c:title><c:tx><c:rich><a:p><a:r><a:t>Penjualan</a:t></a:r></a:p></c:rich></c:tx></c:title>
  <c:plotArea><c:barChart><c:ser>
    <c:tx><c:strRef><c:strCache><c:pt idx="0"><c:v>Nilai</c:v></c:pt></c:strCache></c:strRef></c:tx>
    <c:cat><c:strRef><c:strCache><c:pt idx="0"><c:v>Q1</c:v></c:pt><c:pt idx="1"><c:v>Q2</c:v></c:pt></c:strCache></c:strRef></c:cat>
    <c:val><c:numRef><c:numCache><c:formatCode>General</c:formatCode><c:pt idx="0"><c:v>10</c:v></c:pt><c:pt idx="1"><c:v>20</c:v></c:pt></c:numCache></c:numRef></c:val>
  </c:ser></c:barChart></c:plotArea>
</c:chart>
</c:chartSpace>"#;

    let mut parts: Vec<(&str, &[u8])> = vec![
        ("word/document.xml", document.as_bytes()),
        ("word/_rels/document.xml.rels", rels.as_bytes()),
    ];
    if include_chart_part {
        parts.push(("word/charts/chart1.xml", chart.as_bytes()));
    }
    package_bytes(&parts)
}

fn docx_with_chart_ex() -> Vec<u8> {
    let document = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:cx="http://schemas.microsoft.com/office/drawing/2014/chartex" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing">
<w:body>
  <w:p><w:r><w:t>Laporan penjualan modern</w:t></w:r></w:p>
  <w:p><w:r><w:drawing><wp:inline><wp:docPr id="1" name="Grafik"/><a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/drawing/2014/chartex"><cx:chart r:id="rId6"/></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>
</w:body>
</w:document>"#;
    let rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId6" Type="http://schemas.microsoft.com/office/2014/relationships/chartEx" Target="charts/chartEx1.xml"/>
</Relationships>"#;
    let chart = r#"<cx:chartSpace xmlns:cx="http://schemas.microsoft.com/office/drawing/2014/chartex" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
<cx:chartData>
  <cx:data id="0">
    <cx:strDim type="cat"><cx:f>Sheet1!$A$2:$A$4</cx:f><cx:lvl ptCount="3"><cx:pt idx="0">Q1</cx:pt><cx:pt idx="1">Q2</cx:pt><cx:pt idx="2">Q3</cx:pt></cx:lvl></cx:strDim>
    <cx:numDim type="val"><cx:f>Sheet1!$B$2:$B$4</cx:f><cx:lvl ptCount="3" formatCode="General"><cx:pt idx="0">10</cx:pt><cx:pt idx="1">20</cx:pt><cx:pt idx="2">15</cx:pt></cx:lvl></cx:numDim>
  </cx:data>
</cx:chartData>
<cx:chart>
  <cx:title><cx:tx><cx:rich><a:p><a:r><a:t>Penjualan</a:t></a:r></a:p></cx:rich></cx:tx></cx:title>
  <cx:plotArea><cx:plotAreaRegion>
    <cx:series layoutId="waterfall">
      <cx:tx><cx:txData><cx:f>Sheet1!$B$1</cx:f><cx:v>Nilai</cx:v></cx:txData></cx:tx>
      <cx:dataId val="0"/>
    </cx:series>
  </cx:plotAreaRegion></cx:plotArea>
</cx:chart>
</cx:chartSpace>"#;

    package_bytes(&[
        ("word/document.xml", document.as_bytes()),
        ("word/_rels/document.xml.rels", rels.as_bytes()),
        ("word/charts/chartEx1.xml", chart.as_bytes()),
    ])
}

fn pptx_with_chart() -> Vec<u8> {
    let presentation = r#"<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<p:sldIdLst><p:sldId id="256" r:id="rId2"/></p:sldIdLst>
</p:presentation>"#;
    let presentation_rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/>
</Relationships>"#;
    let slide = r#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<p:cSld><p:spTree>
  <p:sp><p:nvSpPr><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>Grafik</a:t></a:r></a:p></p:txBody></p:sp>
  <p:graphicFrame><p:nvGraphicFramePr/><p:xfrm/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/chart"><c:chart xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" r:id="rId5"/></a:graphicData></a:graphic></p:graphicFrame>
</p:spTree></p:cSld>
</p:sld>"#;
    let slide_rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId5" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/chart" Target="../charts/chart1.xml"/>
</Relationships>"#;
    let chart = r#"<c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
<c:chart>
  <c:title><c:tx><c:rich><a:p><a:r><a:t>Penjualan</a:t></a:r></a:p></c:rich></c:tx></c:title>
  <c:plotArea><c:barChart><c:ser>
    <c:tx><c:strRef><c:strCache><c:pt idx="0"><c:v>Nilai</c:v></c:pt></c:strCache></c:strRef></c:tx>
    <c:cat><c:strRef><c:strCache><c:pt idx="0"><c:v>Q1</c:v></c:pt><c:pt idx="1"><c:v>Q2</c:v></c:pt></c:strCache></c:strRef></c:cat>
    <c:val><c:numRef><c:numCache><c:formatCode>General</c:formatCode><c:pt idx="0"><c:v>10</c:v></c:pt><c:pt idx="1"><c:v>20</c:v></c:pt></c:numCache></c:numRef></c:val>
  </c:ser></c:barChart></c:plotArea>
</c:chart>
</c:chartSpace>"#;

    package_bytes(&[
        ("ppt/presentation.xml", presentation.as_bytes()),
        ("ppt/_rels/presentation.xml.rels", presentation_rels.as_bytes()),
        ("ppt/slides/slide1.xml", slide.as_bytes()),
        ("ppt/slides/_rels/slide1.xml.rels", slide_rels.as_bytes()),
        ("ppt/charts/chart1.xml", chart.as_bytes()),
    ])
}

fn embedded_xlsx() -> Vec<u8> {
    let workbook = r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Data" sheetId="1" r:id="rId1"/></sheets></workbook>"#;
    let rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#;
    let sheet = r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Kode</t></is></c><c r="B1" t="inlineStr"><is><t>Nilai</t></is></c></row><row r="2"><c r="A2" t="inlineStr"><is><t>A</t></is></c><c r="B2"><v>10</v></c></row></sheetData></worksheet>"#;
    package_bytes(&[
        ("xl/workbook.xml", workbook.as_bytes()),
        ("xl/_rels/workbook.xml.rels", rels.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet.as_bytes()),
    ])
}

fn docx_with_embedded_xlsx() -> Vec<u8> {
    let document = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:v="urn:schemas-microsoft-com:vml" xmlns:o="urn:schemas-microsoft-com:office:office">
<w:body>
  <w:p><w:r><w:t>Laporan dengan lampiran</w:t></w:r></w:p>
  <w:p><w:r><w:object>
    <v:shape id="_x0000_i1025" style="width:100pt;height:50pt"><v:imagedata r:id="rId8" o:title=""/></v:shape>
    <o:OLEObject Type="Embed" ProgID="Excel.Sheet.12" ShapeID="_x0000_i1025" DrawAspect="Content" ObjectID="_1" r:id="rId7"/>
  </w:object></w:r></w:p>
</w:body>
</w:document>"#;
    let rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId7" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/oleObject" Target="embeddings/Microsoft_Excel_Worksheet1.xlsx"/>
<Relationship Id="rId8" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/preview.png"/>
</Relationships>"#;
    let xlsx = embedded_xlsx();
    package_bytes(&[
        ("word/document.xml", document.as_bytes()),
        ("word/_rels/document.xml.rels", rels.as_bytes()),
        ("word/embeddings/Microsoft_Excel_Worksheet1.xlsx", &xlsx),
        ("word/media/preview.png", png()),
    ])
}

fn docx_with_embedded_binary() -> Vec<u8> {
    let document = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:o="urn:schemas-microsoft-com:office:office">
<w:body>
  <w:p><w:r><w:t>Lampiran biner</w:t></w:r></w:p>
  <w:p><w:r><w:object><o:OLEObject Type="Embed" ProgID="Package" r:id="rId7"/></w:object></w:r></w:p>
</w:body>
</w:document>"#;
    let rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId7" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/oleObject" Target="embeddings/oleObject1.bin"/>
</Relationships>"#;
    package_bytes(&[
        ("word/document.xml", document.as_bytes()),
        ("word/_rels/document.xml.rels", rels.as_bytes()),
        ("word/embeddings/oleObject1.bin", b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1fake-ole"),
    ])
}

fn pptx_with_embedded_xlsx() -> Vec<u8> {
    let presentation = r#"<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<p:sldIdLst><p:sldId id="256" r:id="rId2"/></p:sldIdLst>
</p:presentation>"#;
    let presentation_rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/>
</Relationships>"#;
    let slide = r#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<p:cSld><p:spTree>
  <p:sp><p:nvSpPr><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>Lampiran</a:t></a:r></a:p></p:txBody></p:sp>
  <p:graphicFrame><p:nvGraphicFramePr/><p:xfrm/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/presentationml/2006/ole"><p:oleObj r:id="rId3" progId="Excel.Sheet.12"><p:embed/><p:pic><p:nvPicPr><p:cNvPr id="5" name="Pratinjau" descr="pratinjau"/><p:cNvPicPr/><p:nvPr/></p:nvPicPr><p:blipFill><a:blip r:embed="rId4"/><a:stretch><a:fillRect/></a:stretch></p:blipFill><p:spPr/></p:pic></p:oleObj></a:graphicData></a:graphic></p:graphicFrame>
</p:spTree></p:cSld>
</p:sld>"#;
    let slide_rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/oleObject" Target="../embeddings/Microsoft_Excel_Worksheet1.xlsx"/>
<Relationship Id="rId4" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../media/preview.png"/>
</Relationships>"#;
    let xlsx = embedded_xlsx();
    package_bytes(&[
        ("ppt/presentation.xml", presentation.as_bytes()),
        ("ppt/_rels/presentation.xml.rels", presentation_rels.as_bytes()),
        ("ppt/slides/slide1.xml", slide.as_bytes()),
        ("ppt/slides/_rels/slide1.xml.rels", slide_rels.as_bytes()),
        ("ppt/embeddings/Microsoft_Excel_Worksheet1.xlsx", &xlsx),
        ("ppt/media/preview.png", png()),
    ])
}

fn pptx_with_comments() -> Vec<u8> {
    let presentation = r#"<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<p:sldIdLst><p:sldId id="256" r:id="rId2"/></p:sldIdLst>
</p:presentation>"#;
    let presentation_rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/>
</Relationships>"#;
    let slide = r#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
<p:cSld><p:spTree><p:sp><p:nvSpPr><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>Rencana</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld>
</p:sld>"#;
    let slide_rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId5" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="../comments/comment1.xml"/>
</Relationships>"#;
    let authors = r#"<p:cmAuthorLst xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
<p:cmAuthor id="0" name="Ana" initials="A" lastIdx="1" clrIdx="0"/>
</p:cmAuthorLst>"#;
    let comments = r#"<p:cmLst xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
<p:cm authorId="0" dt="2026-12-15T09:00:00Z" idx="1"><p:pos x="10" y="10"/><p:text>Perlu dicek</p:text></p:cm>
<p:cm authorId="1" dt="2026-12-15T09:01:00Z" idx="1"><p:pos x="20" y="20"/><p:text>Tanpa penulis</p:text></p:cm>
</p:cmLst>"#;

    package_bytes(&[
        ("ppt/presentation.xml", presentation.as_bytes()),
        ("ppt/_rels/presentation.xml.rels", presentation_rels.as_bytes()),
        ("ppt/slides/slide1.xml", slide.as_bytes()),
        ("ppt/slides/_rels/slide1.xml.rels", slide_rels.as_bytes()),
        ("ppt/commentAuthors.xml", authors.as_bytes()),
        ("ppt/comments/comment1.xml", comments.as_bytes()),
    ])
}

fn pptx_with_modern_comments() -> Vec<u8> {
    pptx_modern_comment_fixture(true)
}

fn pptx_with_unlinked_modern_comment_part() -> Vec<u8> {
    pptx_modern_comment_fixture(false)
}

fn pptx_modern_comment_fixture(linked: bool) -> Vec<u8> {
    let presentation = r#"<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<p:sldIdLst><p:sldId id="256" r:id="rId2"/></p:sldIdLst>
</p:presentation>"#;
    let presentation_rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/>
<Relationship Id="rId3" Type="http://schemas.microsoft.com/office/2018/10/relationships/authors" Target="authors.xml"/>
</Relationships>"#;
    let slide = r#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
<p:cSld><p:spTree><p:sp><p:nvSpPr><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>Rencana</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld>
</p:sld>"#;
    let slide_rels = if linked {
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId5" Type="http://schemas.microsoft.com/office/2018/10/relationships/comments" Target="../comments/modernComment_256_0001.xml"/>
<Relationship Id="rId6" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="../comments/comment1.xml"/>
</Relationships>"#
    } else {
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#
    };
    let modern_authors = r#"<p188:authorLst xmlns:p188="http://schemas.microsoft.com/office/powerpoint/2018/8/main">
<p188:author id="{AAAAAAAA-AAAA-AAAA-AAAA-AAAAAAAAAAAA}" name="Ana" initials="A"/>
<p188:author id="{BBBBBBBB-BBBB-BBBB-BBBB-BBBBBBBBBBBB}" name="Budi" initials="B"/>
</p188:authorLst>"#;
    let modern_comments = r#"<p188:cmLst xmlns:p188="http://schemas.microsoft.com/office/powerpoint/2018/8/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pc="http://schemas.microsoft.com/office/powerpoint/2013/main/command">
<p188:cm id="{11111111-1111-1111-1111-111111111111}" authorId="{aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa}" created="2026-12-16T08:00:00" status="resolved">
<pc:sldMkLst><pc:docMk/><pc:sldMk cId="0" sldId="256"/></pc:sldMkLst>
<p188:replyLst>
<p188:reply id="{22222222-2222-2222-2222-222222222222}" authorId="{bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb}" created="2026-12-16T09:00:00"><p188:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>Sudah dicek</a:t></a:r></a:p></p188:txBody></p188:reply>
</p188:replyLst>
<p188:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>Perlu dicek</a:t></a:r></a:p><a:p><a:r><a:t>Baris dua</a:t></a:r></a:p></p188:txBody>
</p188:cm>
<p188:cm id="{33333333-3333-3333-3333-333333333333}" authorId="{bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb}" created="2026-12-16T10:00:00">
<p188:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>Tanpa balasan</a:t></a:r></a:p></p188:txBody>
</p188:cm>
</p188:cmLst>"#;
    let legacy_authors = r#"<p:cmAuthorLst xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
<p:cmAuthor id="0" name="Ana" initials="A" lastIdx="2" clrIdx="0"/>
</p:cmAuthorLst>"#;
    let legacy_comments = r#"<p:cmLst xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
<p:cm authorId="0" dt="2026-12-16T08:00:00Z" idx="1"><p:pos x="10" y="10"/><p:text>Perlu dicek Baris dua</p:text></p:cm>
<p:cm authorId="0" dt="2026-12-16T10:00:00Z" idx="2"><p:pos x="20" y="20"/><p:text>Catatan lama</p:text></p:cm>
</p:cmLst>"#;

    let mut parts: Vec<(&str, &[u8])> = vec![
        ("ppt/presentation.xml", presentation.as_bytes()),
        (
            "ppt/_rels/presentation.xml.rels",
            presentation_rels.as_bytes(),
        ),
        ("ppt/slides/slide1.xml", slide.as_bytes()),
        ("ppt/slides/_rels/slide1.xml.rels", slide_rels.as_bytes()),
        ("ppt/authors.xml", modern_authors.as_bytes()),
        (
            "ppt/comments/modernComment_256_0001.xml",
            modern_comments.as_bytes(),
        ),
    ];
    if linked {
        parts.push(("ppt/commentAuthors.xml", legacy_authors.as_bytes()));
        parts.push(("ppt/comments/comment1.xml", legacy_comments.as_bytes()));
    }
    package_bytes(&parts)
}

fn pptx_with_unlinked_comment_part() -> Vec<u8> {
    let presentation = r#"<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<p:sldIdLst><p:sldId id="256" r:id="rId2"/></p:sldIdLst>
</p:presentation>"#;
    let presentation_rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/>
</Relationships>"#;
    let slide = r#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
<p:cSld><p:spTree><p:sp><p:nvSpPr><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>Rencana</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld>
</p:sld>"#;
    let comments = r#"<p:cmLst xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
<p:cm authorId="0" idx="1"><p:text>Tidak ditautkan</p:text></p:cm>
</p:cmLst>"#;

    package_bytes(&[
        ("ppt/presentation.xml", presentation.as_bytes()),
        ("ppt/_rels/presentation.xml.rels", presentation_rels.as_bytes()),
        ("ppt/slides/slide1.xml", slide.as_bytes()),
        ("ppt/comments/comment1.xml", comments.as_bytes()),
    ])
}

fn pptx() -> Vec<u8> {
    let presentation = r#"<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<p:sldIdLst><p:sldId id="256" r:id="rId2"/></p:sldIdLst>
</p:presentation>"#;
    let presentation_rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/>
</Relationships>"#;
    let slide = r#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<p:cSld><p:spTree>
  <p:sp><p:nvSpPr><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>Judul</a:t></a:r></a:p></p:txBody></p:sp>
  <p:sp><p:nvSpPr><p:nvPr/></p:nvSpPr><p:txBody><a:p><a:pPr><a:buChar char="&#8226;"/></a:pPr><a:r><a:t>Poin satu</a:t></a:r></a:p></p:txBody></p:sp>
  <p:graphicFrame><a:graphic><a:graphicData><a:tbl>
    <a:tr><a:tc><a:txBody><a:p><a:r><a:t>Kolom</a:t></a:r></a:p></a:txBody></a:tc><a:tc><a:txBody><a:p><a:r><a:t>Isi</a:t></a:r></a:p></a:txBody></a:tc></a:tr>
  </a:tbl></a:graphicData></a:graphic></p:graphicFrame>
  <p:pic><p:nvPicPr><p:cNvPr id="4" name="Gambar" descr="grafik"/></p:nvPicPr><p:blipFill><a:blip r:embed="rId3"/></p:blipFill></p:pic>
</p:spTree></p:cSld>
</p:sld>"#;
    let slide_rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../media/grafik.png"/>
<Relationship Id="rId4" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide" Target="../notesSlides/notesSlide1.xml"/>
</Relationships>"#;
    let notes = r#"<p:notes xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
<p:cSld><p:spTree>
  <p:sp><p:nvSpPr><p:nvPr><p:ph type="sldImg"/></p:nvPr></p:nvSpPr></p:sp>
  <p:sp><p:nvSpPr><p:nvPr><p:ph type="body"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>Catatan penting</a:t></a:r></a:p></p:txBody></p:sp>
</p:spTree></p:cSld>
</p:notes>"#;

    package_bytes(&[
        ("ppt/presentation.xml", presentation.as_bytes()),
        ("ppt/_rels/presentation.xml.rels", presentation_rels.as_bytes()),
        ("ppt/slides/slide1.xml", slide.as_bytes()),
        ("ppt/slides/_rels/slide1.xml.rels", slide_rels.as_bytes()),
        ("ppt/notesSlides/notesSlide1.xml", notes.as_bytes()),
        ("ppt/media/grafik.png", png()),
    ])
}

fn pptx_with_emphasis() -> Vec<u8> {
    let presentation = r#"<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<p:sldIdLst><p:sldId id="256" r:id="rId2"/></p:sldIdLst>
</p:presentation>"#;
    let presentation_rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/>
</Relationships>"#;
    let slide = r#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
<p:cSld><p:spTree>
  <p:sp><p:nvSpPr><p:nvPr/></p:nvSpPr><p:txBody>
    <a:p><a:r><a:rPr b="1"/><a:t>Tebal</a:t></a:r><a:r><a:t xml:space="preserve"> biasa </a:t></a:r><a:r><a:rPr i="1"/><a:t>miring</a:t></a:r><a:r><a:t xml:space="preserve"> dan </a:t></a:r><a:r><a:rPr strike="sngStrike"/><a:t>coret</a:t></a:r><a:r><a:t>.</a:t></a:r></a:p>
    <a:p><a:r><a:rPr b="1" i="1"/><a:t>Tebal dan miring</a:t></a:r></a:p>
    <a:p><a:r><a:rPr b="1" strike="noStrike"/><a:t>Tanpa coret</a:t></a:r></a:p>
  </p:txBody></p:sp>
</p:spTree></p:cSld>
</p:sld>"#;
    package_bytes(&[
        ("ppt/presentation.xml", presentation.as_bytes()),
        ("ppt/_rels/presentation.xml.rels", presentation_rels.as_bytes()),
        ("ppt/slides/slide1.xml", slide.as_bytes()),
    ])
}

fn pptx_with_notes_formatting() -> Vec<u8> {
    let presentation = r#"<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<p:sldIdLst><p:sldId id="256" r:id="rId2"/></p:sldIdLst>
</p:presentation>"#;
    let presentation_rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/>
</Relationships>"#;
    let slide = r#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<p:cSld><p:spTree>
  <p:sp><p:nvSpPr><p:nvPr/></p:nvSpPr><p:txBody><a:p><a:r><a:t>Isi slide</a:t></a:r></a:p></p:txBody></p:sp>
</p:spTree></p:cSld>
</p:sld>"#;
    let slide_rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId4" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide" Target="../notesSlides/notesSlide1.xml"/>
</Relationships>"#;
    let notes = r#"<p:notes xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<p:cSld><p:spTree>
  <p:sp><p:nvSpPr><p:nvPr><p:ph type="sldImg"/></p:nvPr></p:nvSpPr></p:sp>
  <p:sp><p:nvSpPr><p:nvPr><p:ph type="body"/></p:nvPr></p:nvSpPr><p:txBody>
    <a:p><a:r><a:rPr b="1"/><a:t>Tebal</a:t></a:r><a:r><a:t xml:space="preserve"> dan </a:t></a:r><a:r><a:rPr i="1"/><a:t>miring</a:t></a:r></a:p>
    <a:p><a:r><a:rPr strike="sngStrike"/><a:t>coret</a:t></a:r></a:p>
    <a:p><a:r><a:rPr><a:hlinkClick r:id="rId1"/></a:rPr><a:t>Situs</a:t></a:r><a:r><a:t xml:space="preserve"> biasa</a:t></a:r></a:p>
    <a:p><a:r><a:rPr><a:hlinkClick r:id="rId2"/></a:rPr><a:t>Email</a:t></a:r></a:p>
    <a:p><a:r><a:rPr><a:hlinkClick r:id="rId3"/></a:rPr><a:t>Tautan rusak</a:t></a:r></a:p>
  </p:txBody></p:sp>
</p:spTree></p:cSld>
</p:notes>"#;
    let notes_rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.com/catatan" TargetMode="External"/>
<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="mailto:info@example.com" TargetMode="External"/>
<Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="not-a-url" TargetMode="External"/>
</Relationships>"#;
    package_bytes(&[
        ("ppt/presentation.xml", presentation.as_bytes()),
        ("ppt/_rels/presentation.xml.rels", presentation_rels.as_bytes()),
        ("ppt/slides/slide1.xml", slide.as_bytes()),
        ("ppt/slides/_rels/slide1.xml.rels", slide_rels.as_bytes()),
        ("ppt/notesSlides/notesSlide1.xml", notes.as_bytes()),
        (
            "ppt/notesSlides/_rels/notesSlide1.xml.rels",
            notes_rels.as_bytes(),
        ),
    ])
}

#[test]
fn pptx_notes_formatting_and_hyperlinks_are_extracted() {
    let root = TempRoot::new("pptx-notes-format");
    let output = root.output();
    let source = root.file("catatan.pptx", &pptx_with_notes_formatting());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-pptx-notes-format",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("### Notes"), "{content}");
    assert!(content.contains("**Tebal** dan *miring*"), "{content}");
    assert!(content.contains("~~coret~~"), "{content}");
    assert!(
        content.contains("[Situs](https://example.com/catatan) biasa"),
        "{content}"
    );
    assert!(
        content.contains("[Email](mailto:info@example.com)"),
        "{content}"
    );
    assert!(content.contains("Tautan rusak"), "{content}");
    assert!(!content.contains("not-a-url"), "{content}");

    let manifest = read_manifest(&outcome.package_dir);
    assert!(
        manifest.warnings.iter().any(|warning| {
            warning.code == "LINKS_NOT_EXTRACTED"
                && warning.message.contains("1 hyperlink(s)")
        }),
        "{:?}",
        manifest.warnings
    );
    let readme = fs::read_to_string(outcome.package_dir.join("README.md")).unwrap();
    assert!(readme.contains("Hyperlinks extracted: 2."), "{readme}");
}

fn pptx_with_links() -> Vec<u8> {
    let presentation = r#"<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<p:sldIdLst><p:sldId id="256" r:id="rId2"/><p:sldId id="257" r:id="rId3"/></p:sldIdLst>
</p:presentation>"#;
    let presentation_rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/>
<Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide2.xml"/>
</Relationships>"#;
    let slide1 = r#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<p:cSld><p:spTree>
  <p:sp><p:nvSpPr><p:nvPr/></p:nvSpPr><p:txBody>
    <a:p><a:r><a:rPr><a:hlinkClick r:id="rId1"/></a:rPr><a:t>Situs</a:t></a:r><a:r><a:t xml:space="preserve"> biasa</a:t></a:r></a:p>
    <a:p><a:r><a:rPr><a:hlinkClick r:id="rId2" action="ppaction://hlinksldjump"/></a:rPr><a:t>Lanjut</a:t></a:r></a:p>
    <a:p><a:r><a:rPr b="1"><a:hlinkClick r:id="rId1"/></a:rPr><a:t>Tebal</a:t></a:r></a:p>
    <a:p><a:r><a:rPr><a:hlinkClick r:id="rId4"/></a:rPr><a:t>Email</a:t></a:r></a:p>
    <a:p><a:r><a:rPr><a:hlinkClick r:id="rId5"/></a:rPr><a:t>Tautan rusak</a:t></a:r></a:p>
  </p:txBody></p:sp>
  <p:graphicFrame><p:nvGraphicFramePr/><p:xfrm/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/table"><a:tbl>
    <a:tr><a:tc><a:txBody><a:p><a:r><a:t>Kolom</a:t></a:r></a:p></a:txBody></a:tc></a:tr>
    <a:tr><a:tc><a:txBody><a:p><a:r><a:rPr><a:hlinkClick r:id="rId6"/></a:rPr><a:t>Sel</a:t></a:r></a:p></a:txBody></a:tc></a:tr>
  </a:tbl></a:graphicData></a:graphic></p:graphicFrame>
</p:spTree></p:cSld>
</p:sld>"#;
    let slide1_rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.com/a (b)" TargetMode="External"/>
<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slide2.xml"/>
<Relationship Id="rId4" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="mailto:halo@example.com" TargetMode="External"/>
<Relationship Id="rId5" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="not-a-url" TargetMode="External"/>
<Relationship Id="rId6" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://contoh.id/sel" TargetMode="External"/>
</Relationships>"#;
    let slide2 = r#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
<p:cSld><p:spTree>
  <p:sp><p:nvSpPr><p:nvPr/></p:nvSpPr><p:txBody><a:p><a:r><a:t>Halaman dua</a:t></a:r></a:p></p:txBody></p:sp>
</p:spTree></p:cSld>
</p:sld>"#;
    package_bytes(&[
        ("ppt/presentation.xml", presentation.as_bytes()),
        ("ppt/_rels/presentation.xml.rels", presentation_rels.as_bytes()),
        ("ppt/slides/slide1.xml", slide1.as_bytes()),
        ("ppt/slides/_rels/slide1.xml.rels", slide1_rels.as_bytes()),
        ("ppt/slides/slide2.xml", slide2.as_bytes()),
    ])
}

#[test]
fn pptx_hyperlinks_are_extracted() {
    let root = TempRoot::new("pptx-links");
    let output = root.output();
    let source = root.file("tautan.pptx", &pptx_with_links());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-pptx-links",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(
        content.contains("[Situs](https://example.com/a%20%28b%29) biasa"),
        "{content}"
    );
    assert!(content.contains("[Lanjut](#slide-2)"), "{content}");
    assert!(
        content.contains("[**Tebal**](https://example.com/a%20%28b%29)"),
        "{content}"
    );
    assert!(content.contains("[Email](mailto:halo@example.com)"), "{content}");
    assert!(content.contains("Tautan rusak"), "{content}");
    assert!(!content.contains("not-a-url"), "{content}");
    assert!(content.contains("[Sel](https://contoh.id/sel)"), "{content}");

    let manifest = read_manifest(&outcome.package_dir);
    assert!(
        manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "LINKS_NOT_EXTRACTED"),
        "{:?}",
        manifest.warnings
    );
    let readme = fs::read_to_string(outcome.package_dir.join("README.md")).unwrap();
    assert!(
        readme.contains("Hyperlinks extracted: 5."),
        "{readme}"
    );
}

#[test]
fn pptx_extracts_inline_emphasis() {
    let root = TempRoot::new("pptx-emphasis");
    let output = root.output();
    let source = root.file("format.pptx", &pptx_with_emphasis());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-pptx-emphasis",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(
        content.contains("**Tebal** biasa *miring* dan ~~coret~~."),
        "{content}"
    );
    assert!(content.contains("***Tebal dan miring***"), "{content}");
    assert!(content.contains("**Tanpa coret**"), "{content}");
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success, "{:?}", manifest.warnings);
}

#[test]
fn real_pptx_inline_formatting_is_extracted() {
    let root = TempRoot::new("real-pptx-formatting");
    let output = root.output();
    let source = root.file("format.pptx", &real_fixture("pptx_formatting.pptx"));

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-real-pptx-formatting",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("Laporan format teks"), "{content}");
    assert!(
        content.contains("**Teks tebal** biasa *teks miring*."),
        "{content}"
    );
    assert!(content.contains("***Tebal dan miring***"), "{content}");
    assert!(content.contains("Selesai."), "{content}");
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success, "{:?}", manifest.warnings);
}

#[test]
fn real_pptx_notes_formatting_and_hyperlinks_are_extracted() {
    let root = TempRoot::new("real-pptx-notes");
    let output = root.output();
    let source = root.file("catatan.pptx", &real_fixture("pptx_notes.pptx"));

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-real-pptx-notes",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("### Notes"), "{content}");
    assert!(
        content.contains("**Tebal** dan *miring* dan coret."),
        "{content}"
    );
    assert!(
        content.contains(
            "[Situs catatan](https://example.com/catatan) dan [Email](mailto:info@example.com)"
        ),
        "{content}"
    );
    assert!(content.contains("Tautan rusak"), "{content}");
    assert!(!content.contains("not-a-url"), "{content}");
    let manifest = read_manifest(&outcome.package_dir);
    assert!(
        manifest.warnings.iter().any(|warning| {
            warning.code == "LINKS_NOT_EXTRACTED"
                && warning.message.contains("1 hyperlink(s)")
        }),
        "{:?}",
        manifest.warnings
    );
    let readme = fs::read_to_string(outcome.package_dir.join("README.md")).unwrap();
    assert!(readme.contains("Hyperlinks extracted: 2."), "{readme}");
}

#[test]
fn real_docx_smartart_text_is_extracted() {
    let root = TempRoot::new("real-docx-smartart");
    let output = root.output();
    let source = root.file("diagram.docx", &real_fixture("smartart.docx"));

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-real-docx-smartart",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("Alpha; Beta; Gamma"), "{content}");
    let readme = fs::read_to_string(outcome.package_dir.join("README.md")).unwrap();
    assert!(readme.contains("SmartArt diagrams extracted: 1."), "{readme}");
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success, "{:?}", manifest.warnings);
    assert!(
        !manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "SMARTART_NOT_EXTRACTED"),
        "{:?}",
        manifest.warnings
    );
}

#[test]
fn real_pptx_smartart_text_is_extracted() {
    let root = TempRoot::new("real-pptx-smartart");
    let output = root.output();
    let source = root.file("diagram.pptx", &real_fixture("smartart.pptx"));

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-real-pptx-smartart",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("This file contains a SmartArt diagram"), "{content}");
    assert!(content.contains("abc; def; ghi"), "{content}");
    let readme = fs::read_to_string(outcome.package_dir.join("README.md")).unwrap();
    assert!(readme.contains("SmartArt diagrams extracted: 1."), "{readme}");
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success, "{:?}", manifest.warnings);
    assert!(
        !manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "SMARTART_NOT_EXTRACTED"),
        "{:?}",
        manifest.warnings
    );
}

#[test]
fn missing_smartart_part_gives_a_warning() {
    let root = TempRoot::new("docx-smartart-missing");
    let output = root.output();
    let document = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:dgm="http://schemas.openxmlformats.org/drawingml/2006/diagram">
<w:body>
  <w:p><w:r><w:t>Laporan</w:t></w:r></w:p>
  <w:p><w:r><w:drawing><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/diagram"><dgm:relIds r:dm="rId9"/></a:graphicData></a:graphic></w:drawing></w:r></w:p>
</w:body>
</w:document>"#;
    let rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId9" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/diagramData" Target="diagrams/data1.xml"/>
</Relationships>"#;
    let bytes = package_bytes(&[
        ("word/document.xml", document.as_bytes()),
        ("word/_rels/document.xml.rels", rels.as_bytes()),
    ]);
    let source = root.file("diagram.docx", &bytes);

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-docx-smartart-missing",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("Laporan"), "{content}");
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial, "{:?}", manifest.warnings);
    assert!(
        manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "SMARTART_NOT_EXTRACTED"),
        "{:?}",
        manifest.warnings
    );
}

#[test]
fn converts_docx_to_markdown_tables_and_images() {
    let root = TempRoot::new("docx");
    let output = root.output();
    let bytes = docx();
    let source = root.file("laporan.docx", &bytes);

    assert_eq!(detect_file(&source).unwrap().format, Format::Docx);
    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-docx",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("# Laporan"), "{content}");
    assert!(content.contains("**Tebal** biasa"), "{content}");
    assert!(content.contains("- Butir satu"), "{content}");
    assert!(content.contains("| Nama | Nilai |"), "{content}");
    assert!(content.contains("![grafik](images/grafik.png)"), "{content}");
    assert!(outcome.package_dir.join("images/grafik.png").is_file());

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.source.format, "docx");
    assert_eq!(manifest.status, Status::Success);
    assert!(manifest.artifacts.iter().any(|item| item.kind == "image"));
    assert!(manifest.artifacts.iter().all(|item| !item.path.contains(':')));
    assert_eq!(fs::read(&source).unwrap(), bytes);
}

#[test]
fn docx_headers_and_footers_are_extracted() {
    let root = TempRoot::new("docx-header-footer");
    let output = root.output();
    let source = root.file("berheader.docx", &docx_with_header_footer());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-docx-header-footer",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("Isi dokumen"), "{content}");
    assert!(
        content.contains("## Header\n\nHeader Laporan\n\nHalaman 2\n\n![logo](images/header.png)"),
        "{content}"
    );
    assert!(
        content.contains("## Footer\n\n| Footer | Rahasia |\n| --- | --- |\n| Halaman | 2 |"),
        "{content}"
    );
    assert!(!content.contains("PAGE"), "{content}");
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
fn docx_missing_header_part_is_reported() {
    let root = TempRoot::new("docx-missing-header");
    let output = root.output();
    let source = root.file("rusak-header.docx", &docx_with_missing_header());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-docx-missing-header",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("Isi dokumen"), "{content}");
    assert!(!content.contains("## Header"), "{content}");
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial);
    assert!(
        manifest.warnings.iter().any(|warning| {
            warning.code == "HEADERS_FOOTERS_NOT_EXTRACTED"
                && warning.message.contains("1 header/footer part(s)")
        }),
        "{:?}",
        manifest.warnings
    );
}

#[test]
fn real_docx_headers_and_footers_are_extracted() {
    let root = TempRoot::new("real-docx-header-footer");
    let output = root.output();
    let source = root.file("header-footer.docx", &real_fixture("header_footer.docx"));

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-real-docx-header-footer",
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
fn docx_notes_are_extracted_into_markdown() {
    let root = TempRoot::new("docx-notes");
    let output = root.output();
    let source = root.file("bercatatan.docx", &docx_with_notes());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-docx-notes",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("Halo[^1][^2]"), "{content}");
    assert!(
        content.contains("## Footnotes\n\n[^1]: Catatan kaki"),
        "{content}"
    );
    assert!(
        content.contains("## Endnotes\n\n[^2]: Catatan akhir"),
        "{content}"
    );

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.source.format, "docx");
    assert_eq!(manifest.status, Status::Success);
    assert!(
        !manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "NOTES_NOT_EXTRACTED"),
        "{:?}",
        manifest.warnings
    );
}

#[test]
fn docx_unreferenced_note_is_reported() {
    let root = TempRoot::new("docx-note-no-ref");
    let output = root.output();
    let source = root.file("tanparujukan.docx", &docx_with_unreferenced_note());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-docx-note-no-ref",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(!content.contains("Tanpa rujukan"), "{content}");

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial);
    assert!(
        manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "NOTES_NOT_EXTRACTED"
                && warning.message.contains("1 note(s)")),
        "{:?}",
        manifest.warnings
    );
}

#[test]
fn docx_empty_notes_part_is_not_partial() {
    let root = TempRoot::new("docx-empty-notes");
    let output = root.output();
    let source = root.file("kosong.docx", &docx_with_empty_notes());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-docx-empty-notes",
    ))
    .unwrap();

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success);
    assert!(
        !manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "NOTES_NOT_EXTRACTED"),
        "{:?}",
        manifest.warnings
    );
}

#[test]
fn docx_comments_are_extracted_into_markdown() {
    let root = TempRoot::new("docx-comments");
    let output = root.output();
    let source = root.file("berkomentar.docx", &docx_with_comments());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-docx-comments",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("Halo dunia[^c1]"), "{content}");
    assert!(
        content.contains("## Comments\n\n[^c1]: Ana (2026-12-15T09:00:00Z): Perlu dicek"),
        "{content}"
    );

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success);
    assert!(
        !manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "COMMENTS_NOT_EXTRACTED"),
        "{:?}",
        manifest.warnings
    );
}

#[test]
fn docx_resolved_comment_status_is_written() {
    let root = TempRoot::new("docx-resolved-comment");
    let output = root.output();
    let source = root.file("berkomentar.docx", &docx_with_resolved_comment());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-docx-resolved-comment",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(
        content.contains("## Comments\n\n[^c1]: Ana [resolved] (2026-12-15T09:00:00Z): Sudah beres"),
        "{content}"
    );
}

#[test]
fn real_docx_comment_dates_are_extracted() {
    let root = TempRoot::new("real-docx-comments");
    let output = root.output();
    let source = root.file("berkomentar.docx", &real_fixture("docx_comments.docx"));

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-real-docx-comments",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(
        content.contains("[^c1]: Ana (2026-12-28T11:24:00Z): Perlu dicek ulang"),
        "{content}"
    );
    assert!(
        content.contains("[^c2]: Budi (2026-12-28T11:24:00Z): Komentar kedua"),
        "{content}"
    );
    assert!(!content.contains("Page:"), "{content}");
}

#[test]
fn docx_unreferenced_comment_is_reported() {
    let root = TempRoot::new("docx-comment-no-ref");
    let output = root.output();
    let source = root.file("tanpakomentar.docx", &docx_with_unreferenced_comment());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-docx-comment-no-ref",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(!content.contains("Tanpa rujukan"), "{content}");

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial);
    assert!(
        manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "COMMENTS_NOT_EXTRACTED"
                && warning.message.contains("1 comment(s)")),
        "{:?}",
        manifest.warnings
    );
}

#[test]
fn docx_style_numbering_becomes_a_bullet() {
    let root = TempRoot::new("docx-style-list");
    let output = root.output();
    let source = root.file("gaya.docx", &docx_with_style_numbering());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-docx-style-list",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("- Butir gaya"), "{content}");
}

#[test]
fn docx_ordered_list_formats_and_start_are_kept() {
    let root = TempRoot::new("docx-list-format");
    let output = root.output();
    let source = root.file("daftar.docx", &docx_with_list_format());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-docx-list-format",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert_eq!(
        content,
        "Bab c) Huruf satu\n\nBab d) Huruf dua\n\nI. Romawi satu\n\nII. Romawi dua\n\n1) Induk\n\n  1.a. Anak satu\n\n  1.b. Anak dua\n\nI. Huruf besar\n\n1. Nomor ordinal\n"
    );
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial, "{:?}", manifest.warnings);
    assert!(
        manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "LIST_FORMAT_SIMPLIFIED"
                && warning.message.contains("1 ordered list item(s)")),
        "{:?}",
        manifest.warnings
    );
}

#[test]
fn real_docx_ordered_list_formats_are_kept() {
    let root = TempRoot::new("docx-list-format-real");
    let output = root.output();
    let source = root.file("daftar.docx", &real_fixture("docx_list_format.docx"));

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-docx-list-format-real",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("Bab c) Huruf satu"), "{content}");
    assert!(content.contains("Bab d) Huruf dua"), "{content}");
    assert!(content.contains("I. Romawi satu"), "{content}");
    assert!(content.contains("II. Romawi dua"), "{content}");
    assert!(content.contains("1) Induk"), "{content}");
    assert!(content.contains("  a. Anak satu"), "{content}");
    assert!(content.contains("  b. Anak dua"), "{content}");
    let manifest = read_manifest(&outcome.package_dir);
    assert!(
        manifest
            .warnings
            .iter()
            .all(|warning| warning.code != "LIST_FORMAT_SIMPLIFIED"),
        "{:?}",
        manifest.warnings
    );
}

#[test]
fn real_docx_hyperlinks_are_extracted() {
    let root = TempRoot::new("docx-links-real");
    let output = root.output();
    let source = root.file("tautan.docx", &real_fixture("docx_links.docx"));

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-docx-links-real",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(
        content.contains("Kunjungi [Situs Laporan](https://example.com/laporan)"),
        "{content}"
    );
    assert!(
        content.contains("Email: [Kirim Email](mailto:info@example.com)"),
        "{content}"
    );
    assert!(content.contains("Ke [Ke Tujuan](#Tujuan)"), "{content}");
    assert!(
        content.contains("Field: [Tautan Field](https://example.com/field)"),
        "{content}"
    );
    let manifest = read_manifest(&outcome.package_dir);
    assert!(
        manifest
            .warnings
            .iter()
            .all(|warning| warning.code != "LINKS_NOT_EXTRACTED"),
        "{:?}",
        manifest.warnings
    );
    let readme = fs::read_to_string(outcome.package_dir.join("README.md")).unwrap();
    assert!(readme.contains("Hyperlinks extracted: 4."), "{readme}");
}

#[test]
fn docx_merged_cell_keeps_the_next_columns() {
    let root = TempRoot::new("docx-gridspan");
    let output = root.output();
    let source = root.file("gabung.docx", &docx_with_merged_table_cell());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-docx-gridspan",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("| Total |  | 1500 |"), "{content}");
    assert!(read_manifest(&outcome.package_dir)
        .warnings
        .iter()
        .any(|warning| warning.code == "MERGED_CELLS_FLATTENED"));
}

#[test]
fn docx_nested_table_is_flattened_into_the_cell() {
    let root = TempRoot::new("docx-nested-table");
    let output = root.output();
    let source = root.file("bersarang.docx", &docx_with_nested_table());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-docx-nested-table",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(
        content.contains("Rincian<br>Komponen \\| Nilai<br>A \\| 10<br>Selesai"),
        "{content}"
    );
    assert!(content.contains("| Kelompok | Total |"), "{content}");

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial);
    assert!(
        manifest.warnings.iter().any(|warning| {
            warning.code == "NESTED_TABLE_FLATTENED"
                && warning.message.contains("1 nested table(s)")
        }),
        "{:?}",
        manifest.warnings
    );
    assert!(
        !manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "NESTED_TABLE_SKIPPED"),
        "{:?}",
        manifest.warnings
    );
}

#[test]
fn docx_emphasis_markers_do_not_touch() {
    let root = TempRoot::new("docx-emphasis");
    let output = root.output();
    let source = root.file("tebal.docx", &docx_with_adjacent_bold_and_italic_runs());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-docx-emphasis",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("**Tebal** *dan miring*"), "{content}");
}

#[test]
fn docx_hyperlinks_are_extracted() {
    let root = TempRoot::new("docx-links");
    let output = root.output();
    let source = root.file("tautan.docx", &docx_with_links());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-docx-links",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(
        content.contains("Kunjungi [**Situs**](https://example.com/a%20%28b%29) biasa"),
        "{content}"
    );
    assert!(content.contains("[Email](mailto:halo@example.com)"), "{content}");
    assert!(content.contains("[Ke bagian](#Bagian1)"), "{content}");
    assert!(content.contains("Tautan hilang"), "{content}");
    assert!(!content.contains("#Hilang"), "{content}");
    assert!(content.contains("[**Field**](https://example.com/field)"), "{content}");
    assert!(
        content.contains("[**Kompleks**](https://example.com/complex)"),
        "{content}"
    );
    assert!(content.contains("[Ke bookmark](#Bagian1)"), "{content}");
    assert!(content.contains("Field rusak"), "{content}");
    assert!(!content.contains("ftp://"), "{content}");
    assert!(content.contains("FTP"), "{content}");
    assert!(content.contains("Halaman 2"), "{content}");

    let manifest = read_manifest(&outcome.package_dir);
    assert!(
        manifest.warnings.iter().any(|warning| {
            warning.code == "LINKS_NOT_EXTRACTED"
                && warning.message.contains("3 hyperlink(s)")
        }),
        "{:?}",
        manifest.warnings
    );
    let readme = fs::read_to_string(outcome.package_dir.join("README.md")).unwrap();
    assert!(
        readme.contains("Hyperlinks extracted: 6."),
        "{readme}"
    );
}

#[test]
fn docx_chart_data_is_extracted() {
    let root = TempRoot::new("docx-chart");
    let output = root.output();
    let source = root.file("grafik.docx", &docx_with_chart());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-docx-chart",
    ))
    .unwrap();

    let chart = fs::read_to_string(outcome.package_dir.join("charts/chart_1.json")).unwrap();
    assert!(chart.contains("\"title\": \"Penjualan\""), "{chart}");
    assert!(chart.contains("\"Q1\""), "{chart}");
    assert!(chart.contains("\"Q2\""), "{chart}");
    assert!(chart.contains("\"20\""), "{chart}");
    assert!(!chart.contains("General"), "{chart}");

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("Laporan penjualan"), "{content}");
    assert!(
        content.contains("Chart: Penjualan ([data](charts/chart_1.json))"),
        "{content}"
    );

    let manifest = read_manifest(&outcome.package_dir);
    assert!(manifest
        .artifacts
        .iter()
        .any(|item| item.kind == "chart" && item.path == "charts/chart_1.json"));
    assert!(manifest
        .warnings
        .iter()
        .any(|warning| warning.code == "CHART_RENDER_UNAVAILABLE"));
    assert!(
        !manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "EMBEDDED_OBJECTS_SKIPPED"
                || warning.code == "CHARTS_NOT_EXTRACTED"),
        "{:?}",
        manifest.warnings
    );
}

#[test]
fn docx_unreadable_chart_is_reported() {
    let root = TempRoot::new("docx-chart-missing");
    let output = root.output();
    let source = root.file("grafik-rusak.docx", &docx_with_missing_chart());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-docx-chart-missing",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(!content.contains("Chart:"), "{content}");
    assert!(!outcome.package_dir.join("charts/chart_1.json").exists());

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial);
    assert!(
        manifest.warnings.iter().any(|warning| {
            warning.code == "CHARTS_NOT_EXTRACTED"
                && warning.message.contains("1 chart(s)")
        }),
        "{:?}",
        manifest.warnings
    );
    assert!(
        !manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "EMBEDDED_OBJECTS_SKIPPED"),
        "{:?}",
        manifest.warnings
    );
}

#[test]
fn docx_chart_ex_data_is_extracted() {
    let root = TempRoot::new("docx-chart-ex");
    let output = root.output();
    let source = root.file("grafik-modern.docx", &docx_with_chart_ex());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-docx-chart-ex",
    ))
    .unwrap();

    let chart = fs::read_to_string(outcome.package_dir.join("charts/chart_1.json")).unwrap();
    assert!(chart.contains("\"type\": \"waterfall\""), "{chart}");
    assert!(chart.contains("\"title\": \"Penjualan\""), "{chart}");
    assert!(chart.contains("\"name_ref\": \"Nilai\""), "{chart}");
    assert!(chart.contains("\"Q1\""), "{chart}");
    assert!(chart.contains("\"Q2\""), "{chart}");
    assert!(chart.contains("\"20\""), "{chart}");
    assert!(!chart.contains("General"), "{chart}");
    assert!(!chart.contains("\"series\": []"), "{chart}");

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("Laporan penjualan modern"), "{content}");
    assert!(
        content.contains("Chart: Penjualan ([data](charts/chart_1.json))"),
        "{content}"
    );

    let manifest = read_manifest(&outcome.package_dir);
    assert!(
        manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "CHART_RENDER_UNAVAILABLE"),
        "{:?}",
        manifest.warnings
    );
    assert!(!manifest.warnings.iter().any(|warning| {
        warning.code == "CHARTS_NOT_EXTRACTED" || warning.code == "EMBEDDED_OBJECTS_SKIPPED"
    }));
}

#[test]
fn pptx_chart_data_is_extracted() {
    let root = TempRoot::new("pptx-chart");
    let output = root.output();
    let source = root.file("grafik.pptx", &pptx_with_chart());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-pptx-chart",
    ))
    .unwrap();

    let chart = fs::read_to_string(outcome.package_dir.join("charts/chart_1.json")).unwrap();
    assert!(chart.contains("\"title\": \"Penjualan\""), "{chart}");
    assert!(chart.contains("\"10\""), "{chart}");
    assert!(chart.contains("\"20\""), "{chart}");
    assert!(chart.contains("\"cached_categories\""), "{chart}");
    assert!(chart.contains("\"Q1\""), "{chart}");
    assert!(chart.contains("\"Q2\""), "{chart}");
    assert!(!chart.contains("General"), "{chart}");

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("Chart: Penjualan"), "{content}");

    let manifest = read_manifest(&outcome.package_dir);
    assert!(manifest.artifacts.iter().any(|item| item.kind == "chart"));
    assert!(manifest
        .warnings
        .iter()
        .any(|warning| warning.code == "CHART_RENDER_UNAVAILABLE"));
}

#[test]
fn pptx_comments_are_extracted_into_slide_markdown() {
    let root = TempRoot::new("pptx-comments");
    let output = root.output();
    let source = root.file("komentar.pptx", &pptx_with_comments());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-pptx-comments",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("## Rencana"), "{content}");
    assert!(content.contains("### Comments"), "{content}");
    assert!(content.contains("- Ana: Perlu dicek"), "{content}");
    assert!(content.contains("- Tanpa penulis"), "{content}");
    let slide = fs::read_to_string(outcome.package_dir.join("slides/slide_01.md")).unwrap();
    assert!(slide.contains("- Ana: Perlu dicek"), "{slide}");

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success);
    assert!(
        !manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "COMMENTS_NOT_EXTRACTED"),
        "{:?}",
        manifest.warnings
    );
}

#[test]
fn pptx_unlinked_comment_part_is_reported() {
    let root = TempRoot::new("pptx-comments-unlinked");
    let output = root.output();
    let source = root.file("komentar-lain.pptx", &pptx_with_unlinked_comment_part());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-pptx-comments-unlinked",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(!content.contains("Tidak ditautkan"), "{content}");

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial);
    assert!(
        manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "COMMENTS_NOT_EXTRACTED"
                && warning.message.contains("1 comment part(s)")),
        "{:?}",
        manifest.warnings
    );
}

#[test]
fn pptx_extracts_modern_threaded_comments() {
    let root = TempRoot::new("pptx-modern-comments");
    let output = root.output();
    let source = root.file("komentar-modern.pptx", &pptx_with_modern_comments());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-pptx-modern-comments",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("### Comments"), "{content}");
    assert!(
        content.contains("- Ana [resolved]: Perlu dicek Baris dua"),
        "{content}"
    );
    assert!(content.contains("  - Budi: Sudah dicek"), "{content}");
    assert!(content.contains("- Budi: Tanpa balasan"), "{content}");
    assert!(content.contains("- Ana: Catatan lama"), "{content}");
    assert_eq!(content.matches("Perlu dicek Baris dua").count(), 1, "{content}");
    let slide = fs::read_to_string(outcome.package_dir.join("slides/slide_01.md")).unwrap();
    assert!(slide.contains("  - Budi: Sudah dicek"), "{slide}");

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success);
    assert!(
        !manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "COMMENTS_NOT_EXTRACTED"),
        "{:?}",
        manifest.warnings
    );
}

#[test]
fn pptx_unlinked_modern_comment_part_is_reported() {
    let root = TempRoot::new("pptx-modern-comments-unlinked");
    let output = root.output();
    let source = root.file(
        "komentar-modern-lain.pptx",
        &pptx_with_unlinked_modern_comment_part(),
    );

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-pptx-modern-comments-unlinked",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(!content.contains("Perlu dicek"), "{content}");

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial);
    assert!(
        manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "COMMENTS_NOT_EXTRACTED"
                && warning.message.contains("1 comment part(s)")),
        "{:?}",
        manifest.warnings
    );
}

#[test]
fn converts_pptx_into_one_markdown_file_per_slide() {
    let root = TempRoot::new("pptx");
    let output = root.output();
    let bytes = pptx();
    let source = root.file("decks.pptx", &bytes);

    assert_eq!(detect_file(&source).unwrap().format, Format::Pptx);
    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-pptx",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("# Slide 1"), "{content}");
    assert!(content.contains("## Judul"), "{content}");
    assert!(content.contains("- Poin satu"), "{content}");
    assert!(content.contains("| Kolom | Isi |"), "{content}");
    assert!(content.contains("![grafik](images/grafik.png)"), "{content}");
    assert!(content.contains("### Notes"), "{content}");
    assert!(content.contains("Catatan penting"), "{content}");
    assert!(outcome.package_dir.join("slides/slide_01.md").is_file());

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.source.format, "pptx");
    assert_eq!(manifest.status, Status::Success);
    assert!(manifest.artifacts.iter().any(|item| item.kind == "slide"));
}

#[test]
fn converts_html_to_markdown_without_fetching_remote_content() {
    let root = TempRoot::new("html");
    let output = root.output();
    let html = r#"<!DOCTYPE html>
<html><head><title>Halo</title><script>alert('x')</script></head>
<body>
  <h2>Ringkasan</h2>
  <p>Halo <em>dunia</em>.</p>
  <table><tr><th>Nama</th><th>Nilai</th></tr><tr><td>A</td><td>1</td></tr></table>
  <p><img src="https://example.com/grafik.png" alt="grafik"></p>
  <p><a href="https://example.com/detail">Detail</a></p>
</body></html>"#;
    let source = root.file("halaman.html", html.as_bytes());

    assert_eq!(detect_file(&source).unwrap().format, Format::Html);
    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-html",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("## Ringkasan"), "{content}");
    assert!(content.contains("*dunia*"), "{content}");
    assert!(content.contains("| Nama | Nilai |"), "{content}");
    assert!(content.contains("![grafik](https://example.com/grafik.png)"), "{content}");
    assert!(content.contains("[Detail](https://example.com/detail)"), "{content}");
    assert!(!content.contains("alert"), "{content}");
    assert!(!content.contains("Halo</title>"), "{content}");

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.source.format, "html");
    assert_eq!(manifest.status, Status::Partial);
    assert!(manifest.warnings.iter().any(|item| item.code == "IMAGES_NOT_EXTRACTED"));
    assert!(manifest.warnings.iter().any(|item| item.code == "SCRIPTS_SKIPPED"));
}

#[test]
fn html_copies_local_images_into_the_package() {
    let root = TempRoot::new("html-local-images");
    let output = root.output();
    root.file("foto satu.png", png());
    let assets = root.path.join("aset");
    fs::create_dir_all(&assets).unwrap();
    fs::write(assets.join("grafik.png"), png()).unwrap();

    let html = r#"<!DOCTYPE html>
<html><body>
  <h2>Galeri</h2>
  <p><img src="foto%20satu.png" alt="foto"></p>
  <p><img src="aset/grafik.png?v=1" alt="grafik"></p>
</body></html>"#;
    let source = root.file("galeri.html", html.as_bytes());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-html-local-images",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("![foto](images/foto%20satu.png)"), "{content}");
    assert!(content.contains("![grafik](images/grafik.png)"), "{content}");
    assert_eq!(
        fs::read(outcome.package_dir.join("images/foto satu.png")).unwrap(),
        png()
    );
    assert_eq!(
        fs::read(outcome.package_dir.join("images/grafik.png")).unwrap(),
        png()
    );

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success);
    assert_eq!(
        manifest
            .artifacts
            .iter()
            .filter(|item| item.kind == "image")
            .count(),
        2
    );
    assert!(
        !manifest
            .warnings
            .iter()
            .any(|item| item.code == "IMAGES_NOT_EXTRACTED")
    );
}

#[test]
fn html_keeps_unsafe_and_missing_local_images_as_links() {
    let root = TempRoot::new("html-bad-images");
    let output = root.output();
    let html = r#"<html><body>
  <p>Halo</p>
  <img src="../rahasia.png" alt="luar">
  <img src="hilang.png" alt="hilang">
</body></html>"#;
    let source = root.file("halaman.html", html.as_bytes());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-html-bad-images",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("![luar](../rahasia.png)"), "{content}");
    assert!(content.contains("![hilang](hilang.png)"), "{content}");
    assert!(!outcome.package_dir.join("images").exists());

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial);
    assert!(
        manifest.warnings.iter().any(|warning| {
            warning.code == "IMAGES_NOT_EXTRACTED"
                && warning.message.contains("2 image reference(s)")
        }),
        "{:?}",
        manifest.warnings
    );
}

#[test]
fn html_without_text_is_partial() {
    let root = TempRoot::new("html-empty");
    let output = root.output();
    let source = root.file("kosong.htm", b"<html><body><div></div></body></html>");

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-html-empty",
    ))
    .unwrap();
    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial);
    assert!(manifest.warnings.iter().any(|item| item.code == "NO_TEXT"));
}

#[test]
fn docx_embedded_xlsx_is_extracted_and_converted() {
    let root = TempRoot::new("docx-embedded");
    let output = root.output();
    let source = root.file("lampiran.docx", &docx_with_embedded_xlsx());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-docx-embedded",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("Laporan dengan lampiran"), "{content}");
    assert!(content.contains("images/preview.png"), "{content}");
    assert!(
        content.contains("Embedded file: Microsoft_Excel_Worksheet1.xlsx ([converted](embedded/1/tables/Data.csv), [original](embeddings/Microsoft_Excel_Worksheet1.xlsx))"),
        "{content}"
    );

    let table = fs::read_to_string(outcome.package_dir.join("embedded/1/tables/Data.csv")).unwrap();
    assert!(table.contains("Kode,Nilai"), "{table}");
    assert!(table.contains("A,10"), "{table}");
    assert_eq!(
        fs::read(outcome.package_dir.join("embeddings/Microsoft_Excel_Worksheet1.xlsx")).unwrap(),
        embedded_xlsx()
    );
    let metadata = fs::read_to_string(outcome.package_dir.join("metadata/embeddings.json")).unwrap();
    assert!(metadata.contains("\"converted\": true"), "{metadata}");
    assert!(metadata.contains("\"prog_id\": \"Excel.Sheet.12\""), "{metadata}");

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success, "{:?}", manifest.warnings);
    assert!(manifest
        .artifacts
        .iter()
        .any(|item| item.kind == "embedded" && item.path == "embeddings/Microsoft_Excel_Worksheet1.xlsx"));
    assert!(manifest
        .artifacts
        .iter()
        .any(|item| item.kind == "table" && item.path == "embedded/1/tables/Data.csv"));
    assert!(manifest
        .artifacts
        .iter()
        .any(|item| item.kind == "embeddings" && item.path == "metadata/embeddings.json"));
    assert!(
        !manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "EMBEDDED_OBJECTS_SKIPPED"
                || warning.code == "EMBEDDED_OBJECTS_NOT_CONVERTED"),
        "{:?}",
        manifest.warnings
    );
}

#[test]
fn pptx_embedded_xlsx_is_extracted_and_converted() {
    let root = TempRoot::new("pptx-embedded");
    let output = root.output();
    let source = root.file("lampiran.pptx", &pptx_with_embedded_xlsx());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-pptx-embedded",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("## Lampiran"), "{content}");
    assert!(content.contains("![pratinjau](images/preview.png)"), "{content}");
    assert!(
        content.contains("Embedded file: Microsoft_Excel_Worksheet1.xlsx ([converted](embedded/1/tables/Data.csv), [original](embeddings/Microsoft_Excel_Worksheet1.xlsx))"),
        "{content}"
    );
    let table = fs::read_to_string(outcome.package_dir.join("embedded/1/tables/Data.csv")).unwrap();
    assert!(table.contains("Kode,Nilai"), "{table}");
    assert!(table.contains("A,10"), "{table}");

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Success, "{:?}", manifest.warnings);
    assert!(manifest
        .artifacts
        .iter()
        .any(|item| item.kind == "embedded" && item.path == "embeddings/Microsoft_Excel_Worksheet1.xlsx"));
    assert!(manifest
        .artifacts
        .iter()
        .any(|item| item.kind == "embeddings" && item.path == "metadata/embeddings.json"));
    assert!(
        !manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "EMBEDDED_OBJECTS_SKIPPED"
                || warning.code == "EMBEDDED_OBJECTS_NOT_CONVERTED"),
        "{:?}",
        manifest.warnings
    );
}

#[test]
fn docx_embedded_binary_is_copied_with_warning() {
    let root = TempRoot::new("docx-embedded-bin");
    let output = root.output();
    let source = root.file("lampiran-biner.docx", &docx_with_embedded_binary());

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-docx-embedded-bin",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(
        content.contains("Embedded file: oleObject1.bin ([file](embeddings/oleObject1.bin))"),
        "{content}"
    );
    assert_eq!(
        fs::read(outcome.package_dir.join("embeddings/oleObject1.bin")).unwrap(),
        b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1fake-ole"
    );
    let metadata = fs::read_to_string(outcome.package_dir.join("metadata/embeddings.json")).unwrap();
    assert!(metadata.contains("\"converted\": false"), "{metadata}");

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial);
    assert!(
        manifest.warnings.iter().any(|warning| {
            warning.code == "EMBEDDED_OBJECTS_NOT_CONVERTED"
                && warning.message.contains("1 embedded file(s)")
        }),
        "{:?}",
        manifest.warnings
    );
    assert!(
        !manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "EMBEDDED_OBJECTS_SKIPPED"),
        "{:?}",
        manifest.warnings
    );
}

#[test]
fn libreoffice_docx_embedded_objects_are_extracted() {
    let root = TempRoot::new("lo-docx-embedded");
    let output = root.output();
    let source = root.file("objek-lo.docx", &real_fixture("embedded_objects_lo.docx"));

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-lo-docx-embedded",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("Laporan dengan objek tertanam"), "{content}");
    assert!(content.contains("Isi utama dokumen."), "{content}");
    assert!(
        content.contains("Embedded file: oleObject1.xlsx ([converted](embedded/1/tables/Data.csv), [original](embeddings/oleObject1.xlsx))"),
        "{content}"
    );
    assert!(
        content.contains("Embedded file: oleObject2.bin ([converted](embedded/2/content.md), [original](embeddings/oleObject2.bin))"),
        "{content}"
    );
    let table = fs::read_to_string(outcome.package_dir.join("embedded/1/tables/Data.csv")).unwrap();
    assert!(table.contains("Kode,Nilai"), "{table}");
    assert!(table.contains("A,10"), "{table}");
    let pdf_content = fs::read_to_string(outcome.package_dir.join("embedded/2/content.md")).unwrap();
    assert!(pdf_content.contains("Laporan PDF tertanam"), "{pdf_content}");
    assert!(outcome.package_dir.join("images/image2.png").is_file());

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial, "{:?}", manifest.warnings);
    assert!(
        manifest.warnings.iter().any(|warning| {
            warning.code == "LAYOUT_NOT_RECONSTRUCTED"
                && warning.message.contains("Embedded file 'oleObject2.bin'")
        }),
        "{:?}",
        manifest.warnings
    );
    assert!(
        !manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "EMBEDDED_OBJECTS_SKIPPED"
                || warning.code == "EMBEDDED_OBJECTS_NOT_CONVERTED"),
        "{:?}",
        manifest.warnings
    );
}

#[test]
fn libreoffice_pptx_embedded_objects_are_extracted() {
    let root = TempRoot::new("lo-pptx-embedded");
    let output = root.output();
    let source = root.file("objek-lo.pptx", &real_fixture("embedded_objects_lo.pptx"));

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-lo-pptx-embedded",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("Isi utama presentasi."), "{content}");
    assert!(
        content.contains("Embedded file: oleObject1.xlsx ([converted](embedded/1/tables/Data.csv), [original](embeddings/oleObject1.xlsx))"),
        "{content}"
    );
    assert!(
        content.contains("Embedded file: oleObject2.bin ([converted](embedded/2/content.md), [original](embeddings/oleObject2.bin))"),
        "{content}"
    );
    assert!(
        content.contains("![Worksheet preview](images/image1.png)"),
        "{content}"
    );
    assert!(
        content.contains("![PDF preview](images/image2.png)"),
        "{content}"
    );
    let table = fs::read_to_string(outcome.package_dir.join("embedded/1/tables/Data.csv")).unwrap();
    assert!(table.contains("Kode,Nilai"), "{table}");
    let pdf_content = fs::read_to_string(outcome.package_dir.join("embedded/2/content.md")).unwrap();
    assert!(pdf_content.contains("Laporan PDF tertanam"), "{pdf_content}");

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial, "{:?}", manifest.warnings);
    assert!(
        manifest.warnings.iter().any(|warning| {
            warning.code == "LAYOUT_NOT_RECONSTRUCTED"
                && warning.message.contains("Embedded file 'oleObject2.bin'")
        }),
        "{:?}",
        manifest.warnings
    );
    assert!(
        !manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "EMBEDDED_OBJECTS_SKIPPED"
                || warning.code == "EMBEDDED_OBJECTS_NOT_CONVERTED"),
        "{:?}",
        manifest.warnings
    );
}

#[test]
fn office_docx_embedded_objects_are_extracted() {
    let root = TempRoot::new("office-docx-embedded");
    let output = root.output();
    let source = root.file("office.docx", &real_fixture("office_embedded.docx"));

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-office-docx-embedded",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("Laporan dengan objek tertanam"), "{content}");
    assert!(content.contains("Isi utama dokumen."), "{content}");

    let metadata_text = fs::read_to_string(outcome.package_dir.join("metadata/embeddings.json")).unwrap();
    let metadata: serde_json::Value = serde_json::from_str(&metadata_text).unwrap();
    let files = metadata["files"].as_array().unwrap();
    let pdf = files
        .iter()
        .find(|entry| entry["name"] == "oleObject1.bin")
        .expect("the embedded PDF is recorded");
    assert_eq!(pdf["converted"], true, "{pdf}");
    let pdf_path = pdf["content"].as_str().unwrap();
    assert!(pdf_path.ends_with("/content.md"), "{pdf_path}");
    let pdf_content = fs::read_to_string(outcome.package_dir.join(pdf_path)).unwrap();
    assert!(pdf_content.contains("Laporan PDF tertanam"), "{pdf_content}");
    assert!(content.contains("Embedded file: oleObject1.bin ([converted]("), "{content}");

    let xlsx = files
        .iter()
        .find(|entry| entry["name"] == "Microsoft_Office_Excel_Worksheet1.xlsx")
        .expect("the embedded Excel workbook is recorded");
    assert_eq!(xlsx["converted"], true, "{xlsx}");
    let table_path = xlsx["content"].as_str().unwrap();
    let table = fs::read_to_string(outcome.package_dir.join(table_path)).unwrap();
    assert!(table.contains("Kode,Nilai"), "{table}");
    assert!(table.contains("A,10"), "{table}");

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial, "{:?}", manifest.warnings);
    assert!(
        manifest.warnings.iter().any(|warning| {
            warning.code == "LAYOUT_NOT_RECONSTRUCTED"
                && warning.message.contains("Embedded file 'oleObject1.bin'")
        }),
        "{:?}",
        manifest.warnings
    );
    assert!(
        manifest.warnings.iter().any(|warning| warning.code == "MEDIA_TYPE_SKIPPED"),
        "{:?}",
        manifest.warnings
    );
    assert!(
        !manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "EMBEDDED_OBJECTS_SKIPPED"
                || warning.code == "EMBEDDED_OBJECTS_NOT_CONVERTED"),
        "{:?}",
        manifest.warnings
    );
}

#[test]
fn office_pptx_embedded_objects_are_extracted() {
    let root = TempRoot::new("office-pptx-embedded");
    let output = root.output();
    let source = root.file("office.pptx", &real_fixture("office_embedded.pptx"));

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-office-pptx-embedded",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("Lampiran"), "{content}");
    assert!(content.contains("Isi utama presentasi."), "{content}");

    let metadata_text = fs::read_to_string(outcome.package_dir.join("metadata/embeddings.json")).unwrap();
    let metadata: serde_json::Value = serde_json::from_str(&metadata_text).unwrap();
    let files = metadata["files"].as_array().unwrap();
    let pdf = files
        .iter()
        .find(|entry| entry["name"] == "oleObject1.bin")
        .expect("the embedded PDF is recorded");
    assert_eq!(pdf["converted"], true, "{pdf}");
    let pdf_path = pdf["content"].as_str().unwrap();
    let pdf_content = fs::read_to_string(outcome.package_dir.join(pdf_path)).unwrap();
    assert!(pdf_content.contains("Laporan PDF tertanam"), "{pdf_content}");
    assert!(content.contains("Embedded file: oleObject1.bin ([converted]("), "{content}");

    let xlsx = files
        .iter()
        .find(|entry| entry["name"] == "Microsoft_Office_Excel_Worksheet1.xlsx")
        .expect("the embedded Excel workbook is recorded");
    assert_eq!(xlsx["converted"], true, "{xlsx}");
    let table_path = xlsx["content"].as_str().unwrap();
    let table = fs::read_to_string(outcome.package_dir.join(table_path)).unwrap();
    assert!(table.contains("Kode,Nilai"), "{table}");
    assert!(table.contains("A,10"), "{table}");

    assert!(outcome.package_dir.join("images/image2.png").is_file());
    assert!(content.contains("![](images/image2.png)"), "{content}");

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial, "{:?}", manifest.warnings);
    assert!(
        manifest.warnings.iter().any(|warning| {
            warning.code == "LAYOUT_NOT_RECONSTRUCTED"
                && warning.message.contains("Embedded file 'oleObject1.bin'")
        }),
        "{:?}",
        manifest.warnings
    );
    assert!(
        manifest.warnings.iter().any(|warning| warning.code == "MEDIA_TYPE_SKIPPED"),
        "{:?}",
        manifest.warnings
    );
    assert!(
        !manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "EMBEDDED_OBJECTS_SKIPPED"
                || warning.code == "EMBEDDED_OBJECTS_NOT_CONVERTED"),
        "{:?}",
        manifest.warnings
    );
}

#[test]
fn real_docx_embedded_objects_are_extracted() {
    let root = TempRoot::new("real-docx-embedded");
    let output = root.output();
    let source = root.file("objek.docx", &real_fixture("embedded_objects.docx"));

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-real-docx-embedded",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("Laporan dengan objek tertanam"), "{content}");
    assert!(content.contains("Isi utama dokumen."), "{content}");
    assert!(
        content.contains("Embedded file: Microsoft_Excel_Worksheet1.xlsx ([converted](embedded/1/tables/Data.csv), [original](embeddings/Microsoft_Excel_Worksheet1.xlsx))"),
        "{content}"
    );
    assert!(
        content.contains("Embedded file: document1.pdf ([converted](embedded/2/content.md), [original](embeddings/document1.pdf))"),
        "{content}"
    );
    let table = fs::read_to_string(outcome.package_dir.join("embedded/1/tables/Data.csv")).unwrap();
    assert!(table.contains("Kode,Nilai"), "{table}");
    assert!(table.contains("A,10"), "{table}");
    assert!(table.contains("B,20"), "{table}");
    let pdf_content = fs::read_to_string(outcome.package_dir.join("embedded/2/content.md")).unwrap();
    assert!(pdf_content.contains("Laporan PDF tertanam"), "{pdf_content}");
    assert!(pdf_content.contains("Isi PDF dari LibreOffice."), "{pdf_content}");
    assert!(outcome.package_dir.join("embeddings/Microsoft_Excel_Worksheet1.xlsx").is_file());
    assert!(outcome.package_dir.join("embeddings/document1.pdf").is_file());
    assert!(outcome.package_dir.join("images/excel_preview.png").is_file());
    assert!(outcome.package_dir.join("images/pdf_preview.png").is_file());

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial, "{:?}", manifest.warnings);
    assert!(
        manifest.warnings.iter().any(|warning| {
            warning.code == "LAYOUT_NOT_RECONSTRUCTED"
                && warning.message.contains("Embedded file 'document1.pdf'")
        }),
        "{:?}",
        manifest.warnings
    );
    assert!(
        !manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "EMBEDDED_OBJECTS_SKIPPED"
                || warning.code == "EMBEDDED_OBJECTS_NOT_CONVERTED"),
        "{:?}",
        manifest.warnings
    );
}

#[test]
fn real_pptx_embedded_objects_are_extracted() {
    let root = TempRoot::new("real-pptx-embedded");
    let output = root.output();
    let source = root.file("objek.pptx", &real_fixture("embedded_objects.pptx"));

    let outcome = convert(&ConvertRequest::new(
        source.as_path(),
        output.as_path(),
        "task-real-pptx-embedded",
    ))
    .unwrap();

    let content = fs::read_to_string(outcome.package_dir.join("content.md")).unwrap();
    assert!(content.contains("## Lampiran"), "{content}");
    assert!(content.contains("Isi utama presentasi."), "{content}");
    assert!(
        content.contains("Embedded file: Microsoft_Excel_Worksheet1.xlsx ([converted](embedded/1/tables/Data.csv), [original](embeddings/Microsoft_Excel_Worksheet1.xlsx))"),
        "{content}"
    );
    assert!(
        content.contains("Embedded file: document1.pdf ([converted](embedded/2/content.md), [original](embeddings/document1.pdf))"),
        "{content}"
    );
    assert!(
        content.contains("![Worksheet preview](images/excel_preview.png)"),
        "{content}"
    );
    assert!(
        content.contains("![PDF preview](images/pdf_preview.png)"),
        "{content}"
    );
    let table = fs::read_to_string(outcome.package_dir.join("embedded/1/tables/Data.csv")).unwrap();
    assert!(table.contains("Kode,Nilai"), "{table}");
    assert!(table.contains("A,10"), "{table}");
    let pdf_content = fs::read_to_string(outcome.package_dir.join("embedded/2/content.md")).unwrap();
    assert!(pdf_content.contains("Laporan PDF tertanam"), "{pdf_content}");
    assert!(pdf_content.contains("Isi PDF dari LibreOffice."), "{pdf_content}");
    assert!(outcome.package_dir.join("images/excel_preview.png").is_file());
    assert!(outcome.package_dir.join("images/pdf_preview.png").is_file());

    let manifest = read_manifest(&outcome.package_dir);
    assert_eq!(manifest.status, Status::Partial, "{:?}", manifest.warnings);
    assert!(
        manifest.warnings.iter().any(|warning| {
            warning.code == "LAYOUT_NOT_RECONSTRUCTED"
                && warning.message.contains("Embedded file 'document1.pdf'")
        }),
        "{:?}",
        manifest.warnings
    );
    assert!(
        !manifest
            .warnings
            .iter()
            .any(|warning| warning.code == "EMBEDDED_OBJECTS_SKIPPED"
                || warning.code == "EMBEDDED_OBJECTS_NOT_CONVERTED"),
        "{:?}",
        manifest.warnings
    );
}
