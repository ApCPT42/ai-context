use std::collections::{HashMap, HashSet};

use crate::converters::embedded::{EmbeddedOutcome, EmbeddedStore};
use crate::converters::{
    Converted, OutputFile, alpha_label, artifact, markdown_table, roman_numeral, warning,
};
use crate::error::ConvertError;
use crate::manifest::{OcrLanguage, sha256_hex};

const MAX_RTF_IMAGE_BYTES: usize = 16 * 1024 * 1024;
const MAX_RTF_OBJECT_BYTES: usize = 16 * 1024 * 1024;

/// Convert one RTF document into Markdown paragraphs.
///
/// The reader keeps text, bold/italic/strikethrough emphasis, paragraph
/// breaks, tabs, headings (`\outlinelevel`), footnotes/endnotes,
/// annotations/comments, list markers, Unicode escapes, Markdown tables,
/// headers/footers, text boxes, embedded objects, and embedded PNG/JPEG
/// pictures. Font tables and styles are not extracted; unsupported images,
/// invalid objects, merged table cells, and legacy lists produce an explicit
/// warning.
pub(crate) fn convert(
    bytes: &[u8],
    ocr_language: OcrLanguage,
) -> Result<Converted, ConvertError> {
    convert_at_depth(bytes, ocr_language, 0)
}

pub(crate) fn convert_at_depth(
    bytes: &[u8],
    ocr_language: OcrLanguage,
    depth: usize,
) -> Result<Converted, ConvertError> {
    let parsed = Parser::new(bytes, ocr_language, depth).run()?;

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
    if parsed.merged_cells {
        warnings.push(warning(
            "MERGED_CELLS_FLATTENED",
            "Merged table cells are written as separate cells; merge ranges are not kept.",
        ));
    }
    if parsed.legacy_lists > 0 {
        warnings.push(warning(
            "LIST_NUMBERING_NOT_EXTRACTED",
            &format!(
                "{} legacy list group(s) could not be read; fallback list markers were used.",
                parsed.legacy_lists
            ),
        ));
    }
    if parsed.objects_failed > 0 {
        warnings.push(warning(
            "OBJECTS_NOT_EXTRACTED",
            &format!(
                "{} embedded object(s) could not be read (missing or invalid object data, or over the size limit); their surrounding text is kept.",
                parsed.objects_failed
            ),
        ));
    }
    if parsed.embedded.skipped > 0 {
        warnings.push(warning(
            "EMBEDDED_OBJECTS_SKIPPED",
            &format!(
                "{} embedded object(s) could not be extracted (over the size or count limit); their surrounding text is kept.",
                parsed.embedded.skipped
            ),
        ));
    }
    if parsed.embedded.not_converted > 0 {
        warnings.push(warning(
            "EMBEDDED_OBJECTS_NOT_CONVERTED",
            &format!(
                "{} embedded file(s) were copied to embeddings/ but not converted to text.",
                parsed.embedded.not_converted
            ),
        ));
    }
    warnings.extend(parsed.embedded.warnings.iter().cloned());
    if parsed.annotations_failed > 0 {
        warnings.push(warning(
            "NOTES_NOT_EXTRACTED",
            &format!(
                "{} comment or annotation group(s) could not be extracted.",
                parsed.annotations_failed
            ),
        ));
    }
    if parsed.links_failed > 0 {
        warnings.push(warning(
            "LINKS_NOT_EXTRACTED",
            &format!(
                "{} hyperlink(s) could not be resolved; their text is kept.",
                parsed.links_failed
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

    let mut content = parsed.blocks.join("\n\n");
    if !parsed.headers.is_empty() {
        if !content.is_empty() {
            content.push_str("\n\n");
        }
        content.push_str("## Header\n\n");
        content.push_str(&parsed.headers.join("\n\n"));
    }
    if !parsed.footers.is_empty() {
        if !content.is_empty() {
            content.push_str("\n\n");
        }
        content.push_str("## Footer\n\n");
        content.push_str(&parsed.footers.join("\n\n"));
    }
    if !parsed.footnotes.is_empty() {
        if !content.is_empty() {
            content.push_str("\n\n");
        }
        content.push_str("## Footnotes\n\n");
        for (index, note) in parsed.footnotes.iter().enumerate() {
            if index > 0 {
                content.push_str("\n\n");
            }
            content.push_str(&format!("[^{}]: {note}", index + 1));
        }
    }
    if !parsed.endnotes.is_empty() {
        if !content.is_empty() {
            content.push_str("\n\n");
        }
        content.push_str("## Endnotes\n\n");
        for (index, note) in parsed.endnotes.iter().enumerate() {
            if index > 0 {
                content.push_str("\n\n");
            }
            content.push_str(&format!("[^e{}]: {note}", index + 1));
        }
    }
    if !parsed.comments.is_empty() {
        if !content.is_empty() {
            content.push_str("\n\n");
        }
        content.push_str("## Comments\n\n");
        for (index, comment) in parsed.comments.iter().enumerate() {
            if index > 0 {
                content.push_str("\n\n");
            }
            content.push_str(&format!("[^c{}]: {comment}", index + 1));
        }
    }
    if !content.is_empty() {
        content.push('\n');
    }
    if content.trim().is_empty() {
        warnings.push(warning(
            "NO_TEXT",
            "No narrative text was found in the document.",
        ));
    }

    let mut summary = vec![format!(
        "RTF: {} paragraph(s), {} heading(s), {} list item(s), {} image(s).",
        parsed.paragraphs,
        parsed.headings,
        parsed.list_items,
        parsed.image_paths.len()
    )];
    if !parsed.footnotes.is_empty() || !parsed.endnotes.is_empty() {
        summary.push(format!(
            "Footnotes extracted: {}, endnotes extracted: {}.",
            parsed.footnotes.len(),
            parsed.endnotes.len()
        ));
    }
    if !parsed.comments.is_empty() {
        summary.push(format!("Comments extracted: {}.", parsed.comments.len()));
    }
    if parsed.textboxes > 0 {
        summary.push(format!("Text boxes extracted: {}.", parsed.textboxes));
    }
    if parsed.tables > 0 {
        summary.push(format!("Tables extracted: {}.", parsed.tables));
    }
    if !parsed.headers.is_empty() || !parsed.footers.is_empty() {
        summary.push(format!(
            "Headers extracted: {}, footers extracted: {}.",
            parsed.headers.len(),
            parsed.footers.len()
        ));
    }
    if parsed.links_extracted > 0 {
        summary.push(format!(
            "Hyperlinks extracted: {}.",
            parsed.links_extracted
        ));
    }
    if let Some(line) = parsed.embedded.summary() {
        summary.push(line);
    }

    let embedded_metadata = parsed
        .embedded
        .metadata_file()
        .map_err(|error| invalid(&error))?;
    let has_embedded_metadata = embedded_metadata.is_some();
    let mut files = vec![OutputFile {
        path: "content.md".to_string(),
        bytes: content.into_bytes(),
    }];
    files.extend(parsed.image_files);
    files.extend(parsed.embedded.files);
    if let Some(file) = embedded_metadata {
        files.push(file);
    }
    let mut artifacts = vec![artifact("content", "content.md")];
    for path in &parsed.image_paths {
        artifacts.push(artifact("image", path));
    }
    artifacts.extend(parsed.embedded.artifacts);
    if has_embedded_metadata {
        artifacts.push(artifact("embeddings", "metadata/embeddings.json"));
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
    merged_cells: bool,
    objects_failed: usize,
    embedded: EmbeddedStore,
    annotations_failed: usize,
    legacy_lists: usize,
    list_items: usize,
    links_extracted: usize,
    links_failed: usize,
    footnotes: Vec<String>,
    endnotes: Vec<String>,
    comments: Vec<String>,
    headers: Vec<String>,
    footers: Vec<String>,
    textboxes: usize,
    codepage: Option<u32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HeaderFooterKind {
    Header,
    Footer,
}

struct DestinationState {
    depth: usize,
    kind: HeaderFooterKind,
    saved_current: String,
    saved_heading: Option<usize>,
    saved_blocks: Vec<String>,
    saved_paragraphs: usize,
    saved_headings: usize,
    saved_list_items: usize,
    saved_tables: usize,
    saved_in_table: bool,
    saved_table_rows: Vec<Vec<String>>,
    saved_table_row: Vec<String>,
    saved_pending_list_label: String,
    saved_current_ls: Option<i32>,
    saved_list_level: usize,
    saved_list_counters: HashMap<(i32, usize), i32>,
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

struct ObjectState {
    depth: usize,
    class: String,
    class_depth: Option<usize>,
    data_depth: Option<usize>,
    data_hex: String,
    too_large: bool,
}

struct Group {
    skip: bool,
    uc: usize,
    emphasis: Emphasis,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Emphasis {
    strike: bool,
    bold: bool,
    italic: bool,
}

impl Emphasis {
    fn is_empty(self) -> bool {
        !self.strike && !self.bold && !self.italic
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Style {
    Strike,
    Bold,
    Italic,
}

/// Emphasis markers in outer-to-inner order.
fn style_list(flags: Emphasis) -> Vec<Style> {
    let mut styles = Vec::new();
    if flags.strike {
        styles.push(Style::Strike);
    }
    if flags.bold {
        styles.push(Style::Bold);
    }
    if flags.italic {
        styles.push(Style::Italic);
    }
    styles
}

fn style_marker(style: Style) -> &'static str {
    match style {
        Style::Strike => "~~",
        Style::Bold => "**",
        Style::Italic => "*",
    }
}

fn flags_for(styles: &[Style]) -> Emphasis {
    Emphasis {
        strike: styles.contains(&Style::Strike),
        bold: styles.contains(&Style::Bold),
        italic: styles.contains(&Style::Italic),
    }
}

/// Append one character and keep emphasis markers around the non-space core.
fn styled_push(current: &mut String, open: &mut Emphasis, character: char, emphasis: Emphasis) {
    if *open != emphasis {
        let opened = style_list(*open);
        let desired = style_list(emphasis);
        let mut common = 0usize;
        while common < opened.len()
            && common < desired.len()
            && opened[common] == desired[common]
        {
            common += 1;
        }
        if opened.len() > common {
            close_styles_in(current, &opened[common..]);
        }
        if !character.is_whitespace() && desired.len() > common {
            for style in &desired[common..] {
                current.push_str(style_marker(*style));
            }
            *open = emphasis;
        } else if opened.len() > common {
            *open = flags_for(&opened[..common]);
        }
    }
    current.push(character);
}

fn close_styles_in(current: &mut String, styles: &[Style]) {
    let trailing_start = current.trim_end().len();
    let trailing = current[trailing_start..].to_string();
    current.truncate(trailing_start);
    for style in styles.iter().rev() {
        current.push_str(style_marker(*style));
    }
    current.push_str(&trailing);
}

/// Read the target of an RTF `HYPERLINK` field instruction.
///
/// `None` means the field is not a hyperlink. `Some(None)` means a hyperlink
/// whose target is missing or not a supported URL.
fn parse_hyperlink(instruction: &str) -> Option<Option<String>> {
    let text = instruction.trim();
    let bytes = text.as_bytes();
    if bytes.len() < 9 || !bytes[..9].eq_ignore_ascii_case(b"HYPERLINK") {
        return None;
    }
    let rest = &text[9..];
    if rest.starts_with(|character: char| !character.is_whitespace()) {
        return None;
    }
    let rest = rest.trim_start();
    let argument = if let Some(quoted) = rest.strip_prefix('"') {
        quoted.find('"').map(|end| &quoted[..end])
    } else {
        let end = rest
            .char_indices()
            .find(|(_, character)| character.is_whitespace() || *character == '\\')
            .map(|(index, _)| index)
            .unwrap_or(rest.len());
        (end > 0).then_some(&rest[..end])
    };
    let target = argument.map(str::trim).filter(|value| !value.is_empty());
    Some(match target {
        Some(value)
            if value.starts_with("http://")
                || value.starts_with("https://")
                || value.starts_with("mailto:") =>
        {
            Some(value.to_string())
        }
        _ => None,
    })
}

/// Keep the link label between brackets and outer spaces outside the link.
fn wrap_link(inner: String, target: &str) -> String {
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        return inner;
    }
    let leading = inner.len() - inner.trim_start().len();
    let trailing = inner.len() - inner.trim_end().len();
    let label = trimmed.replace('\n', " ");
    let escaped = target
        .replace(' ', "%20")
        .replace('(', "%28")
        .replace(')', "%29");
    format!(
        "{}[{}]({}){}",
        &inner[..leading],
        label,
        escaped,
        &inner[inner.len() - trailing..]
    )
}

struct FieldState {
    depth: usize,
    mode: FieldMode,
    instruction: String,
    content: String,
    open: Emphasis,
}

enum FieldMode {
    Instruction,
    Result { target: Option<String> },
}

enum FieldTarget {
    NotLink,
    Link(String),
    Unresolved,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CaptureKind {
    Footnote,
    Endnote,
    ListText,
    Annotation,
    AnnotationAuthor,
}

struct Capture {
    depth: usize,
    kind: CaptureKind,
    text: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ListDefMode {
    Table,
    Overrides,
}

#[derive(Clone, Copy)]
struct ListLevelInfo {
    nfc: i32,
    start: i32,
}

impl Default for ListLevelInfo {
    fn default() -> Self {
        Self { nfc: 0, start: 1 }
    }
}

#[derive(Clone, Copy)]
struct LegacyListInfo {
    bullet: bool,
    nfc: i32,
    start: i32,
    level: usize,
}

impl Default for LegacyListInfo {
    fn default() -> Self {
        Self {
            bullet: false,
            nfc: 0,
            start: 1,
            level: 0,
        }
    }
}

struct LegacyListDef {
    depth: usize,
    info: LegacyListInfo,
    recognized: bool,
    continuation: bool,
}

struct Parser<'a> {
    input: &'a [u8],
    index: usize,
    stack: Vec<Group>,
    uc: usize,
    skip_chars: usize,
    pending_ignorable: bool,
    emphasis: Emphasis,
    open_emphasis: Emphasis,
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
    merged_cells: bool,
    in_table: bool,
    table_rows: Vec<Vec<String>>,
    table_row: Vec<String>,
    object: Option<ObjectState>,
    object_index: usize,
    objects_failed: usize,
    embedded: EmbeddedStore,
    ocr_language: OcrLanguage,
    depth: usize,
    annotations_failed: usize,
    legacy_lists: usize,
    list_items: usize,
    footnotes: Vec<String>,
    endnotes: Vec<String>,
    comments: Vec<String>,
    pending_author: Option<String>,
    pending_date: Option<String>,
    capture: Option<Capture>,
    field: Option<FieldState>,
    pending_target: Option<FieldTarget>,
    links_extracted: usize,
    links_failed: usize,
    destination: Option<DestinationState>,
    headers: Vec<String>,
    footers: Vec<String>,
    textboxes: usize,
    seen_headers: HashSet<String>,
    seen_footers: HashSet<String>,
    list_def_mode: Option<ListDefMode>,
    list_def_depth: usize,
    current_list_levels: HashMap<u32, ListLevelInfo>,
    current_list_level: Option<u32>,
    current_list_id: Option<i32>,
    current_override_list_id: Option<i32>,
    list_defs: HashMap<i32, HashMap<u32, ListLevelInfo>>,
    list_overrides: HashMap<i32, i32>,
    current_ls: Option<i32>,
    list_level: usize,
    pending_list_label: String,
    list_counters: HashMap<(i32, usize), i32>,
    legacy_def: Option<LegacyListDef>,
    legacy_list: Option<LegacyListInfo>,
    codepage: Option<u32>,
}

impl<'a> Parser<'a> {
    fn new(input: &'a [u8], ocr_language: OcrLanguage, depth: usize) -> Self {
        Self {
            input,
            index: 0,
            stack: vec![Group {
                skip: false,
                uc: 1,
                emphasis: Emphasis::default(),
            }],
            uc: 1,
            skip_chars: 0,
            pending_ignorable: false,
            emphasis: Emphasis::default(),
            open_emphasis: Emphasis::default(),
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
            merged_cells: false,
            in_table: false,
            table_rows: Vec::new(),
            table_row: Vec::new(),
            object: None,
            object_index: 0,
            objects_failed: 0,
            embedded: EmbeddedStore::default(),
            ocr_language,
            depth,
            annotations_failed: 0,
            legacy_lists: 0,
            list_items: 0,
            footnotes: Vec::new(),
            endnotes: Vec::new(),
            comments: Vec::new(),
            pending_author: None,
            pending_date: None,
            capture: None,
            field: None,
            pending_target: None,
            links_extracted: 0,
            links_failed: 0,
            destination: None,
            headers: Vec::new(),
            footers: Vec::new(),
            textboxes: 0,
            seen_headers: HashSet::new(),
            seen_footers: HashSet::new(),
            list_def_mode: None,
            list_def_depth: 0,
            current_list_levels: HashMap::new(),
            current_list_level: None,
            current_list_id: None,
            current_override_list_id: None,
            list_defs: HashMap::new(),
            list_overrides: HashMap::new(),
            current_ls: None,
            list_level: 0,
            pending_list_label: String::new(),
            list_counters: HashMap::new(),
            legacy_def: None,
            legacy_list: None,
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
                        emphasis: self.emphasis,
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
                    let closing_capture = self
                        .capture
                        .as_ref()
                        .is_some_and(|capture| capture.depth == self.stack.len());
                    if closing_capture
                        && let Some(capture) = self.capture.take()
                    {
                        self.finish_capture(capture);
                    }
                    let closing_field = self
                        .field
                        .as_ref()
                        .is_some_and(|field| field.depth == self.stack.len());
                    if closing_field
                        && let Some(field) = self.field.take()
                    {
                        self.finish_field(field);
                    }
                    if self.list_def_mode.is_some() && self.list_def_depth == self.stack.len() {
                        self.finish_list_def();
                    }
                    if self
                        .legacy_def
                        .as_ref()
                        .is_some_and(|def| def.depth == self.stack.len())
                        && let Some(def) = self.legacy_def.take()
                    {
                        self.finish_legacy_def(def);
                    }
                    let closing_destination = self
                        .destination
                        .as_ref()
                        .is_some_and(|destination| destination.depth == self.stack.len());
                    if closing_destination
                        && let Some(destination) = self.destination.take()
                    {
                        self.finish_destination(destination);
                    }
                    if let Some(object) = self.object.as_mut() {
                        if object.class_depth == Some(self.stack.len()) {
                            object.class_depth = None;
                        }
                        if object.data_depth == Some(self.stack.len()) {
                            object.data_depth = None;
                        }
                    }
                    let closing_object = self
                        .object
                        .as_ref()
                        .is_some_and(|object| object.depth == self.stack.len());
                    if closing_object
                        && let Some(object) = self.object.take()
                    {
                        self.finish_object(object);
                    }
                    if self.stack.len() > 1 {
                        self.stack.pop();
                        if let Some(group) = self.stack.last() {
                            self.uc = group.uc;
                            self.emphasis = group.emphasis;
                        } else {
                            self.uc = 1;
                            self.emphasis = Emphasis::default();
                        }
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
                    if let Some(object) = self.object.as_mut() {
                        if object.class_depth.is_some() {
                            object.class.push(if byte < 0x80 {
                                byte as char
                            } else {
                                cp1252(byte)
                            });
                            continue;
                        }
                        if object.data_depth.is_some() {
                            if byte.is_ascii_hexdigit() {
                                if object.data_hex.len() < MAX_RTF_OBJECT_BYTES * 2 {
                                    object.data_hex.push(byte as char);
                                } else {
                                    object.too_large = true;
                                }
                            }
                            continue;
                        }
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
        self.flush_table();

        Ok(Parsed {
            blocks: self.blocks,
            paragraphs: self.paragraphs,
            headings: self.headings,
            images_failed: self.images_failed,
            image_files: self.image_files,
            image_paths: self.image_paths,
            tables: self.tables,
            merged_cells: self.merged_cells,
            objects_failed: self.objects_failed,
            embedded: self.embedded,
            annotations_failed: self.annotations_failed,
            legacy_lists: self.legacy_lists,
            list_items: self.list_items,
            links_extracted: self.links_extracted,
            links_failed: self.links_failed,
            footnotes: self.footnotes,
            endnotes: self.endnotes,
            comments: self.comments,
            headers: self.headers,
            footers: self.footers,
            textboxes: self.textboxes,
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
        if self.list_def_mode.is_some() {
            return;
        }
        self.push_formatted(character);
    }

    fn push_formatted(&mut self, character: char) {
        if let Some(capture) = self.capture.as_mut() {
            capture.text.push(character);
            return;
        }
        let emphasis = self.emphasis;
        if let Some(field) = self.field.as_mut() {
            let FieldState {
                mode,
                instruction,
                content,
                open,
                ..
            } = field;
            match mode {
                FieldMode::Instruction => instruction.push(character),
                FieldMode::Result { .. } => styled_push(content, open, character, emphasis),
            }
            return;
        }
        styled_push(
            &mut self.current,
            &mut self.open_emphasis,
            character,
            self.emphasis,
        );
    }

    fn close_styles(&mut self, styles: &[Style]) {
        close_styles_in(&mut self.current, styles);
    }

    fn close_emphasis(&mut self) {
        if self.open_emphasis.is_empty() {
            return;
        }
        let open = style_list(self.open_emphasis);
        self.close_styles(&open);
        self.open_emphasis = Emphasis::default();
    }

    fn set_emphasis(&mut self, emphasis: Emphasis) {
        self.emphasis = emphasis;
        if let Some(group) = self.stack.last_mut() {
            group.emphasis = emphasis;
        }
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
                if !matches!(
                    word.as_str(),
                    "footnote"
                        | "annotation"
                        | "atnauthor"
                        | "atndate"
                        | "listtext"
                        | "pntext"
                        | "listtable"
                        | "listoverridetable"
                        | "objclass"
                        | "objdata"
                        | "shpinst"
                        | "pn"
                        | "fldinst"
                        | "fldrslt"
                ) {
                    self.mark_group_skipped();
                }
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

        if self.capture.is_some() {
            if self.skipped() {
                return;
            }
            self.capture_word(word, param);
            return;
        }
        if self.list_def_mode.is_some() {
            if self.skipped() {
                return;
            }
            self.list_def_word(word, param);
            return;
        }
        if self.legacy_def.is_some() {
            self.legacy_word(word, param);
            return;
        }
        if self.field.is_some() {
            self.field_word(word, param);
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
            if word == "bin" {
                self.skip_binary(param);
            }
            return;
        }

        match word {
            "par" | "sect" | "page" => self.end_paragraph(),
            "line" => self.push('\n'),
            "tab" => self.push('\t'),
            "uc" => self.set_uc(param),
            "u" => self.push_unicode(param),
            "plain" => self.set_emphasis(Emphasis::default()),
            "b" => {
                let mut next = self.emphasis;
                next.bold = param != Some(0);
                self.set_emphasis(next);
            }
            "i" => {
                let mut next = self.emphasis;
                next.italic = param != Some(0);
                self.set_emphasis(next);
            }
            "strike" | "striked" => {
                let mut next = self.emphasis;
                next.strike = param != Some(0);
                self.set_emphasis(next);
            }
            "ansicpg" => self.codepage = param.and_then(|value| u32::try_from(value).ok()),
            "outlinelevel" => {
                if let Some(level) = param
                    && (0..=8).contains(&level)
                {
                    self.heading = Some(level as usize + 1);
                }
            }
            "pard" => {
                self.heading = None;
                self.current_ls = None;
                self.list_level = 0;
                self.pending_list_label.clear();
                self.legacy_list = None;
                self.in_table = false;
            }
            "pict" => self.begin_pict(),
            "object" => self.begin_object(),
            "objclass" => {
                if let Some(object) = self.object.as_mut()
                    && object.class_depth.is_none()
                {
                    object.class_depth = Some(self.stack.len());
                }
            }
            "objdata" => {
                let start = self
                    .object
                    .as_ref()
                    .is_some_and(|object| object.data_depth.is_none());
                if start {
                    if let Some(object) = self.object.as_mut() {
                        object.data_depth = Some(self.stack.len());
                    }
                    self.mark_group_skipped();
                }
            }
            "field" => self.pending_target = None,
            "fldinst" => self.begin_field_instruction(),
            "fldrslt" => self.begin_field_result(),
            "footnote" => self.begin_capture(CaptureKind::Footnote),
            "listtext" | "pntext" => self.begin_capture(CaptureKind::ListText),
            "listtable" => self.begin_list_def(ListDefMode::Table),
            "listoverridetable" => self.begin_list_def(ListDefMode::Overrides),
            "annotation" => self.begin_capture(CaptureKind::Annotation),
            "atnauthor" => self.begin_capture(CaptureKind::AnnotationAuthor),
            "atndate" => {
                if let Some(date) = self.read_dttm(param) {
                    self.pending_date = Some(date);
                }
                self.mark_group_skipped();
            }
            "atnid" | "atnref" | "atnparent" | "atntime" | "atnicn" => {
                self.mark_group_skipped()
            }
            "header" | "headerl" | "headerr" | "headerf" => {
                self.begin_destination(HeaderFooterKind::Header)
            }
            "footer" | "footerl" | "footerr" | "footerf" => {
                self.begin_destination(HeaderFooterKind::Footer)
            }
            "sp" | "sn" | "sv" | "shprslt" => self.mark_group_skipped(),
            "shptxt" => self.textboxes += 1,
            "trowd" => {}
            "clmgf" | "clmrg" | "clvmgf" | "clvmrg" => self.merged_cells = true,
            "intbl" => self.in_table = true,
            "ls" => {
                if let Some(value) = param {
                    self.current_ls = (value > 0).then_some(value);
                }
            }
            "ilvl" => {
                if let Some(value) = param {
                    self.list_level = value.clamp(0, 8) as usize;
                }
            }
            "pn" => {
                self.mark_group_skipped();
                if self.legacy_def.is_none() {
                    self.legacy_def = Some(LegacyListDef {
                        depth: self.stack.len(),
                        info: LegacyListInfo::default(),
                        recognized: false,
                        continuation: false,
                    });
                }
            }
            "cell" => {
                if self.in_table || !self.table_row.is_empty() {
                    self.close_emphasis();
                    let text = collapse_whitespace(&self.current);
                    self.table_row.push(text);
                    self.current.clear();
                }
            }
            "row" => {
                if self.in_table || !self.table_row.is_empty() || !self.current.trim().is_empty() {
                    if !self.current.trim().is_empty() {
                        self.close_emphasis();
                        let text = collapse_whitespace(&self.current);
                        self.table_row.push(text);
                        self.current.clear();
                    }
                    if !self.table_row.is_empty() {
                        self.table_rows.push(std::mem::take(&mut self.table_row));
                    }
                    self.in_table = false;
                    self.heading = None;
                    self.current_ls = None;
                    self.list_level = 0;
                    self.pending_list_label.clear();
                    self.legacy_list = None;
                }
            }
            "bin" => self.skip_binary(param),
            _ => {}
        }
    }

    fn set_uc(&mut self, param: Option<i32>) {
        if let Some(count) = param {
            let count = count.clamp(0, 16) as usize;
            self.uc = count;
            if let Some(group) = self.stack.last_mut() {
                group.uc = count;
            }
        }
    }

    fn push_unicode(&mut self, param: Option<i32>) {
        if let Some(code) = param {
            let code = if code < 0 {
                code.saturating_add(65536)
            } else {
                code
            };
            if let Some(character) = char::from_u32(code as u32) {
                self.push_formatted(character);
            }
            self.skip_chars = self.uc;
        }
    }

    fn skip_binary(&mut self, param: Option<i32>) {
        if let Some(count) = param {
            self.index = self
                .index
                .saturating_add(usize::try_from(count.max(0)).unwrap_or(0))
                .min(self.input.len());
        }
    }

    fn begin_capture(&mut self, kind: CaptureKind) {
        if self.capture.is_some() {
            return;
        }
        self.capture = Some(Capture {
            depth: self.stack.len(),
            kind,
            text: String::new(),
        });
    }

    /// Read the DTTM value of `\atndate`. Word writes it after a space as
    /// text (for example `{\*\atndate 669835992}`); other writers attach it
    /// as the control word parameter.
    fn read_dttm(&mut self, param: Option<i32>) -> Option<String> {
        if let Some(value) = param {
            return decode_dttm(value);
        }
        let start = self.index;
        let mut end = start;
        while end < self.input.len() && self.input[end].is_ascii_digit() {
            end += 1;
        }
        if end == start {
            return None;
        }
        let digits = std::str::from_utf8(&self.input[start..end]).ok()?;
        self.index = end;
        digits.parse::<i32>().ok().and_then(decode_dttm)
    }

    fn capture_word(&mut self, word: &str, param: Option<i32>) {
        match word {
            "par" | "sect" | "page" | "row" => self.end_paragraph(),
            "line" => self.push('\n'),
            "tab" => self.push('\t'),
            "uc" => self.set_uc(param),
            "u" => self.push_unicode(param),
            "cell" => self.push_str(" | "),
            "ftnalt" => {
                if let Some(capture) = self.capture.as_mut()
                    && capture.kind == CaptureKind::Footnote
                {
                    capture.kind = CaptureKind::Endnote;
                }
            }
            "chftn" | "chatn" => {}
            "bin" => self.skip_binary(param),
            "atndate" => {
                if let Some(date) = self.read_dttm(param) {
                    self.pending_date = Some(date);
                }
                self.mark_group_skipped();
            }
            "footnote"
            | "annotation"
            | "atnid"
            | "atnauthor"
            | "atnref"
            | "atnparent"
            | "atntime"
            | "atnicn"
            | "atrfstart"
            | "atrfend"
            | "pict"
            | "object"
            | "objdata"
            | "fldinst"
            | "listtext"
            | "pntext"
            | "listtable"
            | "listoverridetable" => self.mark_group_skipped(),
            _ => {
                if is_skipped_destination(word) {
                    self.mark_group_skipped();
                }
            }
        }
    }

    fn finish_capture(&mut self, capture: Capture) {
        let text = collapse_whitespace(&capture.text);
        match capture.kind {
            CaptureKind::ListText => self.pending_list_label = text,
            CaptureKind::Footnote => {
                if !text.is_empty() {
                    self.footnotes.push(text);
                    let marker = format!("[^{}]", self.footnotes.len());
                    self.current.push_str(&marker);
                }
            }
            CaptureKind::Endnote => {
                if !text.is_empty() {
                    self.endnotes.push(text);
                    let marker = format!("[^e{}]", self.endnotes.len());
                    self.current.push_str(&marker);
                }
            }
            CaptureKind::AnnotationAuthor => {
                if !text.is_empty() {
                    self.pending_author = Some(text);
                }
            }
            CaptureKind::Annotation => {
                let author = self.pending_author.take().filter(|value| !value.is_empty());
                let date = self.pending_date.take();
                if text.is_empty() {
                    self.annotations_failed += 1;
                    return;
                }
                let mut head = String::new();
                if let Some(author) = author {
                    head.push_str(&author);
                }
                if let Some(date) = date {
                    if !head.is_empty() {
                        head.push(' ');
                    }
                    head.push('(');
                    head.push_str(&date);
                    head.push(')');
                }
                let body = if head.is_empty() {
                    text
                } else {
                    format!("{head}: {text}")
                };
                self.comments.push(body);
                let marker = format!("[^c{}]", self.comments.len());
                self.current.push_str(&marker);
            }
        }
    }

    fn begin_field_instruction(&mut self) {
        if self.field.is_some() {
            self.mark_group_skipped();
            return;
        }
        self.field = Some(FieldState {
            depth: self.stack.len(),
            mode: FieldMode::Instruction,
            instruction: String::new(),
            content: String::new(),
            open: Emphasis::default(),
        });
    }

    fn begin_field_result(&mut self) {
        if self.field.is_some() {
            return;
        }
        let target = match self.pending_target.take() {
            Some(FieldTarget::Link(target)) => Some(target),
            _ => None,
        };
        self.field = Some(FieldState {
            depth: self.stack.len(),
            mode: FieldMode::Result { target },
            instruction: String::new(),
            content: String::new(),
            open: Emphasis::default(),
        });
    }

    fn field_word(&mut self, word: &str, param: Option<i32>) {
        let instruction = self
            .field
            .as_ref()
            .is_some_and(|field| matches!(field.mode, FieldMode::Instruction));
        if word == "fldinst" {
            self.mark_group_skipped();
            return;
        }
        if word == "fldrslt" {
            return;
        }
        match word {
            "bin" => self.skip_binary(param),
            "uc" => self.set_uc(param),
            "u" => self.push_unicode(param),
            "tab" => self.push('\t'),
            "line" => self.push('\n'),
            _ if instruction => {}
            "plain" => self.set_emphasis(Emphasis::default()),
            "b" => {
                let mut next = self.emphasis;
                next.bold = param != Some(0);
                self.set_emphasis(next);
            }
            "i" => {
                let mut next = self.emphasis;
                next.italic = param != Some(0);
                self.set_emphasis(next);
            }
            "strike" | "striked" => {
                let mut next = self.emphasis;
                next.strike = param != Some(0);
                self.set_emphasis(next);
            }
            _ => {}
        }
    }

    fn finish_field(&mut self, field: FieldState) {
        let FieldState {
            mode,
            instruction,
            mut content,
            open,
            ..
        } = field;
        match mode {
            FieldMode::Instruction => {
                let target = match parse_hyperlink(&instruction) {
                    None => FieldTarget::NotLink,
                    Some(Some(target)) => FieldTarget::Link(target),
                    Some(None) => {
                        self.links_failed += 1;
                        FieldTarget::Unresolved
                    }
                };
                self.pending_target = Some(target);
            }
            FieldMode::Result { target } => {
                let open = style_list(open);
                if !open.is_empty() {
                    close_styles_in(&mut content, &open);
                }
                match target {
                    Some(target) if !content.trim().is_empty() => {
                        self.links_extracted += 1;
                        self.current.push_str(&wrap_link(content, &target));
                    }
                    _ => self.current.push_str(&content),
                }
            }
        }
    }

    fn begin_list_def(&mut self, mode: ListDefMode) {
        if self.list_def_mode.is_some() {
            return;
        }
        self.list_def_mode = Some(mode);
        self.list_def_depth = self.stack.len();
        self.current_list_levels.clear();
        self.current_list_level = None;
        self.current_list_id = None;
        self.current_override_list_id = None;
    }

    fn list_def_word(&mut self, word: &str, param: Option<i32>) {
        let Some(mode) = self.list_def_mode else {
            return;
        };
        match mode {
            ListDefMode::Table => match word {
                "list" => {
                    self.current_list_levels.clear();
                    self.current_list_level = None;
                    self.current_list_id = None;
                }
                "listlevel" => {
                    let level = self
                        .current_list_level
                        .map(|level| level.saturating_add(1))
                        .unwrap_or(0);
                    self.current_list_level = Some(level);
                    self.current_list_levels
                        .insert(level, ListLevelInfo::default());
                }
                "levelnfc" | "levelnfcn" => {
                    if let (Some(level), Some(value)) = (self.current_list_level, param)
                        && let Some(info) = self.current_list_levels.get_mut(&level)
                    {
                        info.nfc = value;
                    }
                }
                "levelstartat" => {
                    if let (Some(level), Some(value)) = (self.current_list_level, param)
                        && let Some(info) = self.current_list_levels.get_mut(&level)
                    {
                        info.start = value.max(1);
                    }
                }
                "listid" => {
                    if let Some(id) = param {
                        self.current_list_id = Some(id);
                        self.list_defs
                            .insert(id, self.current_list_levels.clone());
                    }
                }
                _ => {}
            },
            ListDefMode::Overrides => match word {
                "listoverride" => self.current_override_list_id = None,
                "listid" => self.current_override_list_id = param,
                "ls" => {
                    if let (Some(ls), Some(list_id)) = (param, self.current_override_list_id)
                        && ls > 0
                    {
                        self.list_overrides.insert(ls, list_id);
                    }
                }
                _ => {}
            },
        }
    }

    fn finish_list_def(&mut self) {
        self.list_def_mode = None;
        self.list_def_depth = 0;
        self.current_list_levels.clear();
        self.current_list_level = None;
        self.current_list_id = None;
        self.current_override_list_id = None;
    }

    fn legacy_word(&mut self, word: &str, param: Option<i32>) {
        let Some(def) = self.legacy_def.as_mut() else {
            return;
        };
        match word {
            "pnlvlblt" => {
                def.info.bullet = true;
                def.info.nfc = 23;
                def.recognized = true;
            }
            "pnlvlbody" => {
                def.info.bullet = false;
                def.recognized = true;
            }
            "pnlvlcont" => {
                def.continuation = true;
                def.recognized = true;
            }
            "pnlvl" => {
                if let Some(level) = param {
                    def.info.level = (level - 1).clamp(0, 8) as usize;
                }
                def.recognized = true;
            }
            "pndec" | "pnord" | "pnordt" | "pncard" => {
                def.info.bullet = false;
                def.info.nfc = 0;
                def.recognized = true;
            }
            "pnucrm" => {
                def.info.bullet = false;
                def.info.nfc = 1;
                def.recognized = true;
            }
            "pnlcrm" => {
                def.info.bullet = false;
                def.info.nfc = 2;
                def.recognized = true;
            }
            "pnucltr" => {
                def.info.bullet = false;
                def.info.nfc = 3;
                def.recognized = true;
            }
            "pnlcltr" => {
                def.info.bullet = false;
                def.info.nfc = 4;
                def.recognized = true;
            }
            "pnstart" => {
                if let Some(start) = param {
                    def.info.start = start.max(1);
                }
                def.recognized = true;
            }
            _ => {}
        }
    }

    fn finish_legacy_def(&mut self, def: LegacyListDef) {
        if def.continuation {
            self.legacy_list = None;
            return;
        }
        if def.recognized {
            self.legacy_list = Some(def.info);
        } else {
            self.legacy_lists += 1;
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

    fn current_list_level_info(&self) -> Option<ListLevelInfo> {
        let ls = self.current_ls?;
        let list_id = self.list_overrides.get(&ls).copied().unwrap_or(ls);
        self.list_defs
            .get(&list_id)
            .and_then(|levels| levels.get(&(self.list_level as u32)))
            .copied()
    }

    fn list_marker(&mut self, label: &str) -> Option<String> {
        let info = self.current_list_level_info();
        let legacy = self.legacy_list;
        if label.is_empty()
            && self.current_ls.is_none()
            && self.list_level == 0
            && info.is_none()
            && legacy.is_none()
        {
            return None;
        }
        let level = legacy.map(|item| item.level).unwrap_or(self.list_level).min(8);
        let indent = "  ".repeat(level);
        let marker = if !label.is_empty() {
            if is_bullet_label(label) {
                "-".to_string()
            } else {
                label.to_string()
            }
        } else {
            let info = match legacy {
                Some(item) => ListLevelInfo {
                    nfc: if item.bullet { 23 } else { item.nfc },
                    start: item.start,
                },
                None => info.unwrap_or_default(),
            };
            if info.nfc == 23 || info.nfc == 255 {
                "-".to_string()
            } else {
                let ls = self.current_ls.unwrap_or(0);
                for deeper in (level + 1)..=8 {
                    self.list_counters.remove(&(ls, deeper));
                }
                let counter = self
                    .list_counters
                    .entry((ls, level))
                    .or_insert(info.start.max(1));
                let number = *counter;
                *counter = counter.saturating_add(1);
                format_list_number(info.nfc, number)
            }
        };
        Some(format!("{indent}{marker}"))
    }

    fn begin_object(&mut self) {
        if self.object.is_some() {
            return;
        }
        self.object = Some(ObjectState {
            depth: self.stack.len(),
            class: String::new(),
            class_depth: None,
            data_depth: None,
            data_hex: String::new(),
            too_large: false,
        });
    }

    fn finish_object(&mut self, object: ObjectState) {
        if object.too_large || object.data_hex.is_empty() {
            self.objects_failed += 1;
            return;
        }
        let raw = decode_hex(&object.data_hex);
        let Some(payload) = parse_ole1_embedded(&raw) else {
            self.objects_failed += 1;
            return;
        };
        self.object_index += 1;
        let index = self.object_index;
        let class = collapse_whitespace(&object.class);
        let prog_id = (!class.is_empty()).then_some(class.as_str());
        let source = format!("rtf-object-{index}");
        let file_name = format!("object-{index}.bin");
        match self.embedded.add_bytes(
            &source,
            &file_name,
            payload.data,
            prog_id,
            self.ocr_language,
            self.depth,
        ) {
            EmbeddedOutcome::Added { markdown } => {
                if !self.current.is_empty()
                    && !self.current.ends_with(' ')
                    && !self.current.ends_with('\n')
                {
                    self.current.push(' ');
                }
                self.current.push_str(&markdown);
            }
            EmbeddedOutcome::Skipped | EmbeddedOutcome::Missing => {}
        }
    }

    fn begin_destination(&mut self, kind: HeaderFooterKind) {
        if self.destination.is_some() {
            self.mark_group_skipped();
            return;
        }
        self.end_paragraph();
        self.flush_table();
        self.destination = Some(DestinationState {
            depth: self.stack.len(),
            kind,
            saved_current: std::mem::take(&mut self.current),
            saved_heading: self.heading.take(),
            saved_blocks: std::mem::take(&mut self.blocks),
            saved_paragraphs: self.paragraphs,
            saved_headings: self.headings,
            saved_list_items: self.list_items,
            saved_tables: self.tables,
            saved_in_table: self.in_table,
            saved_table_rows: std::mem::take(&mut self.table_rows),
            saved_table_row: std::mem::take(&mut self.table_row),
            saved_pending_list_label: std::mem::take(&mut self.pending_list_label),
            saved_current_ls: self.current_ls.take(),
            saved_list_level: self.list_level,
            saved_list_counters: std::mem::take(&mut self.list_counters),
        });
        self.paragraphs = 0;
        self.headings = 0;
        self.list_items = 0;
        self.tables = 0;
        self.in_table = false;
        self.list_level = 0;
    }

    fn finish_destination(&mut self, destination: DestinationState) {
        self.end_paragraph();
        self.flush_table();
        let blocks = std::mem::take(&mut self.blocks);
        let destination_tables = self.tables;
        self.current = destination.saved_current;
        self.heading = destination.saved_heading;
        self.blocks = destination.saved_blocks;
        self.paragraphs = destination.saved_paragraphs;
        self.headings = destination.saved_headings;
        self.list_items = destination.saved_list_items;
        self.tables = destination.saved_tables + destination_tables;
        self.in_table = destination.saved_in_table;
        self.table_rows = destination.saved_table_rows;
        self.table_row = destination.saved_table_row;
        self.pending_list_label = destination.saved_pending_list_label;
        self.current_ls = destination.saved_current_ls;
        self.list_level = destination.saved_list_level;
        self.list_counters = destination.saved_list_counters;
        if blocks.is_empty() {
            return;
        }
        let key = blocks.join("\n\n");
        if key.trim().is_empty() {
            return;
        }
        match destination.kind {
            HeaderFooterKind::Header => {
                if self.seen_headers.insert(key.clone()) {
                    self.headers.push(key);
                }
            }
            HeaderFooterKind::Footer => {
                if self.seen_footers.insert(key.clone()) {
                    self.footers.push(key);
                }
            }
        }
    }

    fn flush_table(&mut self) {
        if !self.in_table && self.table_row.is_empty() && self.table_rows.is_empty() {
            return;
        }
        if self.in_table && !self.current.trim().is_empty() {
            self.close_emphasis();
            let text = collapse_whitespace(&self.current);
            self.table_row.push(text);
            self.current.clear();
        }
        if !self.table_row.is_empty() {
            self.table_rows.push(std::mem::take(&mut self.table_row));
        }
        if self.table_rows.is_empty() {
            self.in_table = false;
            return;
        }
        let rows = std::mem::take(&mut self.table_rows);
        let rendered = markdown_table(&rows);
        if !rendered.is_empty() {
            self.blocks.push(rendered);
            self.tables += 1;
        }
        self.in_table = false;
    }

    fn end_paragraph(&mut self) {
        if self.capture.is_some() {
            self.skip_chars = 0;
            if let Some(capture) = self.capture.as_mut()
                && !capture.text.is_empty()
                && !capture.text.ends_with(char::is_whitespace)
            {
                capture.text.push(' ');
            }
            return;
        }
        self.skip_chars = 0;
        self.close_emphasis();
        if self.in_table {
            if !self.current.trim().is_empty() && !self.current.ends_with(char::is_whitespace) {
                self.current.push(' ');
            }
            return;
        }
        self.flush_table();
        let text = self
            .current
            .lines()
            .map(str::trim)
            .collect::<Vec<_>>()
            .join("\n");
        let text = text.trim();
        let list_label = std::mem::take(&mut self.pending_list_label);
        let mut list_item = false;

        if !text.is_empty() {
            if let Some(level) = self.heading.take() {
                self.blocks
                    .push(format!("{} {}", "#".repeat(level.min(6)), text));
                self.headings += 1;
            } else if let Some(marker) = self.list_marker(&list_label) {
                self.blocks.push(format!("{marker} {text}"));
                self.list_items += 1;
                list_item = true;
            } else {
                self.blocks.push(text.to_string());
            }
            self.paragraphs += 1;
        }
        let had_legacy = self.legacy_list.take().is_some();
        if !list_item && (had_legacy || list_label.is_empty()) && self.current_ls.is_none() {
            self.list_counters.retain(|(ls, _), _| *ls != 0);
        }

        self.heading = None;
        self.current.clear();
        self.pending_list_label.clear();
    }
}

fn is_skipped_destination(word: &str) -> bool {
    matches!(
        word,
        "fonttbl"
            | "colortbl"
            | "stylesheet"
            | "info"
            | "generator"
            | "xmlnstbl"
            | "latentstyles"
            | "rsidtbl"
            | "filetbl"
            | "revtbl"
            | "themedata"
            | "datastore"
            | "colorschememapping"
            | "bkmkstart"
            | "bkmkend"
            | "pntxta"
            | "pntxtb"
    )
}

/// Decode an RTF DTTM value (date and time packed in 32 bits) to ISO 8601.
fn decode_dttm(value: i32) -> Option<String> {
    let bits = value as u32;
    let minute = bits & 0x3F;
    let hour = (bits >> 6) & 0x1F;
    let day = (bits >> 11) & 0x1F;
    let month = (bits >> 16) & 0x0F;
    let year = 1900 + ((bits >> 20) & 0x1FF);
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || year > 9999
    {
        return None;
    }
    Some(format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:00"
    ))
}

fn collapse_whitespace(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_bullet_label(label: &str) -> bool {
    let mut chars = label.trim().chars();
    match (chars.next(), chars.next()) {
        (Some(character), None) => !character.is_ascii_digit(),
        _ => false,
    }
}

fn format_list_number(nfc: i32, number: i32) -> String {
    let number = number.max(1) as u32;
    let label = match nfc {
        1 => roman_numeral(number),
        2 => roman_numeral(number).to_ascii_lowercase(),
        3 => alpha_label(number),
        4 => alpha_label(number).to_ascii_lowercase(),
        _ => return format!("{number}."),
    };
    format!("{label}.")
}

struct Ole1Embedded {
    data: Vec<u8>,
}

fn parse_ole1_embedded(bytes: &[u8]) -> Option<Ole1Embedded> {
    let mut index = 0usize;
    let version = read_u32_le(bytes, &mut index)?;
    let format_id = read_u32_le(bytes, &mut index)?;
    if version != 0x0000_0501 || format_id != 2 {
        return None;
    }
    let class_len = read_u32_le(bytes, &mut index)? as usize;
    if class_len > 1024 {
        return None;
    }
    let class_end = index.checked_add(class_len)?;
    bytes.get(index..class_end)?;
    index = class_end;
    for _ in 0..2 {
        let name_len = read_u32_le(bytes, &mut index)? as usize;
        let name_end = index.checked_add(name_len)?;
        bytes.get(index..name_end)?;
        index = name_end;
    }
    let data_size = read_u32_le(bytes, &mut index)? as usize;
    if data_size == 0 || data_size > MAX_RTF_OBJECT_BYTES {
        return None;
    }
    let end = index.checked_add(data_size)?;
    let data = bytes.get(index..end)?.to_vec();
    Some(Ole1Embedded { data })
}

fn read_u32_le(bytes: &[u8], index: &mut usize) -> Option<u32> {
    let start = *index;
    let end = start.checked_add(4)?;
    let slice = bytes.get(start..end)?;
    *index = end;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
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
        let converted = convert(rtf, OcrLanguage::default()).unwrap();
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
    fn extracts_tables_and_reports_skipped_images() {
        let rtf = br"{\rtf1\ansi Halo\par{\pict\pngblip 89504e47}\trowd\pard\intbl A\cell B\cell\row\pard\intbl 1\cell 2\cell\row\pard Selesai\par}";
        let converted = convert(rtf, OcrLanguage::default()).unwrap();
        let content = String::from_utf8(converted.files[0].bytes.clone()).unwrap();
        assert_eq!(
            content,
            "Halo\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n\nSelesai\n"
        );
        let codes: Vec<&str> = converted
            .warnings
            .iter()
            .map(|warning| warning.code.as_str())
            .collect();
        assert!(codes.contains(&"IMAGES_NOT_EXTRACTED"), "{codes:?}");
        assert!(!codes.contains(&"TABLES_FLATTENED"), "{codes:?}");
    }

    #[test]
    fn extracts_inline_emphasis_and_resets() {
        let rtf = br"{\rtf1\ansi Halo {\b tebal} dan {\i miring} serta {\strike hapus}.\par
{\b\i tebal miring}\par
\b Tebal \b0 biasa\par
{\b Tebal }kembali\par
}";
        let converted = convert(rtf, OcrLanguage::default()).unwrap();
        let content = String::from_utf8(converted.files[0].bytes.clone()).unwrap();
        assert_eq!(
            content,
            "Halo **tebal** dan *miring* serta ~~hapus~~.\n\n***tebal miring***\n\n**Tebal** biasa\n\n**Tebal** kembali\n"
        );
        assert!(converted.warnings.is_empty(), "{:?}", converted.warnings);
    }

    #[test]
    fn extracts_text_boxes_without_shape_properties() {
        let rtf = br"{\rtf1\ansi Isi utama.\par
{\shp{\*\shpinst\shpleft0{\sp{\sn shapeType}{\sv 202}}{\sp{\sn name}{\sv Jangan}}{\shptxt \pard\plain Teks kotak\par Baris dua\par }}{\shprslt{\*\do{\dptxbxtext Jangan dobel}}}}
}";
        let converted = convert(rtf, OcrLanguage::default()).unwrap();
        let content = String::from_utf8(converted.files[0].bytes.clone()).unwrap();
        assert_eq!(content, "Isi utama.\n\nTeks kotak\n\nBaris dua\n");
        assert!(!content.contains("202"), "{content}");
        assert!(!content.contains("Jangan"), "{content}");
        assert!(converted.warnings.is_empty(), "{:?}", converted.warnings);
        assert!(
            converted
                .summary
                .iter()
                .any(|line| line == "Text boxes extracted: 1."),
            "{:?}",
            converted.summary
        );
    }

    #[test]
    fn extracts_headers_and_footers() {
        let rtf = br"{\rtf1\ansi Isi\par{\header Halaman\par}{\headerr Halaman\par}{\footer Rahasia\par}}";
        let converted = convert(rtf, OcrLanguage::default()).unwrap();
        let content = String::from_utf8(converted.files[0].bytes.clone()).unwrap();
        assert_eq!(
            content,
            "Isi\n\n## Header\n\nHalaman\n\n## Footer\n\nRahasia\n"
        );
        assert!(converted.warnings.is_empty(), "{:?}", converted.warnings);
        assert!(
            converted
                .summary
                .iter()
                .any(|line| line == "Headers extracted: 1, footers extracted: 1."),
            "{:?}",
            converted.summary
        );
    }

    #[test]
    fn warns_about_invalid_embedded_objects() {
        let rtf = br"{\rtf1\ansi Sebelum {\object\objemb{\*\objclass Package}{\*\objdata 01050000}}Sesudah\par}";
        let converted = convert(rtf, OcrLanguage::default()).unwrap();
        let content = String::from_utf8(converted.files[0].bytes.clone()).unwrap();
        assert_eq!(content, "Sebelum Sesudah\n");
        assert!(
            converted
                .warnings
                .iter()
                .any(|warning| warning.code == "OBJECTS_NOT_EXTRACTED"),
            "{:?}",
            converted.warnings
        );
    }

    #[test]
    fn warns_about_merged_table_cells() {
        let rtf = br"{\rtf1\ansi\trowd\clmgf\cellx100\clmrg\cellx200\pard\intbl Total\cell\cell\row\pard\intbl A\cell 1\cell\row}";
        let converted = convert(rtf, OcrLanguage::default()).unwrap();
        let content = String::from_utf8(converted.files[0].bytes.clone()).unwrap();
        assert_eq!(content, "| Total |  |\n| --- | --- |\n| A | 1 |\n");
        assert!(
            converted
                .warnings
                .iter()
                .any(|warning| warning.code == "MERGED_CELLS_FLATTENED"),
            "{:?}",
            converted.warnings
        );
    }

    #[test]
    fn keeps_fallback_list_numbering() {
        let rtf = br"{\rtf1\ansi\pard\ls1\ilvl0 Butir satu\par}";
        let converted = convert(rtf, OcrLanguage::default()).unwrap();
        let content = String::from_utf8(converted.files[0].bytes.clone()).unwrap();
        assert_eq!(content, "1. Butir satu\n");
        assert!(
            converted
                .warnings
                .iter()
                .all(|warning| warning.code != "LIST_NUMBERING_NOT_EXTRACTED"),
            "{:?}",
            converted.warnings
        );
    }

    #[test]
    fn rejects_files_without_a_header() {
        assert!(matches!(
            convert(b"just text", OcrLanguage::default()),
            Err(ConvertError::InvalidRtf { .. })
        ));
        assert!(matches!(
            convert(br"{\rtf1 open", OcrLanguage::default()),
            Err(ConvertError::InvalidRtf { .. })
        ));
    }
}
