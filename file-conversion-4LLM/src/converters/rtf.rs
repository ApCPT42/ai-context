use std::collections::HashSet;

use crate::converters::{Converted, OutputFile, artifact, warning};
use crate::error::ConvertError;
use crate::manifest::sha256_hex;

const MAX_RTF_IMAGE_BYTES: usize = 16 * 1024 * 1024;

/// Convert one RTF document into Markdown paragraphs.
///
/// The reader keeps text, paragraph breaks, tabs, headings (`\outlinelevel`),
/// Unicode escapes, and embedded PNG/JPEG pictures. Font tables, styles,
/// objects, headers, footers, comments, and list numbering are not extracted;
/// unsupported images, tables, objects, notes, and lost list numbering produce
/// an explicit warning.
pub(crate) fn convert(bytes: &[u8]) -> Result<Converted, ConvertError> {
    let parsed = Parser::new(bytes).run()?;

    let mut warnings = Vec::new();
    if parsed.images_failed > 0 {
        warnings.push(warning(
            "IMAGES_NOT_EXTRACTED",
            &format!(
                "{} embedded image(s) could not be extracted (unsupported format, invalid data, or over the size limit).",
                parsed.images_failed
            ),
        ));
    }
    if parsed.tables > 0 {
        warnings.push(warning(
            "TABLES_FLATTENED",
            "The RTF has tables. Cell text is kept with ` | ` separators, but row structure and header rows are not marked.",
        ));
    }
    if parsed.lists {
        warnings.push(warning(
            "LIST_NUMBERING_NOT_EXTRACTED",
            "List numbering was not kept; list items were written as plain paragraphs.",
        ));
    }
    if parsed.objects > 0 {
        warnings.push(warning(
            "OBJECTS_NOT_EXTRACTED",
            &format!(
                "{} embedded object(s) were not extracted; their surrounding text is kept.",
                parsed.objects
            ),
        ));
    }
    if parsed.notes > 0 {
        warnings.push(warning(
            "NOTES_NOT_EXTRACTED",
            &format!(
                "{} footnote, comment, or annotation group(s) were not extracted.",
                parsed.notes
            ),
        ));
    }
    if let Some(codepage) = parsed.codepage
        && codepage != 1252
    {
        warnings.push(warning(
            "CODEPAGE_ASSUMED",
            &format!(
                "The RTF declares code page {codepage}; bytes outside ASCII were read as Windows-1252."
            ),
        ));
    }

    let content = if parsed.blocks.is_empty() {
        String::new()
    } else {
        format!("{}\n", parsed.blocks.join("\n\n"))
    };
    if content.trim().is_empty() {
        warnings.push(warning(
            "NO_TEXT",
            "No narrative text was found in the document.",
        ));
    }

    let summary = vec![format!(
        "RTF: {} paragraph(s), {} heading(s), {} image(s).",
        parsed.paragraphs,
        parsed.headings,
        parsed.image_paths.len()
    )];

    let mut files = vec![OutputFile {
        path: "content.md".to_string(),
        bytes: content.into_bytes(),
    }];
    files.extend(parsed.image_files);
    let mut artifacts = vec![artifact("content", "content.md")];
    for path in &parsed.image_paths {
        artifacts.push(artifact("image", path));
    }

    Ok(Converted {
        files,
        artifacts,
        warnings,
        summary,
    })
}

struct Parsed {
    blocks: Vec<String>,
    paragraphs: usize,
    headings: usize,
    images_failed: usize,
    image_files: Vec<OutputFile>,
    image_paths: Vec<String>,
    tables: usize,
    objects: usize,
    notes: usize,
    lists: bool,
    codepage: Option<u32>,
}

#[derive(Clone, Copy)]
enum PictKind {
    Png,
    Jpeg,
    Other,
}

struct PictState {
    depth: usize,
    kind: Option<PictKind>,
    hex: String,
    binary: Vec<u8>,
    too_large: bool,
}

struct Group {
    skip: bool,
    uc: usize,
}

struct Parser<'a> {
    input: &'a [u8],
    index: usize,
    stack: Vec<Group>,
    uc: usize,
    skip_chars: usize,
    pending_ignorable: bool,
    current: String,
    heading: Option<usize>,
    blocks: Vec<String>,
    paragraphs: usize,
    headings: usize,
    images_failed: usize,
    image_files: Vec<OutputFile>,
    image_paths: Vec<String>,
    seen_images: HashSet<String>,
    pict: Option<PictState>,
    tables: usize,
    objects: usize,
    notes: usize,
    lists: bool,
    codepage: Option<u32>,
}

impl<'a> Parser<'a> {
    fn new(input: &'a [u8]) -> Self {
        Self {
            input,
            index: 0,
            stack: vec![Group { skip: false, uc: 1 }],
            uc: 1,
            skip_chars: 0,
            pending_ignorable: false,
            current: String::new(),
            heading: None,
            blocks: Vec::new(),
            paragraphs: 0,
            headings: 0,
            images_failed: 0,
            image_files: Vec::new(),
            image_paths: Vec::new(),
            seen_images: HashSet::new(),
            pict: None,
            tables: 0,
            objects: 0,
            notes: 0,
            lists: false,
            codepage: None,
        }
    }

    fn run(mut self) -> Result<Parsed, ConvertError> {
        if !self.has_header() {
            return Err(invalid("the file does not start with an RTF header"));
        }

        while self.index < self.input.len() {
            match self.input[self.index] {
                b'{' => {
                    self.stack.push(Group {
                        skip: false,
                        uc: self.uc,
                    });
                    self.index += 1;
                    self.pending_ignorable = false;
                }
                b'}' => {
                    if self
                        .pict
                        .as_ref()
                        .is_some_and(|pict| pict.depth == self.stack.len())
                    {
                        let pict = self.pict.take().expect("pict state exists");
                        self.finish_pict(pict);
                    }
                    if self.stack.len() > 1 {
                        self.stack.pop();
                        self.uc = self.stack.last().map(|group| group.uc).unwrap_or(1);
                    }
                    self.index += 1;
                }
                b'\\' => self.control_word()?,
                b'\r' | b'\n' => self.index += 1,
                byte => {
                    self.index += 1;
                    if let Some(pict) = self.pict.as_mut() {
                        if byte.is_ascii_hexdigit() {
                            if pict.hex.len() < MAX_RTF_IMAGE_BYTES * 2 {
                                pict.hex.push(byte as char);
                            } else {
                                pict.too_large = true;
                            }
                        }
                        continue;
                    }
                    self.push(if byte < 0x80 {
                        byte as char
                    } else {
                        cp1252(byte)
                    });
                }
            }
        }

        if self.stack.len() != 1 {
            return Err(invalid("the document has unbalanced braces"));
        }
        self.end_paragraph();

        Ok(Parsed {
            blocks: self.blocks,
            paragraphs: self.paragraphs,
            headings: self.headings,
            images_failed: self.images_failed,
            image_files: self.image_files,
            image_paths: self.image_paths,
            tables: self.tables,
            objects: self.objects,
            notes: self.notes,
            lists: self.lists,
            codepage: self.codepage,
        })
    }

    fn has_header(&self) -> bool {
        let mut start = 0;
        if self.input.starts_with(&[0xEF, 0xBB, 0xBF]) {
            start = 3;
        }
        let rest = &self.input[start..];
        let rest = rest.strip_prefix(b"{").unwrap_or(rest);
        rest.starts_with(b"\\rtf")
    }

    fn skipped(&self) -> bool {
        self.stack.iter().any(|group| group.skip)
    }

    fn push(&mut self, character: char) {
        if self.skipped() {
            return;
        }
        if self.skip_chars > 0 {
            self.skip_chars -= 1;
            return;
        }
        self.current.push(character);
    }

    fn push_str(&mut self, value: &str) {
        for character in value.chars() {
            self.push(character);
        }
    }

    fn control_word(&mut self) -> Result<(), ConvertError> {
        self.index += 1;
        if self.index >= self.input.len() {
            return Ok(());
        }
        let first = self.input[self.index];

        if first.is_ascii_alphabetic() {
            let start = self.index;
            while self.index < self.input.len() && self.input[self.index].is_ascii_alphabetic() {
                self.index += 1;
            }
            let word = String::from_utf8_lossy(&self.input[start..self.index]).into_owned();

            let mut param: Option<i32> = None;
            let mut negative = false;
            if self.index < self.input.len() && self.input[self.index] == b'-' {
                negative = true;
                self.index += 1;
            }
            let digit_start = self.index;
            while self.index < self.input.len() && self.input[self.index].is_ascii_digit() {
                self.index += 1;
            }
            if self.index > digit_start {
                let digits = String::from_utf8_lossy(&self.input[digit_start..self.index]);
                if let Ok(value) = digits.parse::<i32>() {
                    param = Some(if negative { -value } else { value });
                }
            }
            if self.index < self.input.len() && self.input[self.index] == b' ' {
                self.index += 1;
            }

            if self.pending_ignorable {
                self.pending_ignorable = false;
                self.mark_group_skipped();
            }
            self.word(&word, param);
            return Ok(());
        }

        self.index += 1;
        match first {
            b'\\' | b'{' | b'}' => self.push(first as char),
            b'\'' => {
                if self.index + 1 < self.input.len() {
                    let hex = &self.input[self.index..self.index + 2];
                    self.index += 2;
                    if let Ok(text) = std::str::from_utf8(hex)
                        && let Ok(byte) = u8::from_str_radix(text, 16)
                    {
                        self.push(cp1252(byte));
                    }
                }
            }
            b'~' => self.push('\u{00A0}'),
            b'_' => self.push('-'),
            b'-' => {}
            b'*' => self.pending_ignorable = true,
            _ => {}
        }
        Ok(())
    }

    fn mark_group_skipped(&mut self) {
        if let Some(group) = self.stack.last_mut() {
            group.skip = true;
        }
    }

    fn word(&mut self, word: &str, param: Option<i32>) {
        if let Some(pict) = self.pict.as_mut() {
            if word == "bin" {
                if let Some(count) = param {
                    let count = usize::try_from(count.max(0)).unwrap_or(0);
                    let start = self.index;
                    let end = start.saturating_add(count).min(self.input.len());
                    if pict.binary.len().saturating_add(end - start) > MAX_RTF_IMAGE_BYTES {
                        pict.too_large = true;
                    } else {
                        pict.binary.extend_from_slice(&self.input[start..end]);
                    }
                    self.index = end;
                }
                return;
            }
            match word {
                "pngblip" => pict.kind = Some(PictKind::Png),
                "jpegblip" | "jpgblip" => pict.kind = Some(PictKind::Jpeg),
                "emfblip" | "wmetafile" | "macpict" | "dibitmap" | "wbitmap" => {
                    pict.kind = Some(PictKind::Other)
                }
                _ => {}
            }
            return;
        }

        if is_skipped_destination(word) {
            self.mark_group_skipped();
            return;
        }

        if self.skipped() {
            if word == "pict" {
                self.begin_pict();
                return;
            }
            if word == "bin"
                && let Some(count) = param
            {
                self.index = self
                    .index
                    .saturating_add(usize::try_from(count.max(0)).unwrap_or(0))
                    .min(self.input.len());
            }
            return;
        }

        match word {
            "par" | "sect" | "page" => self.end_paragraph(),
            "line" => self.push('\n'),
            "tab" => self.push('\t'),
            "uc" => {
                if let Some(count) = param {
                    let count = count.clamp(0, 16) as usize;
                    self.uc = count;
                    if let Some(group) = self.stack.last_mut() {
                        group.uc = count;
                    }
                }
            }
            "u" => {
                if let Some(code) = param {
                    let code = if code < 0 {
                        code.saturating_add(65536)
                    } else {
                        code
                    };
                    if let Some(character) = char::from_u32(code as u32) {
                        self.current.push(character);
                    }
                    self.skip_chars = self.uc;
                }
            }
            "ansicpg" => self.codepage = param.and_then(|value| u32::try_from(value).ok()),
            "outlinelevel" => {
                if let Some(level) = param
                    && (0..=8).contains(&level)
                {
                    self.heading = Some(level as usize + 1);
                }
            }
            "pard" => self.heading = None,
            "pict" => self.begin_pict(),
            "object" | "objdata" => {
                self.objects += 1;
                self.mark_group_skipped();
            }
            "footnote" | "annotation" | "atnid" | "atnauthor" => {
                self.notes += 1;
                self.mark_group_skipped();
            }
            "trowd" => self.tables += 1,
            "ls" | "ilvl" => self.lists = true,
            "cell" => self.push_str(" | "),
            "row" => self.end_paragraph(),
            "bin" => {
                if let Some(count) = param {
                    self.index = self
                        .index
                        .saturating_add(usize::try_from(count.max(0)).unwrap_or(0))
                        .min(self.input.len());
                }
            }
            _ => {}
        }
    }

    fn begin_pict(&mut self) {
        if self.pict.is_some() {
            return;
        }
        self.mark_group_skipped();
        self.pict = Some(PictState {
            depth: self.stack.len(),
            kind: None,
            hex: String::new(),
            binary: Vec::new(),
            too_large: false,
        });
    }

    fn finish_pict(&mut self, pict: PictState) {
        if pict.too_large {
            self.images_failed += 1;
            return;
        }
        let bytes = if pict.binary.is_empty() {
            decode_hex(&pict.hex)
        } else {
            pict.binary
        };
        if bytes.is_empty() || bytes.len() > MAX_RTF_IMAGE_BYTES {
            self.images_failed += 1;
            return;
        }
        let is_png = bytes.starts_with(b"\x89PNG\r\n\x1a\n");
        let is_jpeg = bytes.starts_with(&[0xFF, 0xD8, 0xFF]);
        let extension = match pict.kind {
            Some(PictKind::Png) if is_png => "png",
            Some(PictKind::Jpeg) if is_jpeg => "jpg",
            None if is_png => "png",
            None if is_jpeg => "jpg",
            _ => {
                self.images_failed += 1;
                return;
            }
        };
        let hash = sha256_hex(&bytes);
        if !self.seen_images.insert(hash) {
            return;
        }
        let index = self.image_files.len() + 1;
        let path = format!("images/image_{index}.{extension}");
        self.image_files.push(OutputFile {
            path: path.clone(),
            bytes,
        });
        self.image_paths.push(path.clone());
        if !self.current.is_empty() && !self.current.ends_with(' ') && !self.current.ends_with('\n') {
            self.current.push(' ');
        }
        self.current.push_str(&format!("![image]({path})"));
    }

    fn end_paragraph(&mut self) {
        self.skip_chars = 0;
        let text = self
            .current
            .lines()
            .map(str::trim)
            .collect::<Vec<_>>()
            .join("\n");
        let text = text.trim();

        if !text.is_empty() {
            if let Some(level) = self.heading.take() {
                self.blocks
                    .push(format!("{} {}", "#".repeat(level.min(6)), text));
                self.headings += 1;
            } else {
                self.blocks.push(text.to_string());
            }
            self.paragraphs += 1;
        }

        self.heading = None;
        self.current.clear();
    }
}

fn is_skipped_destination(word: &str) -> bool {
    matches!(
        word,
        "fonttbl"
            | "colortbl"
            | "stylesheet"
            | "info"
            | "listtable"
            | "listoverridetable"
            | "generator"
            | "xmlnstbl"
            | "latentstyles"
            | "rsidtbl"
            | "filetbl"
            | "revtbl"
            | "themedata"
            | "datastore"
            | "colorschememapping"
            | "fldinst"
            | "header"
            | "headerl"
            | "headerr"
            | "headerf"
            | "footer"
            | "footerl"
            | "footerr"
            | "footerf"
            | "bkmkstart"
            | "bkmkend"
            | "pn"
            | "pntext"
            | "pntxta"
            | "pntxtb"
            | "listtext"
    )
}

fn decode_hex(hex: &str) -> Vec<u8> {
    let bytes = hex.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut index = 0usize;
    while index + 1 < bytes.len() {
        let high = hex_value(bytes[index]);
        let low = hex_value(bytes[index + 1]);
        if let (Some(high), Some(low)) = (high, low) {
            out.push((high << 4) | low);
        }
        index += 2;
    }
    out
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Windows-1252 byte to Unicode. Undefined bytes become the replacement
/// character; bytes from 0xA0 up match Latin-1.
fn cp1252(byte: u8) -> char {
    match byte {
        0x80 => '\u{20AC}',
        0x82 => '\u{201A}',
        0x83 => '\u{0192}',
        0x84 => '\u{201E}',
        0x85 => '\u{2026}',
        0x86 => '\u{2020}',
        0x87 => '\u{2021}',
        0x88 => '\u{02C6}',
        0x89 => '\u{2030}',
        0x8A => '\u{0160}',
        0x8B => '\u{2039}',
        0x8C => '\u{0152}',
        0x8E => '\u{017D}',
        0x91 => '\u{2018}',
        0x92 => '\u{2019}',
        0x93 => '\u{201C}',
        0x94 => '\u{201D}',
        0x95 => '\u{2022}',
        0x96 => '\u{2013}',
        0x97 => '\u{2014}',
        0x98 => '\u{02DC}',
        0x99 => '\u{2122}',
        0x9A => '\u{0161}',
        0x9B => '\u{203A}',
        0x9C => '\u{0153}',
        0x9E => '\u{017E}',
        0x9F => '\u{0178}',
        0x81 | 0x8D | 0x8F | 0x90 | 0x9D => '\u{FFFD}',
        _ => byte as char,
    }
}

fn invalid(message: &str) -> ConvertError {
    ConvertError::InvalidRtf {
        message: message.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_text_escapes_and_headings() {
        let rtf = br"{\rtf1\ansi\ansicpg1252
{\fonttbl{\f0 Arial;}}
{\info{\title Hidden}}
\pard\outlinelevel0 Laporan\par
Halo \{dunia\} \u233?t\u233?\par
Baris\line dua\par
}";
        let converted = convert(rtf).unwrap();
        let content = String::from_utf8(converted.files[0].bytes.clone()).unwrap();
        assert_eq!(
            content,
            "# Laporan\n\nHalo {dunia} été\n\nBaris\ndua\n"
        );
        assert!(!content.contains("Arial"));
        assert!(!content.contains("Hidden"));
        assert!(converted.warnings.is_empty());
    }

    #[test]
    fn reports_skipped_images_and_tables() {
        let rtf = br"{\rtf1\ansi Halo\par{\pict\pngblip 89504e47}\trowd A\cell B\cell\row}";
        let converted = convert(rtf).unwrap();
        let codes: Vec<&str> = converted
            .warnings
            .iter()
            .map(|warning| warning.code.as_str())
            .collect();
        assert!(codes.contains(&"IMAGES_NOT_EXTRACTED"), "{codes:?}");
        assert!(codes.contains(&"TABLES_FLATTENED"), "{codes:?}");
    }

    #[test]
    fn reports_lost_list_numbering() {
        let rtf = br"{\rtf1\ansi\pard\ls1\ilvl0 Butir satu\par}";
        let converted = convert(rtf).unwrap();
        let content = String::from_utf8(converted.files[0].bytes.clone()).unwrap();
        assert_eq!(content, "Butir satu\n");
        assert!(
            converted
                .warnings
                .iter()
                .any(|warning| warning.code == "LIST_NUMBERING_NOT_EXTRACTED"),
            "{:?}",
            converted.warnings
        );
    }

    #[test]
    fn rejects_files_without_a_header() {
        assert!(matches!(
            convert(b"just text"),
            Err(ConvertError::InvalidRtf { .. })
        ));
        assert!(matches!(
            convert(br"{\rtf1 open"),
            Err(ConvertError::InvalidRtf { .. })
        ));
    }
}
