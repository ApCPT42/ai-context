use std::collections::{HashMap, HashSet};
use std::io::Cursor;

use serde_json::json;
use zip::ZipArchive;

use super::charts::parse_chart;
use super::embedded::{EmbeddedOutcome, EmbeddedStore};
use super::smartart::parse_diagram;
use crate::converters::{
    Converted, OutputFile, alpha_label, artifact, markdown_table, roman_numeral, warning,
};
use crate::error::ConvertError;
use crate::manifest::OcrLanguage;
use crate::ooxml::{self, MediaOutcome, MediaStore};
use crate::xmltree::{self, Element, Node};

/// Convert one DOCX document into Markdown, tables, and images.
pub(crate) fn convert(bytes: &[u8], ocr_language: OcrLanguage) -> Result<Converted, ConvertError> {
    convert_at_depth(bytes, ocr_language, 0)
}

pub(crate) fn convert_at_depth(
    bytes: &[u8],
    ocr_language: OcrLanguage,
    depth: usize,
) -> Result<Converted, ConvertError> {
    let mut zip = ZipArchive::new(Cursor::new(bytes))
        .map_err(|error| invalid(&format!("file is not a readable ZIP archive: {error}")))?;

    let document_xml = ooxml::part_text(&mut zip, "word/document.xml")
        .map_err(|error| invalid(&error))?
        .ok_or_else(|| invalid("word/document.xml is missing; this is not a DOCX document"))?;
    let root = xmltree::parse(&document_xml)
        .map_err(|error| invalid(&format!("word/document.xml is not valid XML: {error}")))?;
    let body = root
        .child("document")
        .and_then(|document| document.child("body"))
        .ok_or_else(|| invalid("the document has no body"))?;

    let (styles, style_numbering) = read_styles(&mut zip)?;
    let numbering = read_numbering(&mut zip)?;
    let rels = ooxml::relationships(&mut zip, "word/document.xml")
        .map_err(|error| invalid(&error))?;
    let macro_present = zip.file_names().any(|name| name == "word/vbaProject.bin");
    let footnotes = read_notes(&mut zip, "word/footnotes.xml", "footnotes", "footnote")?;
    let endnotes = read_notes(&mut zip, "word/endnotes.xml", "endnotes", "endnote")?;
    let comments = read_comments(&mut zip)?;
    let mut bookmarks = HashSet::new();
    collect_bookmarks(body, &mut bookmarks);

    let mut renderer = Renderer {
        styles,
        style_numbering,
        numbering,
        list_counters: HashMap::new(),
        non_decimal_lists: 0,
        rels,
        bookmarks,
        links_extracted: 0,
        links_failed: 0,
        footnotes,
        endnotes,
        note_numbers: HashMap::new(),
        note_order: Vec::new(),
        comments,
        comment_numbers: HashMap::new(),
        comment_order: Vec::new(),
        part: "word/document.xml".to_string(),
        media: MediaStore::default(),
        blocks: Vec::new(),
        paragraphs: 0,
        tables: 0,
        chart_files: Vec::new(),
        chart_paths: Vec::new(),
        chart_failures: 0,
        smartart_count: 0,
        smartart_failures: 0,
        embedded: EmbeddedStore::default(),
        ocr_language,
        depth,
        missing_images: 0,
        merged_cells: false,
        nested_tables: 0,
    };
    renderer.container(&mut zip, body)?;
    let header_parts = referenced_header_footer_parts(
        body,
        &renderer.rels,
        "headerReference",
        "/header",
    );
    let footer_parts = referenced_header_footer_parts(
        body,
        &renderer.rels,
        "footerReference",
        "/footer",
    );
    let mut header_blocks: Vec<String> = Vec::new();
    let mut footer_blocks: Vec<String> = Vec::new();
    let mut headers_extracted = 0usize;
    let mut footers_extracted = 0usize;
    let mut header_footer_failures = 0usize;
    for part in &header_parts {
        match renderer.render_part(&mut zip, part) {
            Ok(blocks) if !blocks.is_empty() => {
                headers_extracted += 1;
                header_blocks.extend(blocks);
            }
            Ok(_) => {}
            Err(_) => header_footer_failures += 1,
        }
    }
    for part in &footer_parts {
        match renderer.render_part(&mut zip, part) {
            Ok(blocks) if !blocks.is_empty() => {
                footers_extracted += 1;
                footer_blocks.extend(blocks);
            }
            Ok(_) => {}
            Err(_) => header_footer_failures += 1,
        }
    }

    let mut warnings = Vec::new();
    if renderer.non_decimal_lists > 0 {
        warnings.push(warning(
            "LIST_FORMAT_SIMPLIFIED",
            &format!(
                "{} ordered list item(s) use an unsupported number format; the list items were written with decimal numbers.",
                renderer.non_decimal_lists
            ),
        ));
    }
    if !renderer.chart_paths.is_empty() {
        warnings.push(warning(
            "CHART_RENDER_UNAVAILABLE",
            "Chart data was extracted, but the original chart image cannot be rendered.",
        ));
    }
    if renderer.chart_failures > 0 {
        warnings.push(warning(
            "CHARTS_NOT_EXTRACTED",
            &format!(
                "{} chart(s) could not be read; their surrounding text is kept.",
                renderer.chart_failures
            ),
        ));
    }
    if renderer.smartart_failures > 0 {
        warnings.push(warning(
            "SMARTART_NOT_EXTRACTED",
            &format!(
                "{} SmartArt diagram(s) could not be read; their text is missing.",
                renderer.smartart_failures
            ),
        ));
    }
    if renderer.embedded.skipped > 0 {
        warnings.push(warning(
            "EMBEDDED_OBJECTS_SKIPPED",
            &format!(
                "{} embedded object(s) could not be extracted (missing part, unreadable data, or over the size or count limit); their surrounding text is kept.",
                renderer.embedded.skipped
            ),
        ));
    }
    if renderer.embedded.not_converted > 0 {
        warnings.push(warning(
            "EMBEDDED_OBJECTS_NOT_CONVERTED",
            &format!(
                "{} embedded file(s) were copied to embeddings/ but not converted to text.",
                renderer.embedded.not_converted
            ),
        ));
    }
    warnings.extend(renderer.embedded.warnings.iter().cloned());
    if renderer.missing_images > 0 {
        warnings.push(warning(
            "IMAGE_NOT_EXTRACTED",
            &format!(
                "{} image reference(s) could not be resolved inside the document.",
                renderer.missing_images
            ),
        ));
    }
    if renderer.media.skipped > 0 {
        warnings.push(warning(
            "MEDIA_TYPE_SKIPPED",
            &format!(
                "{} embedded media file(s) have a type this stage does not copy.",
                renderer.media.skipped
            ),
        ));
    }
    if renderer.merged_cells {
        warnings.push(warning(
            "MERGED_CELLS_FLATTENED",
            "Merged table cells are written as separate cells; merge ranges are not kept.",
        ));
    }
    if renderer.nested_tables > 0 {
        warnings.push(warning(
            "NESTED_TABLE_FLATTENED",
            &format!(
                "{} nested table(s) were flattened into the containing cell; their table structure is not kept.",
                renderer.nested_tables
            ),
        ));
    }
    if header_footer_failures > 0 {
        warnings.push(warning(
            "HEADERS_FOOTERS_NOT_EXTRACTED",
            &format!(
                "{header_footer_failures} header/footer part(s) could not be read; their text is missing."
            ),
        ));
    }
    if renderer.links_failed > 0 {
        warnings.push(warning(
            "LINKS_NOT_EXTRACTED",
            &format!(
                "{} hyperlink(s) could not be resolved; their text is kept.",
                renderer.links_failed
            ),
        ));
    }
    if macro_present {
        warnings.push(warning(
            "MACROS_IGNORED",
            "The document contains macros. They were not read or run.",
        ));
    }
    let footnote_lines = note_lines(&renderer, true);
    let endnote_lines = note_lines(&renderer, false);
    let comment_lines = comment_lines(&renderer);
    let extracted_notes = footnote_lines.len() + endnote_lines.len();
    let remaining_notes =
        renderer.footnotes.len() + renderer.endnotes.len() - extracted_notes;
    if remaining_notes > 0 {
        warnings.push(warning(
            "NOTES_NOT_EXTRACTED",
            &format!(
                "{remaining_notes} note(s) were not extracted because the body text has no reference to them."
            ),
        ));
    }
    let extracted_comments = comment_lines.len();
    let remaining_comments = renderer.comments.len() - extracted_comments;
    if remaining_comments > 0 {
        warnings.push(warning(
            "COMMENTS_NOT_EXTRACTED",
            &format!(
                "{remaining_comments} comment(s) were not extracted because the body text has no reference to them."
            ),
        ));
    }

    let mut content = renderer.blocks.join("\n\n");
    if !header_blocks.is_empty() {
        if !content.is_empty() {
            content.push_str("\n\n");
        }
        content.push_str("## Header\n\n");
        content.push_str(&header_blocks.join("\n\n"));
    }
    if !footer_blocks.is_empty() {
        if !content.is_empty() {
            content.push_str("\n\n");
        }
        content.push_str("## Footer\n\n");
        content.push_str(&footer_blocks.join("\n\n"));
    }
    if !footnote_lines.is_empty() {
        if !content.is_empty() {
            content.push_str("\n\n");
        }
        content.push_str("## Footnotes\n\n");
        content.push_str(&footnote_lines.join("\n\n"));
    }
    if !endnote_lines.is_empty() {
        if !content.is_empty() {
            content.push_str("\n\n");
        }
        content.push_str("## Endnotes\n\n");
        content.push_str(&endnote_lines.join("\n\n"));
    }
    if !comment_lines.is_empty() {
        if !content.is_empty() {
            content.push_str("\n\n");
        }
        content.push_str("## Comments\n\n");
        content.push_str(&comment_lines.join("\n\n"));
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

    let images: Vec<String> = renderer
        .media
        .files
        .iter()
        .map(|file| file.path.clone())
        .collect();
    let charts_extracted = renderer.chart_paths.len();
    let embedded_metadata = renderer
        .embedded
        .metadata_file()
        .map_err(|error| invalid(&error))?;
    let embedded_summary = renderer.embedded.summary();
    let has_embedded_metadata = embedded_metadata.is_some();
    let mut files = vec![OutputFile {
        path: "content.md".to_string(),
        bytes: content.into_bytes(),
    }];
    files.extend(renderer.media.files);
    files.extend(renderer.chart_files);
    files.extend(renderer.embedded.files);
    if let Some(file) = embedded_metadata {
        files.push(file);
    }

    let mut artifacts = vec![artifact("content", "content.md")];
    for path in &images {
        artifacts.push(artifact("image", path));
    }
    for path in &renderer.chart_paths {
        artifacts.push(artifact("chart", path));
    }
    artifacts.extend(renderer.embedded.artifacts);
    if has_embedded_metadata {
        artifacts.push(artifact("embeddings", "metadata/embeddings.json"));
    }

    let mut summary = vec![format!(
        "Document: {} paragraphs, {} tables, {} images.",
        renderer.paragraphs, renderer.tables, images.len()
    )];
    if charts_extracted > 0 {
        summary.push(format!("Charts extracted: {charts_extracted}."));
    }
    if renderer.smartart_count > 0 {
        summary.push(format!(
            "SmartArt diagrams extracted: {}.",
            renderer.smartart_count
        ));
    }
    if extracted_notes > 0 {
        summary.push(format!(
            "Footnotes extracted: {}, endnotes extracted: {}.",
            footnote_lines.len(),
            endnote_lines.len()
        ));
    }
    if extracted_comments > 0 {
        summary.push(format!("Comments extracted: {extracted_comments}."));
    }
    if !header_blocks.is_empty() || !footer_blocks.is_empty() {
        summary.push(format!(
            "Headers extracted: {headers_extracted}, footers extracted: {footers_extracted}."
        ));
    }
    if renderer.links_extracted > 0 {
        summary.push(format!(
            "Hyperlinks extracted: {}.",
            renderer.links_extracted
        ));
    }
    if let Some(line) = embedded_summary {
        summary.push(line);
    }

    Ok(Converted {
        files,
        artifacts,
        warnings,
        summary,
    })
}

struct Renderer {
    part: String,
    styles: HashMap<String, String>,
    style_numbering: HashMap<String, (String, usize)>,
    numbering: HashMap<String, Vec<ListLevel>>,
    list_counters: HashMap<String, Vec<Option<usize>>>,
    non_decimal_lists: usize,
    rels: HashMap<String, ooxml::Relationship>,
    bookmarks: HashSet<String>,
    links_extracted: usize,
    links_failed: usize,
    footnotes: HashMap<String, String>,
    endnotes: HashMap<String, String>,
    note_numbers: HashMap<(bool, String), usize>,
    note_order: Vec<(bool, String)>,
    comments: HashMap<String, Comment>,
    comment_numbers: HashMap<String, usize>,
    comment_order: Vec<String>,
    media: MediaStore,
    blocks: Vec<String>,
    paragraphs: usize,
    tables: usize,
    chart_files: Vec<OutputFile>,
    chart_paths: Vec<String>,
    chart_failures: usize,
    smartart_count: usize,
    smartart_failures: usize,
    embedded: EmbeddedStore,
    ocr_language: OcrLanguage,
    depth: usize,
    missing_images: usize,
    merged_cells: bool,
    nested_tables: usize,
}

impl Renderer {
    fn container(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        container: &Element,
    ) -> Result<(), ConvertError> {
        for node in &container.children {
            let Node::Element(element) = node else {
                continue;
            };
            match element.name.as_str() {
                "p" => self.paragraph(zip, element)?,
                "tbl" => self.table(zip, element)?,
                "sdt" | "sdtContent" => self.container(zip, element)?,
                _ => {}
            }
        }
        Ok(())
    }

    fn paragraph(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        paragraph: &Element,
    ) -> Result<(), ConvertError> {
        let properties = paragraph.child("pPr");
        let style_id = properties
            .and_then(|value| value.child("pStyle"))
            .and_then(|value| value.attr("val"));
        let heading = self.heading_level(style_id);

        // Word stores list numbering either on the paragraph or on its style.
        // Real documents often use the style (for example "List Bullet").
        let mut numbering_id = properties
            .and_then(|value| value.child("numPr"))
            .and_then(|value| value.child("numId"))
            .and_then(|value| value.attr("val"))
            .filter(|value| *value != "0")
            .map(str::to_string);
        let mut list_level = properties
            .and_then(|value| value.child("numPr"))
            .and_then(|value| value.child("ilvl"))
            .and_then(|value| value.attr("val"))
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        if numbering_id.is_none()
            && let Some((style_numbering, style_level)) =
                style_id.and_then(|id| self.style_numbering.get(id))
        {
            numbering_id = Some(style_numbering.clone());
            list_level = *style_level;
        }
        let text = self.inline(zip, paragraph)?;
        let text = collapse_whitespace(&text);
        if text.is_empty() {
            return Ok(());
        }

        self.paragraphs += 1;
        let block = if let Some(level) = heading {
            format!("{} {text}", "#".repeat(level))
        } else if let Some(id) = numbering_id.as_deref() {
            let indent = "  ".repeat(list_level);
            let marker = self.list_marker(id, list_level);
            format!("{indent}{marker} {text}")
        } else {
            text
        };
        self.blocks.push(block);
        Ok(())
    }

    /// Build the label for an ordered list paragraph from the Word numbering
    /// definition and advance the level counters.
    fn list_marker(&mut self, num_id: &str, level: usize) -> String {
        let Some(levels) = self.numbering.get(num_id).cloned() else {
            return "-".to_string();
        };
        let Some(info) = levels.get(level).cloned() else {
            return "-".to_string();
        };
        if !info.ordered {
            return "-".to_string();
        }
        let start = info.start.max(1);
        let (value, counters) = {
            let counters = self.list_counters.entry(num_id.to_string()).or_default();
            if counters.len() <= level {
                counters.resize(level + 1, None);
            }
            let value = match counters[level] {
                Some(previous) => previous + 1,
                None => start,
            };
            counters[level] = Some(value);
            for deeper in counters.iter_mut().skip(level + 1) {
                *deeper = None;
            }
            (value, counters.clone())
        };
        let mut out = String::new();
        let mut placeholder = false;
        let chars: Vec<char> = info.level_text.chars().collect();
        let mut index = 0;
        while index < chars.len() {
            if chars[index] == '%'
                && let Some(digit) = chars.get(index + 1).and_then(|value| value.to_digit(10))
                && (1..=9).contains(&digit)
            {
                placeholder = true;
                let target_level = digit as usize - 1;
                let sibling = levels.get(target_level);
                let number = if target_level == level {
                    value
                } else {
                    counters
                        .get(target_level)
                        .and_then(|value| *value)
                        .unwrap_or_else(|| sibling.map(|level| level.start.max(1)).unwrap_or(1))
                };
                let format = sibling
                    .map(|level| level.format.as_str())
                    .unwrap_or("decimal");
                match docx_list_label(format, number) {
                    Some(label) => out.push_str(&label),
                    None => {
                        self.non_decimal_lists += 1;
                        out.push_str(&number.to_string());
                    }
                }
                index += 2;
                continue;
            }
            out.push(chars[index]);
            index += 1;
        }
        if !placeholder {
            match docx_list_label(&info.format, value) {
                Some(label) => {
                    out = label;
                    out.push('.');
                }
                None => {
                    self.non_decimal_lists += 1;
                    out = format!("{value}.");
                }
            }
        }
        if out.is_empty() {
            return "-".to_string();
        }
        out
    }

    fn table(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        table: &Element,
    ) -> Result<(), ConvertError> {
        let rows = self.table_rows(zip, table, 0)?;
        if !rows.is_empty() {
            self.tables += 1;
            self.blocks.push(markdown_table(&rows));
        }
        Ok(())
    }

    fn table_rows(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        table: &Element,
        depth: usize,
    ) -> Result<Vec<Vec<String>>, ConvertError> {
        let mut rows = Vec::new();
        for row in table.children_named("tr") {
            let mut cells = Vec::new();
            for cell in row.children_named("tc") {
                if let Some(properties) = cell.child("tcPr")
                    && (properties.child("gridSpan").is_some()
                        || properties.child("vMerge").is_some())
                {
                    self.merged_cells = true;
                }
                let span = cell
                    .child("tcPr")
                    .and_then(|value| value.child("gridSpan"))
                    .and_then(|value| value.attr("val"))
                    .and_then(|value| value.parse::<usize>().ok())
                    .unwrap_or(1)
                    .max(1);
                cells.push(self.cell_text(zip, cell, depth)?);
                // A merged cell covers several grid columns. Keep the extra
                // columns empty so later cells stay in their own column.
                for _ in 1..span {
                    cells.push(String::new());
                }
            }
            if !cells.is_empty() {
                rows.push(cells);
            }
        }
        Ok(rows)
    }

    /// Read one table cell. A nested table becomes extra lines in the same
    /// cell so its text is kept even though Markdown tables cannot nest.
    fn cell_text(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        cell: &Element,
        depth: usize,
    ) -> Result<String, ConvertError> {
        let mut parts: Vec<String> = Vec::new();
        let mut paragraph_text = String::new();
        let mut has_nested = false;
        for node in &cell.children {
            let Node::Element(element) = node else {
                continue;
            };
            match element.name.as_str() {
                "p" => {
                    let value = collapse_whitespace(&self.inline(zip, element)?);
                    if !value.is_empty() {
                        if !paragraph_text.is_empty() {
                            paragraph_text.push(' ');
                        }
                        paragraph_text.push_str(&value);
                    }
                }
                "tbl" => {
                    self.nested_tables += 1;
                    let rendered = if depth >= MAX_TABLE_DEPTH {
                        collapse_whitespace(&element.text())
                    } else {
                        let rows = self.table_rows(zip, element, depth + 1)?;
                        rows.iter()
                            .filter(|row| row.iter().any(|cell| !cell.trim().is_empty()))
                            .map(|row| row.join(" | "))
                            .collect::<Vec<_>>()
                            .join("\n")
                    };
                    if !rendered.is_empty() {
                        if !paragraph_text.is_empty() {
                            parts.push(std::mem::take(&mut paragraph_text));
                        }
                        parts.push(rendered);
                        has_nested = true;
                    }
                }
                _ => {}
            }
        }
        if !paragraph_text.is_empty() {
            parts.push(paragraph_text);
        }
        if has_nested {
            Ok(parts.join("\n"))
        } else {
            Ok(parts.join(" "))
        }
    }

    fn inline(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        container: &Element,
    ) -> Result<String, ConvertError> {
        let mut out = String::new();
        let mut fields: Vec<ComplexField> = Vec::new();
        for node in &container.children {
            match node {
                Node::Text(text) => append_field_text(&mut out, &mut fields, text),
                Node::Element(element) => {
                    if element.name == "r" && run_has_field_marker(element) {
                        self.field_run(zip, element, &mut out, &mut fields)?;
                        continue;
                    }
                    if element.name == "instrText" {
                        if let Some(field) = fields.last_mut()
                            && matches!(field.phase, FieldPhase::Instruction)
                        {
                            field.instruction.push_str(&element.text());
                        }
                        continue;
                    }
                    if fields
                        .last()
                        .is_some_and(|field| matches!(field.phase, FieldPhase::Instruction))
                    {
                        continue;
                    }
                    if fields
                        .last()
                        .is_some_and(|field| matches!(field.phase, FieldPhase::Result { .. }))
                    {
                        let mut rendered = String::new();
                        self.inline_element(zip, element, &mut rendered)?;
                        if let Some(field) = fields.last_mut()
                            && let FieldPhase::Result { content } = &mut field.phase
                        {
                            content.push_str(&rendered);
                        }
                        continue;
                    }
                    self.inline_element(zip, element, &mut out)?;
                }
            }
        }
        // An unterminated field keeps its visible text.
        while let Some(field) = fields.pop() {
            if let FieldPhase::Result { content } = field.phase {
                append_field_text(&mut out, &mut fields, &content);
            }
        }
        Ok(out)
    }

    /// Handle one run that contains complex field markers. Runs without
    /// markers are rendered by the normal path.
    fn field_run(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        run: &Element,
        out: &mut String,
        fields: &mut Vec<ComplexField>,
    ) -> Result<(), ConvertError> {
        for node in &run.children {
            let Node::Element(element) = node else {
                continue;
            };
            match element.name.as_str() {
                "fldChar" => match element.attr("fldCharType") {
                    Some("begin") => fields.push(ComplexField {
                        instruction: String::new(),
                        phase: FieldPhase::Instruction,
                    }),
                    Some("separate") => {
                        if let Some(field) = fields.last_mut()
                            && matches!(field.phase, FieldPhase::Instruction)
                        {
                            field.phase = FieldPhase::Result {
                                content: String::new(),
                            };
                        }
                    }
                    Some("end") => {
                        if let Some(field) = fields.pop()
                            && let FieldPhase::Result { content } = field.phase
                        {
                            let rendered = self.finish_field(&field.instruction, content);
                            append_field_text(out, fields, &rendered);
                        }
                    }
                    _ => {}
                },
                "instrText" => {
                    if let Some(field) = fields.last_mut()
                        && matches!(field.phase, FieldPhase::Instruction)
                    {
                        field.instruction.push_str(&element.text());
                    }
                }
                "delInstrText" | "rPr" => {}
                _ => {
                    if fields
                        .last()
                        .is_some_and(|field| matches!(field.phase, FieldPhase::Result { .. }))
                    {
                        let mut rendered = String::new();
                        self.inline_element(zip, element, &mut rendered)?;
                        if let Some(field) = fields.last_mut()
                            && let FieldPhase::Result { content } = &mut field.phase
                        {
                            content.push_str(&rendered);
                        }
                    } else if fields.is_empty() {
                        let mut rendered = String::new();
                        self.inline_element(zip, element, &mut rendered)?;
                        out.push_str(&rendered);
                    }
                }
            }
        }
        Ok(())
    }

    /// Turn the visible text of one complex field into a Markdown link when
    /// its instruction is a supported `HYPERLINK` field.
    fn finish_field(&mut self, instruction: &str, content: String) -> String {
        match self.resolve_field_instruction(instruction) {
            None => content,
            Some(Some(target)) => {
                if content.trim().is_empty() {
                    content
                } else {
                    self.links_extracted += 1;
                    wrap_link(content, &target)
                }
            }
            Some(None) => {
                self.links_failed += 1;
                content
            }
        }
    }

    /// Resolve a field instruction to a link target. `None` means the field
    /// is not `HYPERLINK`; `Some(None)` means the link target is missing or
    /// not supported.
    fn resolve_field_instruction(&self, instruction: &str) -> Option<Option<String>> {
        match parse_hyperlink_instruction(instruction)? {
            FieldHyperlink::External(target) => Some(Some(target)),
            FieldHyperlink::Anchor(anchor) => Some(self.internal_target(&anchor)),
            FieldHyperlink::Unresolved => Some(None),
        }
    }

    /// Build a Markdown link target for an internal bookmark link.
    fn internal_target(&self, anchor: &str) -> Option<String> {
        let name = anchor.trim();
        if name.is_empty() {
            return None;
        }
        if !self.bookmarks.contains(name)
            && !self
                .bookmarks
                .iter()
                .any(|bookmark| bookmark.eq_ignore_ascii_case(name))
        {
            return None;
        }
        Some(format!("#{}", escape_link_target(name)))
    }

    fn inline_element(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        element: &Element,
        out: &mut String,
    ) -> Result<(), ConvertError> {
        match element.name.as_str() {
            "pPr" | "rPr" | "tblPr" | "trPr" | "tcPr" | "sectPr" => return Ok(()),
            "instrText" | "delInstrText" | "fldChar" => return Ok(()),
            "t" => out.push_str(&element.text()),
            "tab" => out.push('\t'),
            "br" | "cr" => out.push('\n'),
            "r" => self.run(zip, element, out)?,
            "del" => {}
            "hyperlink" => {
                let text = self.inline(zip, element)?;
                let rel_target = element
                    .attr("id")
                    .and_then(|id| self.rels.get(id))
                    .map(|rel| rel.target.trim().to_string())
                    .and_then(|target| supported_external(&target));
                let target = match rel_target {
                    Some(target) => Some(target),
                    None => match element.attr("anchor") {
                        Some(anchor) => self.internal_target(anchor),
                        None => None,
                    },
                };
                match target {
                    Some(target) => {
                        if text.trim().is_empty() {
                            out.push_str(&text);
                        } else {
                            self.links_extracted += 1;
                            out.push_str(&wrap_link(text, &target));
                        }
                    }
                    None => {
                        self.links_failed += 1;
                        out.push_str(&text);
                    }
                }
            }
            "fldSimple" => {
                let text = self.inline(zip, element)?;
                let instruction = element.attr("instr").unwrap_or_default();
                match self.resolve_field_instruction(instruction) {
                    Some(Some(target)) => {
                        if text.trim().is_empty() {
                            out.push_str(&text);
                        } else {
                            self.links_extracted += 1;
                            out.push_str(&wrap_link(text, &target));
                        }
                    }
                    Some(None) => {
                        self.links_failed += 1;
                        out.push_str(&text);
                    }
                    None => out.push_str(&text),
                }
            }
            "footnoteReference" => {
                if let Some(id) = element.attr("id")
                    && let Some(number) = self.note_marker(true, id)
                {
                    out.push_str(&format!("[^{number}]"));
                }
            }
            "endnoteReference" => {
                if let Some(id) = element.attr("id")
                    && let Some(number) = self.note_marker(false, id)
                {
                    out.push_str(&format!("[^{number}]"));
                }
            }
            "commentReference" => {
                if let Some(id) = element.attr("id")
                    && let Some(number) = self.comment_marker(id)
                {
                    out.push_str(&format!("[^c{number}]"));
                }
            }
            "drawing" | "pict" | "object" => self.drawing(zip, element, out)?,
            "AlternateContent" => {
                if let Some(branch) = element
                    .child("Choice")
                    .or_else(|| element.child("Fallback"))
                {
                    out.push_str(&self.inline(zip, branch)?);
                }
            }
            "txbxContent" => {
                let text = self.inline(zip, element)?;
                out.push_str(&collapse_whitespace(&text));
            }
            "oMath" | "oMathPara" => {
                let text = element.text();
                if !text.trim().is_empty() {
                    out.push_str(&text);
                }
            }
            "sdt" | "sdtContent" | "ins" | "smartTag" | "customXml" | "bookmarkStart"
            | "bookmarkEnd" | "proofErr" => {
                if element.name != "bookmarkStart" && element.name != "bookmarkEnd" {
                    out.push_str(&self.inline(zip, element)?);
                }
            }
            _ => out.push_str(&self.inline(zip, element)?),
        }
        Ok(())
    }

    fn run(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        run: &Element,
        out: &mut String,
    ) -> Result<(), ConvertError> {
        let properties = run.child("rPr");
        let bold = properties
            .and_then(|value| value.child("b"))
            .is_some_and(is_on);
        let italic = properties
            .and_then(|value| value.child("i"))
            .is_some_and(is_on);
        let strike = properties
            .and_then(|value| value.child("strike"))
            .is_some_and(is_on);

        let mut inner = String::new();
        for node in &run.children {
            match node {
                Node::Text(text) => inner.push_str(text),
                Node::Element(element) => self.inline_element(zip, element, &mut inner)?,
            }
        }
        if inner.trim().is_empty() {
            out.push_str(&inner);
            return Ok(());
        }

        // Keep surrounding spaces outside the markers. Otherwise two runs
        // like bold "Tebal" and italic " dan miring" become "**Tebal***...*",
        // which is ambiguous Markdown.
        let leading_len = inner.len() - inner.trim_start().len();
        let rest = &inner[leading_len..];
        let trailing_len = rest.len() - rest.trim_end().len();
        let core = &rest[..rest.len() - trailing_len];
        let mut text = core.to_string();
        if strike {
            text = format!("~~{text}~~");
        }
        if italic {
            text = format!("*{text}*");
        }
        if bold {
            text = format!("**{text}**");
        }
        out.push_str(&inner[..leading_len]);
        out.push_str(&text);
        out.push_str(&rest[rest.len() - trailing_len..]);
        Ok(())
    }

    fn drawing(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        drawing: &Element,
        out: &mut String,
    ) -> Result<(), ConvertError> {
        let mut found_image = false;
        let mut alt = String::new();
        let mut embed: Option<String> = None;
        let mut link: Option<String> = None;
        let mut chart_id: Option<String> = None;
        let mut has_chart = false;
        let mut has_embedded = false;
        let mut embedded_id: Option<String> = None;
        let mut prog_id: Option<String> = None;
        let mut smartart_id: Option<String> = None;

        drawing.walk(&mut |element| match element.name.as_str() {
            "relIds" => {
                if smartart_id.is_none() {
                    smartart_id = element.attr("dm").map(str::to_string);
                }
            }
            "chart" => {
                has_chart = true;
                if chart_id.is_none() {
                    chart_id = element.attr("id").map(str::to_string);
                }
            }
            "OLEObject" | "oleObject" | "objectEmbed" => {
                has_embedded = true;
                if embedded_id.is_none() {
                    embedded_id = element.attr("id").map(str::to_string);
                }
                if prog_id.is_none() {
                    prog_id = element
                        .attr("ProgID")
                        .or_else(|| element.attr("progId"))
                        .map(str::to_string);
                }
            }
            "imagedata" => {
                if embed.is_none() {
                    embed = element.attr("id").map(str::to_string);
                }
            }
            "blip" => {
                if embed.is_none() {
                    embed = element.attr("embed").map(str::to_string);
                }
                if link.is_none() {
                    link = element.attr("link").map(str::to_string);
                }
            }
            "docPr" => {
                if let Some(value) = element.attr("descr") {
                    alt = value.to_string();
                }
            }
            _ => {}
        });

        if has_chart {
            let mut extracted = false;
            if let Some(id) = chart_id.as_deref()
                && let Some(rel) = self.rels.get(id)
                && let Some(chart_part) = ooxml::resolve_target(&self.part, &rel.target)
                && let Some(xml) = ooxml::part_text(zip, &chart_part)
                    .map_err(|error| invalid(&error))?
                && let Ok(info) = parse_chart(&xml)
            {
                let path = format!("charts/chart_{}.json", self.chart_paths.len() + 1);
                let label = info
                    .title
                    .clone()
                    .filter(|value| !value.is_empty())
                    .unwrap_or_else(|| {
                        if info.chart_type.is_empty() {
                            "chart".to_string()
                        } else {
                            info.chart_type.clone()
                        }
                    });
                let body = json!({
                    "schema_version": 1,
                    "type": info.chart_type,
                    "title": info.title,
                    "series": info.series,
                    "render": "unavailable",
                });
                let mut bytes = serde_json::to_vec_pretty(&body).map_err(|error| {
                    invalid(&format!("could not build chart JSON: {error}"))
                })?;
                bytes.push(b'\n');
                out.push_str(&format!("Chart: {label} ([data]({path}))"));
                self.chart_files.push(OutputFile {
                    path: path.clone(),
                    bytes,
                });
                self.chart_paths.push(path);
                extracted = true;
            }
            if !extracted {
                self.chart_failures += 1;
            }
        }
        if has_embedded {
            let target = embedded_id
                .as_deref()
                .and_then(|id| self.rels.get(id))
                .and_then(|rel| ooxml::resolve_target(&self.part, &rel.target));
            match target {
                Some(part) => {
                    let ocr = self.ocr_language;
                    let depth = self.depth;
                    if let EmbeddedOutcome::Added { markdown } = self
                        .embedded
                        .add(zip, &part, prog_id.as_deref(), ocr, depth)
                        .map_err(|error| invalid(&error))?
                    {
                        if !out.is_empty() && !out.ends_with(' ') && !out.ends_with('\n') {
                            out.push(' ');
                        }
                        out.push_str(&markdown);
                    }
                }
                None => self.embedded.skip(),
            }
        }

        if let Some(id) = smartart_id {
            let target = self
                .rels
                .get(&id)
                .and_then(|rel| ooxml::resolve_target(&self.part, &rel.target));
            let texts = target
                .as_deref()
                .and_then(|part| ooxml::part_text(zip, part).ok().flatten())
                .and_then(|xml| parse_diagram(&xml).ok());
            match texts {
                Some(texts) if !texts.is_empty() => {
                    if !out.is_empty() && !out.ends_with(' ') && !out.ends_with('\n') {
                        out.push(' ');
                    }
                    out.push_str(&texts.join("; "));
                    self.smartart_count += 1;
                }
                Some(_) => {}
                None => self.smartart_failures += 1,
            }
        }

        if let Some(id) = embed {
            found_image = true;
            let target = self
                .rels
                .get(&id)
                .and_then(|rel| ooxml::resolve_target(&self.part, &rel.target));
            let outcome = match target {
                Some(part) => self.media.add(zip, &part).map_err(|error| invalid(&error))?,
                None => MediaOutcome::Missing,
            };
            match outcome {
                MediaOutcome::Added(path) => {
                    out.push_str(&format!("![{}]({path})", alt.trim()));
                }
                MediaOutcome::Missing => self.missing_images += 1,
                MediaOutcome::UnsupportedType => {}
            }
        } else if let Some(target) = link {
            found_image = true;
            let external = target.starts_with("http://") || target.starts_with("https://");
            if !external {
                self.missing_images += 1;
            }
        }

        if !found_image {
            // A text box can live inside a drawing without an image.
            let mut text = String::new();
            for node in &drawing.children {
                if let Node::Element(element) = node
                    && element.name == "txbxContent"
                {
                    let value = self.inline(zip, element)?;
                    if !value.trim().is_empty() {
                        if !text.is_empty() {
                            text.push(' ');
                        }
                        text.push_str(&collapse_whitespace(&value));
                    }
                }
            }
            out.push_str(&text);
        }
        Ok(())
    }

    /// Render one header or footer part with its own relationships, without
    /// mixing its blocks into the document body.
    fn render_part(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        part: &str,
    ) -> Result<Vec<String>, ConvertError> {
        let xml = ooxml::part_text(zip, part)
            .map_err(|error| invalid(&error))?
            .ok_or_else(|| invalid(&format!("{part} is missing")))?;
        let root = xmltree::parse(&xml)
            .map_err(|error| invalid(&format!("{part} is not valid XML: {error}")))?;
        let container = root
            .child("hdr")
            .or_else(|| root.child("ftr"))
            .unwrap_or(&root);
        let rels = ooxml::relationships(zip, part).map_err(|error| invalid(&error))?;
        collect_bookmarks(container, &mut self.bookmarks);
        let saved_part = std::mem::replace(&mut self.part, part.to_string());
        let saved_rels = std::mem::replace(&mut self.rels, rels);
        let saved_blocks = std::mem::take(&mut self.blocks);
        let outcome = self.container(zip, container);
        let blocks = std::mem::replace(&mut self.blocks, saved_blocks);
        self.part = saved_part;
        self.rels = saved_rels;
        outcome?;
        Ok(blocks)
    }

    /// Number a note the first time its reference appears. A repeated
    /// reference keeps the first number.
    fn note_marker(&mut self, footnote: bool, id: &str) -> Option<usize> {
        let present = if footnote {
            self.footnotes.contains_key(id)
        } else {
            self.endnotes.contains_key(id)
        };
        if !present {
            return None;
        }

        let key = (footnote, id.to_string());
        if let Some(number) = self.note_numbers.get(&key) {
            return Some(*number);
        }
        let number = self.note_numbers.len() + 1;
        self.note_numbers.insert(key.clone(), number);
        self.note_order.push(key);
        Some(number)
    }

    /// Number a comment the first time its reference appears. A repeated
    /// reference keeps the first number.
    fn comment_marker(&mut self, id: &str) -> Option<usize> {
        if !self.comments.contains_key(id) {
            return None;
        }
        if let Some(number) = self.comment_numbers.get(id) {
            return Some(*number);
        }
        let number = self.comment_numbers.len() + 1;
        self.comment_numbers.insert(id.to_string(), number);
        self.comment_order.push(id.to_string());
        Some(number)
    }

    fn heading_level(&self, style_id: Option<&str>) -> Option<usize> {
        let id = style_id?;
        let name = self
            .styles
            .get(id)
            .map(String::as_str)
            .unwrap_or(id)
            .trim()
            .to_ascii_lowercase();

        if name == "title" {
            return Some(1);
        }
        if name == "subtitle" {
            return Some(2);
        }
        let compact = name.replace(' ', "");
        let rest = compact.strip_prefix("heading")?;
        let level: usize = rest.parse().ok()?;
        Some(level.clamp(1, 6))
    }
}

/// Stop expanding nested table structure beyond this depth. Deeper tables
/// keep their text as one flattened line.
const MAX_TABLE_DEPTH: usize = 8;

/// Collect header or footer parts referenced by section properties, in
/// document order, without duplicate parts.
fn referenced_header_footer_parts(
    body: &Element,
    rels: &HashMap<String, ooxml::Relationship>,
    reference: &str,
    kind_suffix: &str,
) -> Vec<String> {
    let mut parts = Vec::new();
    let mut seen = HashSet::new();
    body.walk(&mut |element| {
        if element.name != reference {
            return;
        }
        let Some(id) = element.attr("id") else {
            return;
        };
        let Some(rel) = rels.get(id) else {
            return;
        };
        if !rel.kind.ends_with(kind_suffix) {
            return;
        }
        let Some(part) = ooxml::resolve_target("word/document.xml", &rel.target) else {
            return;
        };
        if seen.insert(part.clone()) {
            parts.push(part);
        }
    });
    parts
}

/// Collect the names of all bookmarks in one XML container.
fn collect_bookmarks(element: &Element, bookmarks: &mut HashSet<String>) {
    element.walk(&mut |value| {
        if value.name == "bookmarkStart"
            && let Some(name) = value.attr("name")
            && !name.is_empty()
        {
            bookmarks.insert(name.to_string());
        }
    });
}

/// A field that Word stores as several runs: instruction, separator, result.
struct ComplexField {
    instruction: String,
    phase: FieldPhase,
}

enum FieldPhase {
    Instruction,
    Result { content: String },
}

fn run_has_field_marker(run: &Element) -> bool {
    run.children.iter().any(|node| {
        matches!(
            node,
            Node::Element(element)
                if matches!(element.name.as_str(), "fldChar" | "instrText" | "delInstrText")
        )
    })
}

fn append_field_text(out: &mut String, fields: &mut [ComplexField], text: &str) {
    if let Some(field) = fields.last_mut() {
        match &mut field.phase {
            FieldPhase::Instruction => field.instruction.push_str(text),
            FieldPhase::Result { content } => content.push_str(text),
        }
    } else {
        out.push_str(text);
    }
}

enum FieldHyperlink {
    External(String),
    Anchor(String),
    Unresolved,
}

/// Read a Word `HYPERLINK` field instruction. `None` means the field is not
/// a hyperlink. `External` holds a supported URL, `Anchor` a bookmark name.
fn parse_hyperlink_instruction(instruction: &str) -> Option<FieldHyperlink> {
    let text = instruction.trim();
    let bytes = text.as_bytes();
    if bytes.len() < 9 || !bytes[..9].eq_ignore_ascii_case(b"HYPERLINK") {
        return None;
    }
    let rest = &text[9..];
    if rest.starts_with(|character: char| !character.is_whitespace()) {
        return None;
    }
    let tokens = field_tokens(rest.trim_start());
    let mut argument: Option<String> = None;
    let mut anchor: Option<String> = None;
    let mut index = 0;
    while index < tokens.len() {
        let token = &tokens[index];
        if let Some(switch) = token.strip_prefix('\\') {
            let has_argument = tokens
                .get(index + 1)
                .is_some_and(|value| !value.starts_with('\\'));
            if switch.eq_ignore_ascii_case("l") {
                let Some(value) = tokens.get(index + 1).filter(|_| has_argument) else {
                    return Some(FieldHyperlink::Unresolved);
                };
                anchor = Some(value.clone());
                index += 2;
                continue;
            }
            // Switches such as \o "tooltip" and \t "_blank" take one value.
            index += if has_argument { 2 } else { 1 };
            continue;
        }
        if argument.is_none() {
            argument = Some(token.clone());
        }
        index += 1;
    }
    if let Some(anchor) = anchor.filter(|value| !value.trim().is_empty()) {
        return Some(FieldHyperlink::Anchor(anchor));
    }
    match argument.as_deref().map(str::trim) {
        Some(value) if !value.is_empty() => match supported_external(value) {
            Some(target) => Some(FieldHyperlink::External(target)),
            None => Some(FieldHyperlink::Unresolved),
        },
        _ => Some(FieldHyperlink::Unresolved),
    }
}

/// Split a field instruction into words and switches. Quoted text may hold
/// spaces; `\"` gives a literal quote.
fn field_tokens(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut chars = input.chars().peekable();
    while let Some(character) = chars.next() {
        if quoted {
            if character == '\\' {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            } else if character == '"' {
                quoted = false;
            } else {
                current.push(character);
            }
            continue;
        }
        match character {
            '"' => quoted = true,
            '\\' => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
                current.push('\\');
            }
            character if character.is_whitespace() => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            _ => current.push(character),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

/// Return a supported external link target, without leading or trailing space.
fn supported_external(target: &str) -> Option<String> {
    let target = target.trim();
    if target.starts_with("http://")
        || target.starts_with("https://")
        || target.starts_with("mailto:")
    {
        Some(target.to_string())
    } else {
        None
    }
}

fn escape_link_target(target: &str) -> String {
    target
        .replace(' ', "%20")
        .replace('(', "%28")
        .replace(')', "%29")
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
    format!(
        "{}[{}]({}){}",
        &inner[..leading],
        label,
        escape_link_target(target),
        &inner[inner.len() - trailing..]
    )
}

fn is_on(element: &Element) -> bool {
    match element.attr("val") {
        Some(value) => !matches!(value, "0" | "false" | "off"),
        None => true,
    }
}

fn collapse_whitespace(value: &str) -> String {
    value
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Read footnote or endnote text by id. Separator entries (ids -1 and 0)
/// and notes without text are skipped.
fn read_notes(
    zip: &mut ZipArchive<Cursor<&[u8]>>,
    part: &str,
    container: &str,
    entry: &str,
) -> Result<HashMap<String, String>, ConvertError> {
    let Some(xml) = ooxml::part_text(zip, part).map_err(|error| invalid(&error))? else {
        return Ok(HashMap::new());
    };
    let root = xmltree::parse(&xml)
        .map_err(|error| invalid(&format!("{part} is not valid XML: {error}")))?;
    let Some(notes) = root.child(container) else {
        return Ok(HashMap::new());
    };

    let mut result = HashMap::new();
    for note in notes.children_named(entry) {
        let id = note.attr("id").unwrap_or_default();
        if matches!(id, "-1" | "0") {
            continue;
        }
        let mut paragraphs = Vec::new();
        for paragraph in note.children_named("p") {
            let text = collapse_whitespace(&paragraph.text());
            if !text.is_empty() {
                paragraphs.push(text);
            }
        }
        let text = if paragraphs.is_empty() {
            collapse_whitespace(&note.text())
        } else {
            paragraphs.join(" ")
        };
        if !text.is_empty() {
            result.insert(id.to_string(), text);
        }
    }
    Ok(result)
}

/// Markdown footnote lines for the notes that the body references, in the
/// order the references appear.
fn note_lines(renderer: &Renderer, footnote: bool) -> Vec<String> {
    let mut lines = Vec::new();
    for key in &renderer.note_order {
        if key.0 != footnote {
            continue;
        }
        let Some(number) = renderer.note_numbers.get(key) else {
            continue;
        };
        let text = if footnote {
            renderer.footnotes.get(&key.1)
        } else {
            renderer.endnotes.get(&key.1)
        };
        let Some(text) = text else {
            continue;
        };
        lines.push(format!("[^{number}]: {text}"));
    }
    lines
}

struct Comment {
    author: Option<String>,
    date: Option<String>,
    resolved: bool,
    text: String,
}

/// Write one comment body: author, resolved marker, date, then text.
fn format_comment(
    author: Option<&str>,
    resolved: bool,
    date: Option<&str>,
    text: &str,
) -> String {
    let mut head = String::new();
    if let Some(author) = author.filter(|value| !value.is_empty()) {
        head.push_str(author);
    }
    if resolved {
        if !head.is_empty() {
            head.push(' ');
        }
        head.push_str("[resolved]");
    }
    if let Some(date) = date.filter(|value| !value.is_empty()) {
        if !head.is_empty() {
            head.push(' ');
        }
        head.push('(');
        head.push_str(date);
        head.push(')');
    }
    if head.is_empty() {
        text.to_string()
    } else {
        format!("{head}: {text}")
    }
}

/// Collect paragraph text while skipping field instruction runs.
fn comment_paragraph_text(element: &Element, out: &mut String) {
    for node in &element.children {
        match node {
            Node::Text(text) => out.push_str(text),
            Node::Element(child) => match child.name.as_str() {
                "instrText" | "delInstrText" | "fldChar" => {}
                _ => comment_paragraph_text(child, out),
            },
        }
    }
}

/// Read resolved status by paragraph id from `word/commentsExtended.xml`.
fn read_comment_resolved(
    zip: &mut ZipArchive<Cursor<&[u8]>>,
) -> Result<HashMap<String, bool>, ConvertError> {
    let Some(xml) = ooxml::part_text(zip, "word/commentsExtended.xml")
        .map_err(|error| invalid(&error))?
    else {
        return Ok(HashMap::new());
    };
    let root = xmltree::parse(&xml).map_err(|error| {
        invalid(&format!(
            "word/commentsExtended.xml is not valid XML: {error}"
        ))
    })?;
    let Some(entries) = root.child("commentsEx") else {
        return Ok(HashMap::new());
    };
    let mut result = HashMap::new();
    for entry in entries.children_named("commentEx") {
        let Some(para_id) = entry.attr("paraId") else {
            continue;
        };
        let done = matches!(
            entry
                .attr("done")
                .map(|value| value.trim().to_ascii_lowercase())
                .as_deref(),
            Some("1" | "true" | "on")
        );
        result.insert(para_id.to_ascii_lowercase(), done);
    }
    Ok(result)
}

/// Read comment text, author, date, and resolved status by id from
/// `word/comments.xml` and `word/commentsExtended.xml`.
fn read_comments(
    zip: &mut ZipArchive<Cursor<&[u8]>>,
) -> Result<HashMap<String, Comment>, ConvertError> {
    let Some(xml) = ooxml::part_text(zip, "word/comments.xml").map_err(|error| invalid(&error))?
    else {
        return Ok(HashMap::new());
    };
    let root = xmltree::parse(&xml)
        .map_err(|error| invalid(&format!("word/comments.xml is not valid XML: {error}")))?;
    let Some(comments) = root.child("comments") else {
        return Ok(HashMap::new());
    };
    let resolved = read_comment_resolved(zip)?;

    let mut result = HashMap::new();
    for comment in comments.children_named("comment") {
        let Some(id) = comment.attr("id") else {
            continue;
        };
        let mut paragraphs = Vec::new();
        let mut last_para_id: Option<String> = None;
        for paragraph in comment.children_named("p") {
            if let Some(para_id) = paragraph.attr("paraId") {
                last_para_id = Some(para_id.to_ascii_lowercase());
            }
            let mut raw = String::new();
            comment_paragraph_text(paragraph, &mut raw);
            let text = collapse_whitespace(&raw);
            if !text.is_empty() {
                paragraphs.push(text);
            }
        }
        let text = if paragraphs.is_empty() {
            let mut raw = String::new();
            comment_paragraph_text(comment, &mut raw);
            collapse_whitespace(&raw)
        } else {
            paragraphs.join(" ")
        };
        if text.is_empty() {
            continue;
        }
        let author = comment
            .attr("author")
            .map(collapse_whitespace)
            .filter(|value| !value.is_empty());
        let date = comment
            .attr("date")
            .map(collapse_whitespace)
            .filter(|value| !value.is_empty());
        let is_resolved = last_para_id
            .as_deref()
            .and_then(|id| resolved.get(id))
            .copied()
            .unwrap_or(false);
        result.insert(
            id.to_string(),
            Comment {
                author,
                date,
                resolved: is_resolved,
                text,
            },
        );
    }
    Ok(result)
}

/// Markdown comment lines for the comments that the body references, in the
/// order the references appear.
fn comment_lines(renderer: &Renderer) -> Vec<String> {
    let mut lines = Vec::new();
    for id in &renderer.comment_order {
        let Some(number) = renderer.comment_numbers.get(id) else {
            continue;
        };
        let Some(comment) = renderer.comments.get(id) else {
            continue;
        };
        let body = format_comment(
            comment.author.as_deref(),
            comment.resolved,
            comment.date.as_deref(),
            &comment.text,
        );
        lines.push(format!("[^c{number}]: {body}"));
    }
    lines
}

struct StyleEntry {
    name: Option<String>,
    based_on: Option<String>,
    numbering: Option<(String, usize)>,
}

fn read_styles(
    zip: &mut ZipArchive<Cursor<&[u8]>>,
) -> Result<(HashMap<String, String>, HashMap<String, (String, usize)>), ConvertError> {
    let Some(xml) = ooxml::part_text(zip, "word/styles.xml").map_err(|error| invalid(&error))?
    else {
        return Ok((HashMap::new(), HashMap::new()));
    };
    let root = xmltree::parse(&xml).map_err(|error| invalid(&format!("styles are invalid: {error}")))?;
    let mut entries: HashMap<String, StyleEntry> = HashMap::new();
    if let Some(container) = root.child("styles") {
        for style in container.children_named("style") {
            let Some(id) = style.attr("styleId") else {
                continue;
            };
            let name = style
                .child("name")
                .and_then(|value| value.attr("val"))
                .map(str::to_string);
            let based_on = style
                .child("basedOn")
                .and_then(|value| value.attr("val"))
                .map(str::to_string);
            let numbering = style
                .child("pPr")
                .and_then(|value| value.child("numPr"))
                .and_then(style_numbering);
            entries.insert(
                id.to_string(),
                StyleEntry {
                    name,
                    based_on,
                    numbering,
                },
            );
        }
    }

    let mut styles = HashMap::new();
    let mut style_numbering = HashMap::new();
    for (id, entry) in &entries {
        if let Some(name) = &entry.name {
            styles.insert(id.clone(), name.clone());
        }
        if let Some(numbering) = inherited_numbering(id, &entries) {
            style_numbering.insert(id.clone(), numbering);
        }
    }
    Ok((styles, style_numbering))
}

fn style_numbering(properties: &Element) -> Option<(String, usize)> {
    let num_id = properties
        .child("numId")
        .and_then(|value| value.attr("val"))
        .filter(|value| *value != "0")?;
    let level = properties
        .child("ilvl")
        .and_then(|value| value.attr("val"))
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    Some((num_id.to_string(), level))
}

fn inherited_numbering(
    id: &str,
    entries: &HashMap<String, StyleEntry>,
) -> Option<(String, usize)> {
    let mut current = Some(id.to_string());
    for _ in 0..10 {
        let entry = entries.get(current.as_deref()?)?;
        if let Some(numbering) = &entry.numbering {
            return Some(numbering.clone());
        }
        current = entry.based_on.clone();
    }
    None
}

#[derive(Clone)]
struct ListLevel {
    ordered: bool,
    format: String,
    start: usize,
    level_text: String,
}

impl Default for ListLevel {
    fn default() -> Self {
        Self {
            ordered: false,
            format: String::new(),
            start: 1,
            level_text: String::new(),
        }
    }
}

fn read_level(level: &Element) -> ListLevel {
    let format = level
        .child("numFmt")
        .and_then(|value| value.attr("val"))
        .unwrap_or("bullet")
        .to_string();
    let ordered = !matches!(format.as_str(), "bullet" | "none");
    let start = level
        .child("start")
        .and_then(|value| value.attr("val"))
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(1);
    let level_text = level
        .child("lvlText")
        .and_then(|value| value.attr("val"))
        .unwrap_or("")
        .to_string();
    ListLevel {
        ordered,
        format,
        start,
        level_text,
    }
}

fn read_numbering(
    zip: &mut ZipArchive<Cursor<&[u8]>>,
) -> Result<HashMap<String, Vec<ListLevel>>, ConvertError> {
    let Some(xml) = ooxml::part_text(zip, "word/numbering.xml")
        .map_err(|error| invalid(&error))?
    else {
        return Ok(HashMap::new());
    };
    let root = xmltree::parse(&xml)
        .map_err(|error| invalid(&format!("numbering is invalid: {error}")))?;
    let Some(container) = root.child("numbering") else {
        return Ok(HashMap::new());
    };

    let mut abstract_levels: HashMap<String, Vec<ListLevel>> = HashMap::new();
    for abstract_num in container.children_named("abstractNum") {
        let Some(id) = abstract_num.attr("abstractNumId") else {
            continue;
        };
        let mut levels: Vec<ListLevel> = Vec::new();
        for level in abstract_num.children_named("lvl") {
            let index = level
                .attr("ilvl")
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or(levels.len());
            if levels.len() <= index {
                levels.resize(index + 1, ListLevel::default());
            }
            levels[index] = read_level(&level);
        }
        abstract_levels.insert(id.to_string(), levels);
    }

    let mut numbering = HashMap::new();
    for num in container.children_named("num") {
        let Some(id) = num.attr("numId") else {
            continue;
        };
        let Some(abstract_id) = num
            .child("abstractNumId")
            .and_then(|value| value.attr("val"))
        else {
            continue;
        };
        let Some(base) = abstract_levels.get(abstract_id) else {
            continue;
        };
        let mut levels = base.clone();
        for lvl_override in num.children_named("lvlOverride") {
            let Some(index) = lvl_override
                .attr("ilvl")
                .and_then(|value| value.parse::<usize>().ok())
            else {
                continue;
            };
            if levels.len() <= index {
                levels.resize(index + 1, ListLevel::default());
            }
            if let Some(start) = lvl_override
                .child("startOverride")
                .and_then(|value| value.attr("val"))
                .and_then(|value| value.parse::<usize>().ok())
                .filter(|value| *value > 0)
            {
                levels[index].start = start;
            }
            if let Some(level) = lvl_override.child("lvl") {
                levels[index] = read_level(&level);
            }
        }
        numbering.insert(id.to_string(), levels);
    }
    Ok(numbering)
}

/// Format an ordered list label for a Word `numFmt` value. Return `None` when
/// the format is not supported.
fn docx_list_label(format: &str, number: usize) -> Option<String> {
    let number = number.max(1) as u32;
    let label = match format {
        "decimal" => number.to_string(),
        "lowerLetter" => alpha_label(number).to_ascii_lowercase(),
        "upperLetter" => alpha_label(number),
        "lowerRoman" => roman_numeral(number).to_ascii_lowercase(),
        "upperRoman" => roman_numeral(number),
        _ => return None,
    };
    Some(label)
}

fn invalid(message: &str) -> ConvertError {
    ConvertError::InvalidDocx {
        message: message.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heading_level_reads_style_names() {
        let mut styles = HashMap::new();
        styles.insert("Heading2".to_string(), "heading 2".to_string());
        styles.insert("Title".to_string(), "Title".to_string());
        let renderer = Renderer {
            part: "word/document.xml".to_string(),
            styles,
            style_numbering: HashMap::new(),
            numbering: HashMap::new(),
            list_counters: HashMap::new(),
            non_decimal_lists: 0,
            rels: HashMap::new(),
            bookmarks: HashSet::new(),
            links_extracted: 0,
            links_failed: 0,
            footnotes: HashMap::new(),
            endnotes: HashMap::new(),
            note_numbers: HashMap::new(),
            note_order: Vec::new(),
            comments: HashMap::new(),
            comment_numbers: HashMap::new(),
            comment_order: Vec::new(),
            media: MediaStore::default(),
            blocks: Vec::new(),
            paragraphs: 0,
            tables: 0,
            chart_files: Vec::new(),
            chart_paths: Vec::new(),
            chart_failures: 0,
            smartart_count: 0,
            smartart_failures: 0,
            embedded: EmbeddedStore::default(),
            ocr_language: OcrLanguage::Id,
            depth: 0,
            missing_images: 0,
            merged_cells: false,
            nested_tables: 0,
        };
        assert_eq!(renderer.heading_level(Some("Heading2")), Some(2));
        assert_eq!(renderer.heading_level(Some("Title")), Some(1));
        assert_eq!(renderer.heading_level(Some("Normal")), None);
    }

    #[test]
    fn table_renderer_pads_short_rows() {
        let table = markdown_table(&[
            vec!["A".to_string(), "B".to_string()],
            vec!["1".to_string()],
        ]);
        assert!(table.contains("| A | B |"));
        assert!(table.contains("| 1 |  |"), "{table}");
    }
}
