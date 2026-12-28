use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::path::Path;

use serde_json::{Value, json};
use zip::ZipArchive;

use crate::converters::{self, Converted, OutputFile, artifact};
use crate::detector::{Format, format_from_extension};
use crate::error::ConvertError;
use crate::manifest::{Artifact, OcrLanguage, Warning, sha256_hex};
use crate::ooxml;
use crate::staging::sanitize_stem;

/// Largest embedded object copied from an Office package.
pub(crate) const MAX_EMBEDDED_PART: u64 = 16 * 1024 * 1024;
/// Most embedded objects copied from one document.
const MAX_EMBEDDED_FILES: usize = 50;
/// Convert embedded DOCX/PPTX files one level deep only.
const MAX_EMBEDDED_DEPTH: usize = 1;

pub(crate) enum EmbeddedOutcome {
    Added { markdown: String },
    Missing,
    Skipped,
}

/// Collect embedded OLE/package objects from DOCX and PPTX packages.
#[derive(Default)]
pub(crate) struct EmbeddedStore {
    by_part: HashMap<String, String>,
    used_names: HashSet<String>,
    pub(crate) files: Vec<OutputFile>,
    pub(crate) artifacts: Vec<Artifact>,
    pub(crate) warnings: Vec<Warning>,
    pub(crate) entries: Vec<Value>,
    pub(crate) converted: usize,
    pub(crate) not_converted: usize,
    pub(crate) skipped: usize,
}

impl EmbeddedStore {
    pub(crate) fn skip(&mut self) {
        self.skipped += 1;
    }

    pub(crate) fn add(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        part: &str,
        prog_id: Option<&str>,
        ocr_language: OcrLanguage,
        depth: usize,
    ) -> Result<EmbeddedOutcome, String> {
        if let Some(markdown) = self.by_part.get(part) {
            return Ok(EmbeddedOutcome::Added {
                markdown: markdown.clone(),
            });
        }
        if self.entries.len() >= MAX_EMBEDDED_FILES {
            self.skipped += 1;
            return Ok(EmbeddedOutcome::Skipped);
        }

        let entry = match zip.by_name(part) {
            Ok(entry) => entry,
            Err(zip::result::ZipError::FileNotFound) => {
                self.skipped += 1;
                return Ok(EmbeddedOutcome::Missing);
            }
            Err(error) => return Err(format!("could not read embedded part '{part}': {error}")),
        };
        if entry.size() > MAX_EMBEDDED_PART {
            self.skipped += 1;
            return Ok(EmbeddedOutcome::Skipped);
        }
        drop(entry);
        let Some(bytes) = ooxml::part_bytes(zip, part, MAX_EMBEDDED_PART)? else {
            self.skipped += 1;
            return Ok(EmbeddedOutcome::Missing);
        };

        let file_name = part.rsplit('/').next().unwrap_or("embedded");
        Ok(self.add_bytes(part, file_name, bytes, prog_id, ocr_language, depth))
    }

    /// Add embedded object bytes that did not come from an OOXML package part.
    pub(crate) fn add_bytes(
        &mut self,
        source: &str,
        file_name: &str,
        bytes: Vec<u8>,
        prog_id: Option<&str>,
        ocr_language: OcrLanguage,
        depth: usize,
    ) -> EmbeddedOutcome {
        if let Some(markdown) = self.by_part.get(source) {
            return EmbeddedOutcome::Added {
                markdown: markdown.clone(),
            };
        }
        if self.entries.len() >= MAX_EMBEDDED_FILES {
            self.skipped += 1;
            return EmbeddedOutcome::Skipped;
        }
        let (stem, extension) = split_embedded_name(file_name);
        let (content_bytes, format) = embedded_content(&extension, &bytes);
        let converted = format.and_then(|format| {
            convert_embedded(format, &stem, &content_bytes, ocr_language, depth)
        });
        self.add_entry(source, file_name, bytes, prog_id, converted)
    }

    /// Add an embedded object whose content was converted by the caller.
    pub(crate) fn add_converted(
        &mut self,
        source: &str,
        file_name: &str,
        bytes: Vec<u8>,
        prog_id: Option<&str>,
        converted: Result<Converted, ConvertError>,
    ) -> EmbeddedOutcome {
        self.add_entry(source, file_name, bytes, prog_id, Some(converted))
    }

    fn add_entry(
        &mut self,
        source: &str,
        file_name: &str,
        bytes: Vec<u8>,
        prog_id: Option<&str>,
        converted: Option<Result<Converted, ConvertError>>,
    ) -> EmbeddedOutcome {
        if let Some(markdown) = self.by_part.get(source) {
            return EmbeddedOutcome::Added {
                markdown: markdown.clone(),
            };
        }
        if self.entries.len() >= MAX_EMBEDDED_FILES {
            self.skipped += 1;
            return EmbeddedOutcome::Skipped;
        }
        let (stem, extension) = split_embedded_name(file_name);
        let mut name = if extension.is_empty() {
            stem.clone()
        } else {
            format!("{stem}.{extension}")
        };
        let mut attempt = 2;
        while !self.used_names.insert(name.to_ascii_lowercase()) {
            name = if extension.is_empty() {
                format!("{stem}-{attempt}")
            } else {
                format!("{stem}-{attempt}.{extension}")
            };
            attempt += 1;
        }

        let path = format!("embeddings/{name}");
        let hash = sha256_hex(&bytes);
        self.files.push(OutputFile {
            path: path.clone(),
            bytes: bytes.clone(),
        });
        self.artifacts.push(artifact("embedded", &path));

        let index = self.entries.len() + 1;
        let prefix = format!("embedded/{index}");
        let mut link: Option<String> = None;
        let mut converted_files: Vec<OutputFile> = Vec::new();
        let mut converted_artifacts: Vec<Artifact> = Vec::new();
        let mut converted_warnings: Vec<Warning> = Vec::new();
        if let Some(result) = converted {
            match result {
                Ok(converted) if !converted.files.is_empty() => {
                    for mut file in converted.files {
                        let original_path = file.path.clone();
                        file.path = format!("{prefix}/{original_path}");
                        if original_path == "content.md" && link.is_none() {
                            link = Some(file.path.clone());
                        }
                        converted_files.push(file);
                    }
                    for mut item in converted.artifacts {
                        if item.kind == "table" && link.is_none() {
                            link = Some(format!("{prefix}/{}", item.path));
                        }
                        item.path = format!("{prefix}/{}", item.path);
                        converted_artifacts.push(item);
                    }
                    if link.is_none() {
                        link = converted_files.first().map(|file| file.path.clone());
                    }
                    for mut item in converted.warnings {
                        item.message = format!("Embedded file '{name}': {}", item.message);
                        converted_warnings.push(item);
                    }
                }
                Ok(_) => {}
                Err(_) => {}
            }
        }

        let markdown = if let Some(link) = &link {
            self.converted += 1;
            self.files.extend(converted_files);
            self.artifacts.extend(converted_artifacts);
            self.warnings.extend(converted_warnings);
            format!(
                "Embedded file: {name} ([converted]({}), [original]({}))",
                link_target(link),
                link_target(&path)
            )
        } else {
            self.not_converted += 1;
            format!("Embedded file: {name} ([file]({}))", link_target(&path))
        };

        self.entries.push(json!({
            "name": name,
            "path": path,
            "part": source,
            "prog_id": prog_id,
            "size": bytes.len(),
            "sha256": hash,
            "converted": link.is_some(),
            "content": link,
        }));
        self.by_part.insert(source.to_string(), markdown.clone());
        EmbeddedOutcome::Added { markdown }
    }

    pub(crate) fn metadata_file(&self) -> Result<Option<OutputFile>, String> {
        if self.entries.is_empty() {
            return Ok(None);
        }
        let body = json!({
            "schema_version": 1,
            "count": self.entries.len(),
            "converted": self.converted,
            "not_converted": self.not_converted,
            "files": self.entries,
        });
        let mut bytes = serde_json::to_vec_pretty(&body).map_err(|error| error.to_string())?;
        bytes.push(b'\n');
        Ok(Some(OutputFile {
            path: "metadata/embeddings.json".to_string(),
            bytes,
        }))
    }

    pub(crate) fn summary(&self) -> Option<String> {
        if self.entries.is_empty() {
            return None;
        }
        Some(format!(
            "Embedded files extracted: {} (converted: {}).",
            self.entries.len(),
            self.converted
        ))
    }
}

const CFB_SIGNATURE: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
const CFB_MAX_REGULAR_SECTOR: u32 = 0xFFFF_FFFA;
const CFB_END: u32 = 0xFFFF_FFFE;
const CFB_FREE: u32 = 0xFFFF_FFFF;
const MAX_CFB_STREAM_BYTES: usize = 32 * 1024 * 1024;

struct OlePayload {
    bytes: Vec<u8>,
    format: Format,
}

struct CfbEntry {
    name: String,
    kind: u8,
    start: u32,
    size: u64,
}

struct Cfb<'a> {
    bytes: &'a [u8],
    sector_size: usize,
    mini_sector_size: usize,
    mini_cutoff: usize,
    fat: Vec<u32>,
    mini_fat: Vec<u32>,
    entries: Vec<CfbEntry>,
    root_size: u64,
    mini_stream: Option<Vec<u8>>,
}

fn read_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    let slice = bytes.get(offset..offset + 8)?;
    Some(u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

fn read_fat_chain(
    bytes: &[u8],
    fat: &[u32],
    sector_size: usize,
    start: u32,
    max_len: usize,
) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut sector = start;
    let mut steps = 0usize;
    while sector <= CFB_MAX_REGULAR_SECTOR {
        if steps > fat.len() + 1 {
            return None;
        }
        steps += 1;
        let offset = (sector as usize).checked_add(1)?.checked_mul(sector_size)?;
        let end = offset.checked_add(sector_size)?;
        let slice = bytes.get(offset..end)?;
        if out.len() < max_len {
            let take = (max_len - out.len()).min(slice.len());
            out.extend_from_slice(&slice[..take]);
        } else {
            break;
        }
        let next = *fat.get(sector as usize)?;
        if next == CFB_END || next == CFB_FREE {
            break;
        }
        sector = next;
    }
    Some(out)
}

fn parse_cfb(bytes: &[u8]) -> Option<Cfb<'_>> {
    if !bytes.starts_with(&CFB_SIGNATURE) || bytes.len() < 512 {
        return None;
    }
    let major = read_u16(bytes, 26)?;
    let sector_shift = read_u16(bytes, 30)?;
    let mini_shift = read_u16(bytes, 32)?;
    if !matches!(sector_shift, 9 | 12) || mini_shift != 6 {
        return None;
    }
    let sector_size = 1usize << sector_shift;
    let mini_sector_size = 1usize << mini_shift;
    let first_dir = read_u32(bytes, 48)?;
    let mini_cutoff = read_u32(bytes, 56)? as usize;
    let first_mini_fat = read_u32(bytes, 60)?;
    let num_mini_fat = read_u32(bytes, 64)? as usize;
    let first_difat = read_u32(bytes, 68)?;
    let num_difat = read_u32(bytes, 72)? as usize;

    let mut fat_sectors: Vec<u32> = Vec::new();
    for index in 0..109 {
        let Some(id) = read_u32(bytes, 76 + index * 4) else {
            break;
        };
        if id <= CFB_MAX_REGULAR_SECTOR {
            fat_sectors.push(id);
        }
    }
    let mut difat_sector = first_difat;
    let mut difat_seen = 0usize;
    while difat_sector <= CFB_MAX_REGULAR_SECTOR && difat_seen < num_difat.min(1024) {
        difat_seen += 1;
        let offset = (difat_sector as usize + 1).checked_mul(sector_size)?;
        let end = offset.checked_add(sector_size)?;
        let slice = bytes.get(offset..end)?;
        let entries = sector_size / 4 - 1;
        for index in 0..entries {
            let id = read_u32(slice, index * 4)?;
            if id <= CFB_MAX_REGULAR_SECTOR {
                fat_sectors.push(id);
            }
        }
        let next = read_u32(slice, entries * 4)?;
        if next == CFB_END || next == CFB_FREE {
            break;
        }
        difat_sector = next;
    }

    let mut fat: Vec<u32> = Vec::new();
    for id in fat_sectors {
        let offset = (id as usize + 1).checked_mul(sector_size)?;
        let end = offset.checked_add(sector_size)?;
        let slice = bytes.get(offset..end)?;
        for index in 0..sector_size / 4 {
            if fat.len() >= 1_000_000 {
                return None;
            }
            fat.push(read_u32(slice, index * 4)?);
        }
    }

    let dir_bytes = read_fat_chain(bytes, &fat, sector_size, first_dir, 4 * 1024 * 1024)?;
    let mut entries: Vec<CfbEntry> = Vec::new();
    for chunk in dir_bytes.chunks_exact(128) {
        if entries.len() >= 4096 {
            break;
        }
        let kind = *chunk.get(66)?;
        if kind == 0 {
            continue;
        }
        let name_len = read_u16(chunk, 64)? as usize;
        if !(2..=64).contains(&name_len) || name_len % 2 != 0 {
            continue;
        }
        let units: Vec<u16> = chunk[..name_len - 2]
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        let name = char::decode_utf16(units)
            .map(|value| value.unwrap_or('\u{FFFD}'))
            .collect::<String>();
        let start = read_u32(chunk, 116)?;
        let mut size = read_u64(chunk, 120)?;
        if major == 3 {
            size &= 0xFFFF_FFFF;
        }
        entries.push(CfbEntry {
            name,
            kind,
            start,
            size,
        });
    }
    let root = entries.first()?;
    if root.kind != 5 {
        return None;
    }
    let root_size = root.size;

    let mut mini_fat: Vec<u32> = Vec::new();
    if first_mini_fat <= CFB_MAX_REGULAR_SECTOR && num_mini_fat > 0 {
        let max_len = num_mini_fat
            .saturating_mul(sector_size)
            .min(MAX_CFB_STREAM_BYTES);
        if let Some(data) = read_fat_chain(bytes, &fat, sector_size, first_mini_fat, max_len) {
            for chunk in data.chunks_exact(4) {
                mini_fat.push(u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
            }
        }
    }

    let mini_stream = if root.start <= CFB_MAX_REGULAR_SECTOR && root_size > 0 {
        let max_len = (root_size as usize).min(MAX_CFB_STREAM_BYTES);
        read_fat_chain(bytes, &fat, sector_size, root.start, max_len)
    } else {
        None
    };

    Some(Cfb {
        bytes,
        sector_size,
        mini_sector_size,
        mini_cutoff,
        fat,
        mini_fat,
        entries,
        root_size,
        mini_stream,
    })
}

impl Cfb<'_> {
    fn read_stream(&self, entry: &CfbEntry) -> Option<Vec<u8>> {
        let size = usize::try_from(entry.size).ok()?;
        if size > MAX_CFB_STREAM_BYTES {
            return None;
        }
        if entry.size < self.mini_cutoff as u64 && self.root_size > 0 {
            let mini = self.mini_stream.as_ref()?;
            let mut out = Vec::with_capacity(size.min(mini.len()));
            let mut sector = entry.start;
            let mut steps = 0usize;
            while sector <= CFB_MAX_REGULAR_SECTOR && out.len() < size {
                if steps > self.mini_fat.len() + 1 {
                    return None;
                }
                steps += 1;
                let offset = (sector as usize).checked_mul(self.mini_sector_size)?;
                let end = offset.checked_add(self.mini_sector_size)?;
                let slice = mini.get(offset..end)?;
                let take = (size - out.len()).min(slice.len());
                out.extend_from_slice(&slice[..take]);
                let next = *self.mini_fat.get(sector as usize)?;
                if next == CFB_END || next == CFB_FREE {
                    break;
                }
                sector = next;
            }
            Some(out)
        } else {
            read_fat_chain(self.bytes, &self.fat, self.sector_size, entry.start, size)
        }
    }
}

/// Names of all streams in a compound file.
pub(crate) fn cfb_stream_names(bytes: &[u8]) -> Option<Vec<String>> {
    let cfb = parse_cfb(bytes)?;
    Some(
        cfb.entries
            .iter()
            .filter(|entry| entry.kind == 2)
            .map(|entry| entry.name.clone())
            .collect(),
    )
}

/// Read one named stream from a compound file, such as `Workbook` in legacy XLS.
pub(crate) fn cfb_stream(bytes: &[u8], names: &[&str]) -> Option<Vec<u8>> {
    let cfb = parse_cfb(bytes)?;
    for entry in &cfb.entries {
        if entry.kind == 2
            && names
                .iter()
                .any(|name| entry.name.eq_ignore_ascii_case(name))
        {
            if let Some(data) = cfb.read_stream(entry) {
                return Some(data);
            }
        }
    }
    None
}

fn ole_payload(bytes: &[u8]) -> Option<OlePayload> {
    let cfb = parse_cfb(bytes)?;
    let mut legacy_excel = false;
    for entry in &cfb.entries {
        if entry.kind != 2 {
            continue;
        }
        let name = entry.name.to_ascii_lowercase();
        if matches!(name.as_str(), "package" | "contents" | "content") {
            if let Some(data) = cfb.read_stream(entry)
                && let Some(format) = detect_raw_format(&data)
            {
                return Some(OlePayload {
                    bytes: data,
                    format,
                });
            }
        } else if matches!(name.as_str(), "workbook" | "book") {
            legacy_excel = true;
        }
    }
    if legacy_excel {
        return Some(OlePayload {
            bytes: bytes.to_vec(),
            format: Format::Xls,
        });
    }
    let mut scanned = 0usize;
    for entry in &cfb.entries {
        if entry.kind != 2 || entry.name.starts_with('\u{1}') || entry.name.starts_with('\u{3}') {
            continue;
        }
        if scanned >= 128 {
            break;
        }
        scanned += 1;
        if let Some(data) = cfb.read_stream(entry)
            && let Some(format) = detect_raw_format(&data)
        {
            return Some(OlePayload {
                bytes: data,
                format,
            });
        }
    }
    None
}

fn detect_raw_format(bytes: &[u8]) -> Option<Format> {
    if bytes.starts_with(b"%PDF-") {
        return Some(Format::Pdf);
    }
    if bytes.starts_with(b"PK\x03\x04") || bytes.starts_with(b"PK\x05\x06") {
        if let Some(format) = sniff_zip_format(bytes) {
            return Some(format);
        }
    }
    if bytes.starts_with(b"{\\rtf") {
        return Some(Format::Rtf);
    }
    if bytes.starts_with(&CFB_SIGNATURE) {
        let cfb = parse_cfb(bytes)?;
        if cfb.entries.iter().any(|entry| {
            entry.kind == 2
                && matches!(entry.name.to_ascii_lowercase().as_str(), "workbook" | "book")
        }) {
            return Some(Format::Xls);
        }
    }
    None
}

fn embedded_content(extension: &str, bytes: &[u8]) -> (Vec<u8>, Option<Format>) {
    if bytes.starts_with(&CFB_SIGNATURE)
        && let Some(payload) = ole_payload(bytes)
    {
        return (payload.bytes, Some(payload.format));
    }
    (
        bytes.to_vec(),
        detect_embedded_format(extension, bytes),
    )
}

fn detect_embedded_format(extension: &str, bytes: &[u8]) -> Option<Format> {
    if let Some(format) = detect_raw_format(bytes) {
        return Some(format);
    }
    format_from_extension(extension)
}

fn sniff_zip_format(bytes: &[u8]) -> Option<Format> {
    let mut archive = ZipArchive::new(Cursor::new(bytes)).ok()?;
    let has = |wanted: &str| archive.file_names().any(|name| name == wanted);
    if has("word/document.xml") {
        return Some(Format::Docx);
    }
    if has("ppt/presentation.xml") {
        return Some(Format::Pptx);
    }
    if has("xl/workbook.xml") {
        return Some(Format::Xlsx);
    }
    if has("content.xml") {
        let mime = ooxml::part_text(&mut archive, "mimetype")
            .ok()
            .flatten()
            .unwrap_or_default();
        if mime.contains("application/vnd.oasis.opendocument.text") {
            return Some(Format::Odt);
        }
    }
    None
}

fn convert_embedded(
    format: Format,
    stem: &str,
    bytes: &[u8],
    ocr_language: OcrLanguage,
    depth: usize,
) -> Option<Result<Converted, ConvertError>> {
    Some(match format {
        Format::Docx => {
            if depth >= MAX_EMBEDDED_DEPTH {
                return None;
            }
            super::docx::convert_at_depth(bytes, ocr_language, depth + 1)
        }
        Format::Pptx => {
            if depth >= MAX_EMBEDDED_DEPTH {
                return None;
            }
            super::pptx::convert_at_depth(bytes, ocr_language, depth + 1)
        }
        Format::Xlsx => super::xlsx::convert(stem, bytes),
        Format::Xls => super::xls::convert(stem, bytes),
        Format::Pdf => super::pdf::convert(bytes, ocr_language),
        Format::Rtf => {
            if depth >= MAX_EMBEDDED_DEPTH {
                return None;
            }
            super::rtf::convert_at_depth(bytes, ocr_language, depth + 1)
        }
        Format::Odt => {
            if depth >= MAX_EMBEDDED_DEPTH {
                return None;
            }
            super::odt::convert_at_depth(bytes, ocr_language, depth + 1)
        }
        Format::Txt | Format::Md | Format::Sql | Format::Csv | Format::Json | Format::Xml
        | Format::Html => match crate::text::decode(bytes, Path::new(stem)) {
            Ok(text) => converters::convert(format, stem, &text, None),
            Err(error) => Err(error),
        },
        Format::Doc
        | Format::Png
        | Format::Jpg
        | Format::Gif
        | Format::Bmp
        | Format::Tiff
        | Format::Webp => return None,
    })
}

fn split_embedded_name(file_name: &str) -> (String, String) {
    match file_name.rsplit_once('.') {
        Some((stem, extension)) if !extension.is_empty() => {
            (sanitize_stem(stem), extension.to_ascii_lowercase())
        }
        _ => (sanitize_stem(file_name), String::new()),
    }
}

fn link_target(path: &str) -> String {
    let mut target = String::with_capacity(path.len());
    for byte in path.bytes() {
        let plain = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/');
        if plain {
            target.push(char::from(byte));
        } else {
            target.push_str(&format!("%{byte:02X}"));
        }
    }
    target
}
