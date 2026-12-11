//! Shared helpers for Office Open XML packages (DOCX and PPTX).

use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read};

use quick_xml::Reader;
use quick_xml::events::Event;
use zip::ZipArchive;

use crate::converters::OutputFile;
use crate::staging::sanitize_stem;

/// Largest XML part read from an Office package.
pub(crate) const MAX_XML_PART: u64 = 32 * 1024 * 1024;
/// Largest media part copied from an Office package.
pub(crate) const MAX_MEDIA_PART: u64 = 16 * 1024 * 1024;

pub(crate) struct Relationship {
    pub target: String,
    pub kind: String,
}

/// Read `_rels` for one part. A missing relationships part is not an error.
pub(crate) fn relationships(
    zip: &mut ZipArchive<Cursor<&[u8]>>,
    part: &str,
) -> Result<HashMap<String, Relationship>, String> {
    let Some(path) = rels_path(part) else {
        return Ok(HashMap::new());
    };
    let Some(xml) = part_text(zip, &path)? else {
        return Ok(HashMap::new());
    };

    let mut reader = Reader::from_str(&xml);
    reader.config_mut().trim_text(true);
    let mut rels = HashMap::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(event)) | Ok(Event::Empty(event)) => {
                if local_name(&event) != "Relationship" {
                    continue;
                }
                let Some(id) = attr(&event, "Id") else {
                    continue;
                };
                let Some(target) = attr(&event, "Target") else {
                    continue;
                };
                let kind = attr(&event, "Type").unwrap_or_default();
                rels.insert(
                    id,
                    Relationship {
                        target,
                        kind,
                    },
                );
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(rels)
}

/// Read one part as bytes. Returns `None` when the part does not exist.
pub(crate) fn part_bytes(
    zip: &mut ZipArchive<Cursor<&[u8]>>,
    name: &str,
    limit: u64,
) -> Result<Option<Vec<u8>>, String> {
    let entry = match zip.by_name(name) {
        Ok(entry) => entry,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(error) => return Err(format!("could not read part '{name}': {error}")),
    };
    if entry.size() > limit {
        return Err(format!(
            "part '{name}' is larger than the {limit} byte limit"
        ));
    }

    let mut bytes = Vec::new();
    entry
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("could not read part '{name}': {error}"))?;
    if bytes.len() as u64 > limit {
        return Err(format!(
            "part '{name}' is larger than the {limit} byte limit"
        ));
    }
    Ok(Some(bytes))
}

pub(crate) fn part_text(
    zip: &mut ZipArchive<Cursor<&[u8]>>,
    name: &str,
) -> Result<Option<String>, String> {
    match part_bytes(zip, name, MAX_XML_PART)? {
        Some(bytes) => String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| format!("part '{name}' is not valid UTF-8 XML")),
        None => Ok(None),
    }
}

/// `word/document.xml` becomes `word/_rels/document.xml.rels`.
pub(crate) fn rels_path(part: &str) -> Option<String> {
    let (dir, file) = part.rsplit_once('/')?;
    Some(format!("{dir}/_rels/{file}.rels"))
}

/// Resolve a relationship target against its source part.
///
/// External targets and paths that climb above the archive root return
/// `None`, so the converter never reads outside the package.
pub(crate) fn resolve_target(part: &str, target: &str) -> Option<String> {
    let target = target.replace('\\', "/");
    if target.is_empty()
        || target.starts_with("http://")
        || target.starts_with("https://")
        || target.starts_with("file:")
        || target.starts_with("mailto:")
        || target.starts_with("ftp:")
        || target.contains(':')
    {
        return None;
    }

    let mut segments: Vec<&str> = if target.starts_with('/') {
        Vec::new()
    } else {
        part.rsplit_once('/')
            .map(|(dir, _)| dir.split('/').collect())
            .unwrap_or_default()
    };

    for segment in target.trim_start_matches('/').split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop()?;
            }
            other => segments.push(other),
        }
    }

    if segments.is_empty() {
        None
    } else {
        Some(segments.join("/"))
    }
}

const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "bmp", "svg", "webp", "tif", "tiff"];

/// What happened to one media reference.
pub(crate) enum MediaOutcome {
    /// The image was copied and has this output path.
    Added(String),
    /// The referenced part is not in the package.
    Missing,
    /// The part exists but its file type is not copied.
    UnsupportedType,
}

/// Collect images from an Office package under `images/`.
#[derive(Default)]
pub(crate) struct MediaStore {
    by_part: HashMap<String, String>,
    used: HashSet<String>,
    pub files: Vec<OutputFile>,
    pub copied: usize,
    pub skipped: usize,
}

impl MediaStore {
    /// Copy one image part and report the outcome.
    pub(crate) fn add(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        part: &str,
    ) -> Result<MediaOutcome, String> {
        if let Some(path) = self.by_part.get(part) {
            return Ok(MediaOutcome::Added(path.clone()));
        }

        let extension = part
            .rsplit_once('.')
            .map(|(_, ext)| ext.to_ascii_lowercase())
            .unwrap_or_default();
        if !IMAGE_EXTENSIONS.contains(&extension.as_str()) {
            self.skipped += 1;
            return Ok(MediaOutcome::UnsupportedType);
        }

        let Some(bytes) = part_bytes(zip, part, MAX_MEDIA_PART)? else {
            return Ok(MediaOutcome::Missing);
        };

        let stem = part
            .rsplit_once('/')
            .map(|(_, name)| name)
            .unwrap_or(part)
            .rsplit_once('.')
            .map(|(stem, _)| stem)
            .unwrap_or("image");
        let base = sanitize_stem(stem);
        let mut name = format!("{base}.{extension}");
        let mut attempt = 2;
        while self.used.contains(&name) {
            name = format!("{base}-{attempt}.{extension}");
            attempt += 1;
        }
        self.used.insert(name.clone());

        let path = format!("images/{name}");
        self.files.push(OutputFile {
            path: path.clone(),
            bytes,
        });
        self.copied += 1;
        self.by_part.insert(part.to_string(), path.clone());
        Ok(MediaOutcome::Added(path))
    }
}

pub(crate) fn local_name(event: &quick_xml::events::BytesStart<'_>) -> String {
    local_bytes(event.name().as_ref())
}

pub(crate) fn local_bytes(raw: &[u8]) -> String {
    let name = String::from_utf8_lossy(raw).into_owned();
    name.rsplit(':').next().unwrap_or(&name).to_string()
}

pub(crate) fn attr(event: &quick_xml::events::BytesStart<'_>, name: &str) -> Option<String> {
    for attribute in event.attributes().flatten() {
        let key = match std::str::from_utf8(attribute.key.as_ref()) {
            Ok(key) => key,
            Err(_) => continue,
        };
        if key.rsplit(':').next() == Some(name) {
            return attribute
                .unescape_value()
                .ok()
                .map(|value| value.into_owned());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_relative_and_root_targets() {
        assert_eq!(
            resolve_target("word/document.xml", "media/image1.png").as_deref(),
            Some("word/media/image1.png")
        );
        assert_eq!(
            resolve_target("ppt/slides/slide1.xml", "../media/image1.png").as_deref(),
            Some("ppt/media/image1.png")
        );
        assert_eq!(
            resolve_target("word/document.xml", "/word/media/image1.png").as_deref(),
            Some("word/media/image1.png")
        );
    }

    #[test]
    fn rejects_external_and_escaping_targets() {
        assert_eq!(resolve_target("word/document.xml", "https://example.com/a.png"), None);
        assert_eq!(resolve_target("word/document.xml", "../../../etc/passwd"), None);
        assert_eq!(resolve_target("word/document.xml", "C:/Windows/a.png"), None);
    }
}
