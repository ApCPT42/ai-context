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
const MAX_EMBEDDED_PART: u64 = 16 * 1024 * 1024;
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
        let (stem, extension) = match file_name.rsplit_once('.') {
            Some((stem, extension)) if !extension.is_empty() => {
                (sanitize_stem(stem), extension.to_ascii_lowercase())
            }
            _ => (sanitize_stem(file_name), String::new()),
        };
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
        let format = format_from_extension(&extension);
        if let Some(format) = format
            && let Some(result) = convert_embedded(format, &stem, &bytes, ocr_language, depth)
        {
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
            "part": part,
            "prog_id": prog_id,
            "size": bytes.len(),
            "sha256": hash,
            "converted": link.is_some(),
            "content": link,
        }));
        self.by_part.insert(part.to_string(), markdown.clone());
        Ok(EmbeddedOutcome::Added { markdown })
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
        Format::Rtf => super::rtf::convert(bytes),
        Format::Odt => super::odt::convert(bytes),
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
