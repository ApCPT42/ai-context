use std::collections::HashMap;
use std::io::Cursor;

use zip::ZipArchive;

use crate::converters::{Converted, OutputFile, artifact, markdown_table, warning};
use crate::error::ConvertError;
use crate::ooxml::{self, MediaOutcome, MediaStore};
use crate::xmltree::{self, Element, Node};

/// Largest number of rows or columns written for one ODT table.
const MAX_TABLE_ROWS: usize = 5_000;
const MAX_TABLE_COLUMNS: usize = 200;
/// Largest repeat count taken from `table:number-*-repeated`.
const MAX_REPEAT: usize = 1_000;

/// Convert one ODT text document into Markdown, tables, and images.
pub(crate) fn convert(bytes: &[u8]) -> Result<Converted, ConvertError> {
    let mut zip = ZipArchive::new(Cursor::new(bytes))
        .map_err(|error| invalid(&format!("file is not a readable ZIP archive: {error}")))?;

    if let Some(mime) = ooxml::part_text(&mut zip, "mimetype").map_err(|error| invalid(&error))?
        && !mime.to_ascii_lowercase().contains("opendocument.text")
    {
        return Err(invalid(
            "the file is not an OpenDocument text document; convert it to ODT or DOCX first",
        ));
    }

    let content = ooxml::part_text(&mut zip, "content.xml")
        .map_err(|error| invalid(&error))?
        .ok_or_else(|| invalid("content.xml is missing; this is not an ODT document"))?;
    let root = xmltree::parse(&content)
        .map_err(|error| invalid(&format!("content.xml is not valid XML: {error}")))?;
    let document = root
        .child("document-content")
        .ok_or_else(|| invalid("the package has no office:document-content root"))?;
    let body = document
        .child("body")
        .ok_or_else(|| invalid("the document has no office:body"))?;
    let text = body
        .child("text")
        .ok_or_else(|| invalid("the document has no office:text body"))?;

    let mut list_styles = HashMap::new();
    collect_list_styles(&document, &mut list_styles);
    if let Some(styles) = ooxml::part_text(&mut zip, "styles.xml").map_err(|error| invalid(&error))?
        && let Ok(root) = xmltree::parse(&styles)
        && let Some(document_styles) = root.child("document-styles")
    {
        collect_list_styles(&document_styles, &mut list_styles);
    }

    let mut renderer = Renderer {
        media: MediaStore::default(),
        list_styles,
        blocks: Vec::new(),
        paragraphs: 0,
        headings: 0,
        list_items: 0,
        ordered_lists: 0,
        tables: 0,
        notes: 0,
        annotations: 0,
        missing_images: 0,
    };
    renderer.blocks(&mut zip, text)?;

    let mut warnings = Vec::new();
    if renderer.notes > 0 {
        warnings.push(warning(
            "NOTES_NOT_EXTRACTED",
            &format!(
                "{} footnote(s) were not extracted; their text is not in the package.",
                renderer.notes
            ),
        ));
    }
    if renderer.annotations > 0 {
        warnings.push(warning(
            "ANNOTATIONS_NOT_EXTRACTED",
            &format!(
                "{} comment or annotation group(s) were not extracted.",
                renderer.annotations
            ),
        ));
    }
    if renderer.ordered_lists > 0 {
        warnings.push(warning(
            "LIST_NUMBERING_NOT_EXTRACTED",
            &format!(
                "{} ordered list(s) were written as bullet lists; their numbering is not kept.",
                renderer.ordered_lists
            ),
        ));
    }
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

    let content = if renderer.blocks.is_empty() {
        String::new()
    } else {
        format!("{}\n", renderer.blocks.join("\n\n"))
    };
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
    let mut files = vec![OutputFile {
        path: "content.md".to_string(),
        bytes: content.into_bytes(),
    }];
    files.extend(renderer.media.files);

    let mut artifacts = vec![artifact("content", "content.md")];
    for path in &images {
        artifacts.push(artifact("image", path));
    }

    let summary = vec![format!(
        "Document: {} paragraphs, {} headings, {} list item(s), {} tables, {} images.",
        renderer.paragraphs,
        renderer.headings,
        renderer.list_items,
        renderer.tables,
        images.len()
    )];

    Ok(Converted {
        files,
        artifacts,
        warnings,
        summary,
    })
}

/// Collect list styles by name. `true` means some level uses numbering.
fn collect_list_styles(document: &Element, styles: &mut HashMap<String, bool>) {
    for container in ["automatic-styles", "styles"] {
        let Some(parent) = document.child(container) else {
            continue;
        };
        for style in parent.children_named("list-style") {
            let Some(name) = style.attr("name") else {
                continue;
            };
            let ordered = style.children.iter().any(|node| {
                matches!(node, Node::Element(element) if element.name == "list-level-style-number")
            });
            styles
                .entry(name.to_string())
                .and_modify(|value| *value |= ordered)
                .or_insert(ordered);
        }
    }
}

struct Renderer {
    media: MediaStore,
    list_styles: HashMap<String, bool>,
    blocks: Vec<String>,
    paragraphs: usize,
    headings: usize,
    list_items: usize,
    ordered_lists: usize,
    tables: usize,
    notes: usize,
    annotations: usize,
    missing_images: usize,
}

impl Renderer {
    fn blocks(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        parent: &Element,
    ) -> Result<(), ConvertError> {
        for node in &parent.children {
            let Node::Element(element) = node else {
                continue;
            };
            match element.name.as_str() {
                "h" => self.heading(zip, element)?,
                "p" => self.paragraph(zip, element)?,
                "list" => self.list(zip, element, 0)?,
                "table" => self.table(zip, element)?,
                "section" | "index-body" | "text" | "body" => self.blocks(zip, element)?,
                "note" => self.notes += 1,
                "annotation" => self.annotations += 1,
                _ => {}
            }
        }
        Ok(())
    }

    fn heading(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        element: &Element,
    ) -> Result<(), ConvertError> {
        let level = element
            .attr("outline-level")
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(1)
            .clamp(1, 6);
        let text = self.inline(zip, element)?;
        let text = text.trim();
        if !text.is_empty() {
            self.blocks
                .push(format!("{} {}", "#".repeat(level), text));
            self.headings += 1;
        }
        Ok(())
    }

    fn paragraph(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        element: &Element,
    ) -> Result<(), ConvertError> {
        let text = self.inline(zip, element)?;
        let text = text.trim();
        if !text.is_empty() {
            self.blocks.push(text.to_string());
            self.paragraphs += 1;
        }
        Ok(())
    }

    fn list(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        list: &Element,
        depth: usize,
    ) -> Result<(), ConvertError> {
        let indent = " ".repeat(depth * 2);
        if list
            .attr("style-name")
            .and_then(|name| self.list_styles.get(name))
            .copied()
            .unwrap_or(false)
        {
            self.ordered_lists += 1;
        }
        for item in list.children_named("list-item") {
            for node in &item.children {
                let Node::Element(element) = node else {
                    continue;
                };
                match element.name.as_str() {
                    "p" | "h" => {
                        let text = self.inline(zip, element)?;
                        let text = text.trim();
                        if !text.is_empty() {
                            self.blocks.push(format!("{indent}- {text}"));
                            self.list_items += 1;
                        }
                    }
                    "list" => self.list(zip, element, depth + 1)?,
                    "table" => self.table(zip, element)?,
                    _ => {}
                }
            }
        }
        Ok(())
    }

    fn table(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        table: &Element,
    ) -> Result<(), ConvertError> {
        let mut rows: Vec<Vec<String>> = Vec::new();
        for row in table.children_named("table-row") {
            if rows.len() >= MAX_TABLE_ROWS {
                break;
            }
            let row_repeat = repeat(&row, "number-rows-repeated");
            let mut cells: Vec<String> = Vec::new();
            for cell in row.children.iter().filter_map(|node| match node {
                Node::Element(element)
                    if element.name == "table-cell" || element.name == "covered-table-cell" =>
                {
                    Some(element)
                }
                _ => None,
            }) {
                if cells.len() >= MAX_TABLE_COLUMNS {
                    break;
                }
                let value = self.cell(zip, cell)?;
                let count = repeat(&cell, "number-columns-repeated");
                for _ in 0..count {
                    if cells.len() >= MAX_TABLE_COLUMNS {
                        break;
                    }
                    cells.push(value.clone());
                }
            }
            if cells.is_empty() {
                continue;
            }
            for _ in 0..row_repeat {
                if rows.len() >= MAX_TABLE_ROWS {
                    break;
                }
                rows.push(cells.clone());
            }
        }

        let rendered = markdown_table(&rows);
        if !rendered.is_empty() {
            self.blocks.push(rendered);
            self.tables += 1;
        }
        Ok(())
    }

    fn cell(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        cell: &Element,
    ) -> Result<String, ConvertError> {
        let mut out = String::new();
        for node in &cell.children {
            match node {
                Node::Text(text) => out.push_str(text),
                Node::Element(element) if element.name == "p" || element.name == "h" => {
                    let text = self.inline(zip, element)?;
                    let text = text.trim();
                    if !text.is_empty() {
                        if !out.trim().is_empty() {
                            out.push(' ');
                        }
                        out.push_str(text);
                    }
                }
                Node::Element(element) => {
                    out.push_str(&self.inline(zip, element)?);
                }
            }
        }
        Ok(out.trim().to_string())
    }

    fn inline(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        element: &Element,
    ) -> Result<String, ConvertError> {
        let mut out = String::new();
        for node in &element.children {
            match node {
                Node::Text(text) => out.push_str(text),
                Node::Element(child) => match child.name.as_str() {
                    "s" => {
                        let count = child
                            .attr("c")
                            .and_then(|value| value.parse::<usize>().ok())
                            .unwrap_or(1)
                            .min(100);
                        out.push_str(&" ".repeat(count));
                    }
                    "tab" => out.push('\t'),
                    "line-break" => out.push('\n'),
                    "a" => {
                        let label = self.inline(zip, child)?;
                        match child.attr("href") {
                            Some(href) if !href.is_empty() => {
                                out.push('[');
                                out.push_str(label.trim());
                                out.push_str("](");
                                out.push_str(&escape_link(href));
                                out.push(')');
                            }
                            _ => out.push_str(&label),
                        }
                    }
                    "image" => {
                        let alt = child
                            .attr("name")
                            .or_else(|| child.attr("title"))
                            .unwrap_or("image");
                        if let Some(path) = self.add_image(zip, child)? {
                            out.push_str(&format!("![{alt}]({path})"));
                        }
                    }
                    "note" => self.notes += 1,
                    "annotation" => self.annotations += 1,
                    "bookmark" | "bookmark-start" | "bookmark-end" | "meta" | "meta-field" => {}
                    _ => out.push_str(&self.inline(zip, child)?),
                },
            }
        }
        Ok(out)
    }

    fn add_image(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        image: &Element,
    ) -> Result<Option<String>, ConvertError> {
        let Some(href) = image.attr("href") else {
            self.missing_images += 1;
            return Ok(None);
        };
        let Some(part) = ooxml::resolve_target("content.xml", href) else {
            self.missing_images += 1;
            return Ok(None);
        };
        match self.media.add(zip, &part).map_err(|error| invalid(&error))? {
            MediaOutcome::Added(path) => Ok(Some(path)),
            MediaOutcome::Missing => {
                self.missing_images += 1;
                Ok(None)
            }
            MediaOutcome::UnsupportedType => Ok(None),
        }
    }
}

fn repeat(element: &Element, name: &str) -> usize {
    element
        .attr(name)
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(1)
        .clamp(1, MAX_REPEAT)
}

/// Keep a link target on one line and stop a stray `)` from ending it early.
fn escape_link(href: &str) -> String {
    href.replace(' ', "%20")
        .replace('(', "%28")
        .replace(')', "%29")
}

fn invalid(message: &str) -> ConvertError {
    ConvertError::InvalidOdt {
        message: message.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_link_targets() {
        assert_eq!(
            escape_link("https://example.com/a (b)"),
            "https://example.com/a%20%28b%29"
        );
    }
}
