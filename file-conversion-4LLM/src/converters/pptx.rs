use std::collections::{HashMap, HashSet};
use std::io::Cursor;

use serde_json::json;
use zip::ZipArchive;

use super::charts::parse_chart;
use super::embedded::{EmbeddedOutcome, EmbeddedStore};
use super::smartart::parse_diagram;
use crate::converters::{Converted, OutputFile, artifact, markdown_table, warning};
use crate::error::ConvertError;
use crate::manifest::OcrLanguage;
use crate::ooxml::{self, MediaOutcome, MediaStore};
use crate::xmltree::{self, Element, Node};

/// Convert one PPTX presentation into Markdown per slide, tables, and images.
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
    let comment_parts: Vec<String> = zip
        .file_names()
        .filter(|name| {
            name.starts_with("ppt/comments/")
                && name.ends_with(".xml")
                && !name.contains("/_rels/")
        })
        .map(str::to_string)
        .collect();
    let mut extracted_comment_parts = HashSet::new();

    let presentation_xml = ooxml::part_text(&mut zip, "ppt/presentation.xml")
        .map_err(|error| invalid(&error))?
        .ok_or_else(|| invalid("ppt/presentation.xml is missing; this is not a PPTX file"))?;
    let presentation = xmltree::parse(&presentation_xml)
        .map_err(|error| invalid(&format!("ppt/presentation.xml is not valid XML: {error}")))?;
    let rels = ooxml::relationships(&mut zip, "ppt/presentation.xml")
        .map_err(|error| invalid(&error))?;
    let comment_authors = read_comment_authors(&mut zip)?;
    let modern_comment_authors = read_modern_comment_authors(&mut zip, &rels)?;

    let mut slide_parts = Vec::new();
    if let Some(list) = presentation.child("presentation").and_then(|value| value.child("sldIdLst")) {
        for slide in list.children_named("sldId") {
            let Some(id) = slide.attr("r:id").or_else(|| slide.attr_local("id")) else {
                continue;
            };
            if let Some(rel) = rels.get(id) {
                if let Some(part) = ooxml::resolve_target("ppt/presentation.xml", &rel.target) {
                    slide_parts.push(part);
                }
            }
        }
    }
    if slide_parts.is_empty() {
        return Err(invalid("the presentation has no slides"));
    }

    let slide_numbers: HashMap<String, usize> = slide_parts
        .iter()
        .enumerate()
        .map(|(index, part)| (part.clone(), index + 1))
        .collect();
    let mut renderer = Renderer {
        media: MediaStore::default(),
        slides: Vec::new(),
        chart_files: Vec::new(),
        chart_paths: Vec::new(),
        chart_failures: 0,
        smartart_count: 0,
        smartart_failures: 0,
        embedded: EmbeddedStore::default(),
        ocr_language,
        depth,
        merged_cells: false,
        missing_images: 0,
        slide_numbers,
        links_extracted: 0,
        links_failed: 0,
    };

    for part in &slide_parts {
        let xml = ooxml::part_text(&mut zip, part)
            .map_err(|error| invalid(&error))?
            .ok_or_else(|| invalid(&format!("slide part '{part}' is missing")))?;
        let root = xmltree::parse(&xml)
            .map_err(|error| invalid(&format!("slide '{part}' is not valid XML: {error}")))?;
        let slide_rels =
            ooxml::relationships(&mut zip, part).map_err(|error| invalid(&error))?;

        let mut slide = Slide::default();
        if let Some(tree) = root
            .child("sld")
            .and_then(|value| value.child("cSld"))
            .and_then(|value| value.child("spTree"))
        {
            renderer.tree(&mut zip, part, tree, &slide_rels, &mut slide)?;
        }

        if let Some(notes_part) = slide_rels
            .values()
            .find(|rel| rel.kind.ends_with("/notesSlide"))
            .and_then(|rel| ooxml::resolve_target(part, &rel.target))
        {
            slide.notes = read_notes(
                &mut zip,
                &notes_part,
                &mut renderer.media,
                &mut renderer.missing_images,
                &renderer.slide_numbers,
                &mut renderer.links_extracted,
                &mut renderer.links_failed,
            )?;
        }

        let mut comment_rels: Vec<(&String, &ooxml::Relationship)> = slide_rels.iter().collect();
        comment_rels.sort_by(|left, right| left.0.cmp(right.0));
        let mut modern_comments: Vec<SlideComment> = Vec::new();
        let mut legacy_comments: Vec<SlideComment> = Vec::new();
        for (_, rel) in comment_rels {
            if !rel.kind.ends_with("/comments") {
                continue;
            }
            let Some(comment_part) = ooxml::resolve_target(part, &rel.target) else {
                continue;
            };
            let modern = is_modern_comment_rel(&rel.kind, &comment_part);
            let parsed = if modern {
                read_modern_comments(&mut zip, &comment_part, &modern_comment_authors)?
            } else {
                read_comments(&mut zip, &comment_part, &comment_authors)?
            };
            let Some(comments) = parsed else {
                continue;
            };
            extracted_comment_parts.insert(comment_part);
            if modern {
                modern_comments.extend(comments);
            } else {
                legacy_comments.extend(comments);
            }
        }
        let mut comments = modern_comments;
        if !comments.is_empty() {
            let existing: HashSet<(String, String)> =
                comments.iter().map(comment_key).collect();
            for comment in legacy_comments {
                if !existing.contains(&comment_key(&comment)) {
                    comments.push(comment);
                }
            }
        } else {
            comments = legacy_comments;
        }
        slide.comments = comments;

        renderer.slides.push(slide);
    }

    let mut warnings = Vec::new();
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
                "{} chart(s) could not be read; their slide text is kept.",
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
                "{} embedded object(s) could not be extracted (missing part, unreadable data, or over the size or count limit).",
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
    if renderer.media.skipped > 0 {
        warnings.push(warning(
            "MEDIA_TYPE_SKIPPED",
            &format!(
                "{} embedded media file(s) have a type this stage does not copy.",
                renderer.media.skipped
            ),
        ));
    }
    if renderer.missing_images > 0 {
        warnings.push(warning(
            "IMAGE_NOT_EXTRACTED",
            &format!(
                "{} image reference(s) could not be resolved inside the presentation.",
                renderer.missing_images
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
    if renderer.merged_cells {
        warnings.push(warning(
            "MERGED_CELLS_FLATTENED",
            "Merged table cells are written as separate cells; merge ranges are not kept.",
        ));
    }
    if zip.file_names().any(|name| name == "ppt/vbaProject.bin") {
        warnings.push(warning(
            "MACROS_IGNORED",
            "The presentation contains macros. They were not read or run.",
        ));
    }
    let remaining_comments = comment_parts
        .iter()
        .filter(|part| !extracted_comment_parts.contains(*part))
        .count();
    if remaining_comments > 0 {
        warnings.push(warning(
            "COMMENTS_NOT_EXTRACTED",
            &format!(
                "{remaining_comments} comment part(s) could not be extracted."
            ),
        ));
    }

    let mut files = Vec::new();
    let mut artifacts = Vec::new();
    let mut content = String::new();
    let mut text_found = false;

    for (index, slide) in renderer.slides.iter().enumerate() {
        let number = index + 1;
        let mut markdown = format!("# Slide {number}\n");
        if let Some(title) = slide.title.as_deref().map(str::trim).filter(|value| !value.is_empty()) {
            markdown.push_str(&format!("\n## {title}\n"));
            text_found = true;
        }
        if !slide.blocks.is_empty() {
            markdown.push('\n');
            markdown.push_str(&slide.blocks.join("\n\n"));
            markdown.push('\n');
            text_found = true;
        }
        if !slide.notes.is_empty() {
            markdown.push_str("\n### Notes\n\n");
            markdown.push_str(&slide.notes.join("\n\n"));
            markdown.push('\n');
            text_found = true;
        }
        if !slide.comments.is_empty() {
            markdown.push_str("\n### Comments\n\n");
            for comment in &slide.comments {
                markdown.push_str("- ");
                if let Some(author) = comment.author.as_deref() {
                    markdown.push_str(author);
                    if comment.resolved {
                        markdown.push_str(" [resolved]");
                    }
                    markdown.push_str(": ");
                } else if comment.resolved {
                    markdown.push_str("[resolved] ");
                }
                markdown.push_str(&comment.text);
                markdown.push('\n');
                for reply in &comment.replies {
                    markdown.push_str("  - ");
                    if let Some(author) = reply.author.as_deref() {
                        markdown.push_str(author);
                        markdown.push_str(": ");
                    }
                    markdown.push_str(&reply.text);
                    markdown.push('\n');
                }
            }
            text_found = true;
        }

        let path = format!("slides/slide_{number:02}.md");
        files.push(OutputFile {
            path: path.clone(),
            bytes: markdown.clone().into_bytes(),
        });
        artifacts.push(artifact("slide", &path));

        if number > 1 {
            content.push_str("\n\n");
        }
        content.push_str(&markdown);
    }

    files.insert(
        0,
        OutputFile {
            path: "content.md".to_string(),
            bytes: content.into_bytes(),
        },
    );
    artifacts.insert(0, artifact("content", "content.md"));

    let images: Vec<String> = renderer
        .media
        .files
        .iter()
        .map(|file| file.path.clone())
        .collect();
    for path in &images {
        artifacts.push(artifact("image", path));
    }
    files.extend(renderer.media.files);
    let chart_count = renderer.chart_files.len();
    files.extend(renderer.chart_files);
    for path in &renderer.chart_paths {
        artifacts.push(artifact("chart", path));
    }
    let embedded_metadata = renderer
        .embedded
        .metadata_file()
        .map_err(|error| invalid(&error))?;
    let embedded_summary = renderer.embedded.summary();
    let has_embedded_metadata = embedded_metadata.is_some();
    files.extend(renderer.embedded.files);
    if let Some(file) = embedded_metadata {
        files.push(file);
    }
    artifacts.extend(renderer.embedded.artifacts);
    if has_embedded_metadata {
        artifacts.push(artifact("embeddings", "metadata/embeddings.json"));
    }

    if !text_found {
        warnings.push(warning(
            "NO_TEXT",
            "No narrative text was found in the presentation.",
        ));
    }

    let comment_count: usize = renderer
        .slides
        .iter()
        .map(|slide| {
            slide
                .comments
                .iter()
                .map(|comment| 1 + comment.replies.len())
                .sum::<usize>()
        })
        .sum();
    let mut summary = vec![format!(
        "Presentation: {} slides, {} images, {} charts.",
        renderer.slides.len(),
        images.len(),
        chart_count
    )];
    if comment_count > 0 {
        summary.push(format!("Slide comments extracted: {comment_count}."));
    }
    if renderer.smartart_count > 0 {
        summary.push(format!(
            "SmartArt diagrams extracted: {}.",
            renderer.smartart_count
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

#[derive(Default)]
struct Slide {
    title: Option<String>,
    blocks: Vec<String>,
    notes: Vec<String>,
    comments: Vec<SlideComment>,
}

struct SlideComment {
    author: Option<String>,
    text: String,
    resolved: bool,
    replies: Vec<SlideReply>,
}

struct SlideReply {
    author: Option<String>,
    text: String,
}

struct Renderer {
    media: MediaStore,
    slides: Vec<Slide>,
    chart_files: Vec<OutputFile>,
    chart_paths: Vec<String>,
    chart_failures: usize,
    smartart_count: usize,
    smartart_failures: usize,
    embedded: EmbeddedStore,
    ocr_language: OcrLanguage,
    depth: usize,
    merged_cells: bool,
    missing_images: usize,
    slide_numbers: HashMap<String, usize>,
    links_extracted: usize,
    links_failed: usize,
}

impl Renderer {
    fn tree(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        part: &str,
        tree: &Element,
        rels: &HashMap<String, ooxml::Relationship>,
        slide: &mut Slide,
    ) -> Result<(), ConvertError> {
        for node in &tree.children {
            let Node::Element(element) = node else {
                continue;
            };
            match element.name.as_str() {
                "sp" => self.shape(zip, part, rels, element, slide)?,
                "pic" => self.picture(zip, part, rels, element, slide)?,
                "graphicFrame" => self.graphic_frame(zip, part, rels, element, slide)?,
                "grpSp" => self.tree(zip, part, element, rels, slide)?,
                "AlternateContent" => {
                    let choice = element
                        .child("Choice")
                        .or_else(|| element.child("Fallback"));
                    if let Some(choice) = choice {
                        self.tree(zip, part, choice, rels, slide)?;
                    }
                }
                "contentPart" | "oleObj" => self.embedded.skip(),
                _ => {}
            }
        }
        Ok(())
    }

    fn shape(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        part: &str,
        rels: &HashMap<String, ooxml::Relationship>,
        shape: &Element,
        slide: &mut Slide,
    ) -> Result<(), ConvertError> {
        let placeholder = shape
            .child("nvSpPr")
            .and_then(|value| value.child("nvPr"))
            .and_then(|value| value.child("ph"))
            .and_then(|value| value.attr("type"));
        let is_title = matches!(placeholder, Some("title" | "ctrTitle"));

        let Some(body) = shape.child("txBody") else {
            return Ok(());
        };

        for paragraph in body.children_named("p") {
            let text = paragraph_text(
                zip,
                part,
                rels,
                paragraph,
                &mut self.media,
                &mut self.missing_images,
                &self.slide_numbers,
                &mut self.links_extracted,
                &mut self.links_failed,
            )?;
            let text = text.trim();
            if text.is_empty() {
                continue;
            }
            if is_title && slide.title.is_none() {
                slide.title = Some(text.to_string());
                continue;
            }
            let properties = paragraph.child("pPr");
            let level = properties
                .and_then(|value| value.attr("lvl"))
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or(0);
            let marker = if properties.is_some_and(|value| {
                value.child("buAutoNum").is_some()
            }) {
                "1."
            } else if properties.is_some_and(|value| value.child("buChar").is_some()) {
                "-"
            } else if level > 0 {
                "-"
            } else {
                ""
            };
            let block = if marker.is_empty() {
                text.to_string()
            } else {
                format!("{}{marker} {text}", "  ".repeat(level))
            };
            slide.blocks.push(block);
        }
        Ok(())
    }

    fn picture(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        part: &str,
        rels: &HashMap<String, ooxml::Relationship>,
        picture: &Element,
        slide: &mut Slide,
    ) -> Result<(), ConvertError> {
        let mut embed: Option<String> = None;
        let mut link: Option<String> = None;
        let mut alt = String::new();
        picture.walk(&mut |element| match element.name.as_str() {
            "blip" => {
                if embed.is_none() {
                    embed = element.attr("embed").map(str::to_string);
                }
                if link.is_none() {
                    link = element.attr("link").map(str::to_string);
                }
            }
            "cNvPr" => {
                if let Some(value) = element.attr("descr") {
                    alt = value.to_string();
                }
            }
            _ => {}
        });

        if let Some(id) = embed {
            let target = rels
                .get(&id)
                .and_then(|rel| ooxml::resolve_target(part, &rel.target));
            let outcome = match target {
                Some(image_part) => self.media.add(zip, &image_part).map_err(|error| invalid(&error))?,
                None => MediaOutcome::Missing,
            };
            match outcome {
                MediaOutcome::Added(path) => {
                    slide.blocks.push(format!("![{}]({path})", alt.trim()))
                }
                MediaOutcome::Missing => self.missing_images += 1,
                MediaOutcome::UnsupportedType => {}
            }
        } else if link.is_some_and(|target| {
            !(target.starts_with("http://") || target.starts_with("https://"))
        }) {
            self.missing_images += 1;
        }
        Ok(())
    }

    fn vml_preview(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        part: &str,
        rels: &HashMap<String, ooxml::Relationship>,
        spid: Option<&str>,
        slide: &mut Slide,
    ) -> Result<(), ConvertError> {
        let Some(spid) = spid else {
            return Ok(());
        };
        for rel in rels.values() {
            if !rel.kind.ends_with("/vmlDrawing") {
                continue;
            }
            let Some(vml_part) = ooxml::resolve_target(part, &rel.target) else {
                continue;
            };
            let Some(xml) = ooxml::part_text(zip, &vml_part).map_err(|error| invalid(&error))? else {
                continue;
            };
            let Ok(root) = xmltree::parse(&xml) else {
                continue;
            };
            let mut rel_id: Option<String> = None;
            root.walk(&mut |element| {
                if element.name == "shape" && element.attr("id") == Some(spid) {
                    if let Some(image) = find_element(element, "imagedata") {
                        rel_id = image
                            .attr("o:relid")
                            .or_else(|| image.attr("r:id"))
                            .map(str::to_string);
                    }
                }
            });
            let Some(rel_id) = rel_id else {
                continue;
            };
            let vml_rels =
                ooxml::relationships(zip, &vml_part).map_err(|error| invalid(&error))?;
            let Some(image_part) = vml_rels.get(&rel_id).and_then(|image_rel| {
                ooxml::resolve_target(&vml_part, &image_rel.target)
            }) else {
                continue;
            };
            match self.media.add(zip, &image_part).map_err(|error| invalid(&error))? {
                MediaOutcome::Added(path) => slide.blocks.push(format!("![]({path})")),
                MediaOutcome::Missing => self.missing_images += 1,
                MediaOutcome::UnsupportedType => {}
            }
        }
        Ok(())
    }

    fn graphic_frame(
        &mut self,
        zip: &mut ZipArchive<Cursor<&[u8]>>,
        part: &str,
        rels: &HashMap<String, ooxml::Relationship>,
        frame: &Element,
        slide: &mut Slide,
    ) -> Result<(), ConvertError> {
        if let Some(table) = find_element(frame, "tbl") {
            let mut rows: Vec<Vec<String>> = Vec::new();
            for row in table.children_named("tr") {
                let mut cells = Vec::new();
                for cell in row.children_named("tc") {
                    if cell.attr("gridSpan").is_some()
                        || cell.attr("rowSpan").is_some()
                        || cell.attr("hMerge").is_some()
                        || cell.attr("vMerge").is_some()
                    {
                        self.merged_cells = true;
                    }
                    let mut text = String::new();
                    if let Some(body) = cell.child("txBody") {
                        let mut paragraphs = Vec::new();
                        for paragraph in body.children_named("p") {
                            let value = paragraph_text(
                                zip,
                                part,
                                rels,
                                paragraph,
                                &mut self.media,
                                &mut self.missing_images,
                                &self.slide_numbers,
                                &mut self.links_extracted,
                                &mut self.links_failed,
                            )?;
                            let value = value.trim();
                            if !value.is_empty() {
                                paragraphs.push(value.to_string());
                            }
                        }
                        text = paragraphs.join(" ");
                    }
                    cells.push(text);
                }
                if !cells.is_empty() {
                    rows.push(cells);
                }
            }
            if !rows.is_empty() {
                slide.blocks.push(markdown_table(&rows));
            }
        }
        if let Some(rel_ids) = find_element(frame, "relIds") {
            let target = rel_ids
                .attr("dm")
                .and_then(|id| rels.get(id))
                .and_then(|rel| ooxml::resolve_target(part, &rel.target));
            let texts = target
                .as_deref()
                .and_then(|diagram_part| ooxml::part_text(zip, diagram_part).ok().flatten())
                .and_then(|xml| parse_diagram(&xml).ok());
            match texts {
                Some(texts) if !texts.is_empty() => {
                    slide.blocks.push(texts.join("; "));
                    self.smartart_count += 1;
                }
                Some(_) => {}
                None => self.smartart_failures += 1,
            }
        }
        if let Some(chart) = find_element(frame, "chart") {
            let rel_id = chart.attr("r:id").or_else(|| chart.attr_local("id"));
            let target = rel_id
                .and_then(|id| rels.get(id))
                .and_then(|rel| ooxml::resolve_target(part, &rel.target));
            let mut extracted = false;
            if let Some(chart_part) = target
                && let Some(xml) =
                    ooxml::part_text(zip, &chart_part).map_err(|error| invalid(&error))?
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
                slide
                    .blocks
                    .push(format!("Chart: {label} ([data]({path}))"));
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
        if let Some(ole) = find_element(frame, "oleObj") {
            let rel_id = ole.attr("r:id").or_else(|| ole.attr_local("id"));
            let prog_id = ole.attr("progId").or_else(|| ole.attr("ProgID"));
            let target = rel_id
                .and_then(|id| rels.get(id))
                .and_then(|rel| ooxml::resolve_target(part, &rel.target));
            match target {
                Some(embedded_part) => {
                    let ocr = self.ocr_language;
                    let depth = self.depth;
                    if let EmbeddedOutcome::Added { markdown } = self
                        .embedded
                        .add(zip, &embedded_part, prog_id, ocr, depth)
                        .map_err(|error| invalid(&error))?
                    {
                        slide.blocks.push(markdown);
                    }
                }
                None => self.embedded.skip(),
            }
            if let Some(picture) = find_element(frame, "pic") {
                self.picture(zip, part, rels, picture, slide)?;
            } else {
                let spid = ole.attr("spid").map(str::to_string);
                self.vml_preview(zip, part, rels, spid.as_deref(), slide)?;
            }
        }
        Ok(())
    }
}

fn paragraph_text(
    zip: &mut ZipArchive<Cursor<&[u8]>>,
    part: &str,
    rels: &HashMap<String, ooxml::Relationship>,
    paragraph: &Element,
    media: &mut MediaStore,
    missing_images: &mut usize,
    slide_numbers: &HashMap<String, usize>,
    links_extracted: &mut usize,
    links_failed: &mut usize,
) -> Result<String, ConvertError> {
    let mut out = String::new();
    walk_paragraph(
        zip,
        part,
        rels,
        paragraph,
        &mut out,
        media,
        missing_images,
        slide_numbers,
        links_extracted,
        links_failed,
    )?;
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn walk_paragraph(
    zip: &mut ZipArchive<Cursor<&[u8]>>,
    part: &str,
    rels: &HashMap<String, ooxml::Relationship>,
    element: &Element,
    out: &mut String,
    media: &mut MediaStore,
    missing_images: &mut usize,
    slide_numbers: &HashMap<String, usize>,
    links_extracted: &mut usize,
    links_failed: &mut usize,
) -> Result<(), ConvertError> {
    for node in &element.children {
        match node {
            Node::Text(text) => out.push_str(text),
            Node::Element(child) => match child.name.as_str() {
                "t" => out.push_str(&child.text()),
                "br" => out.push('\n'),
                "pPr" => {}
                "r" => {
                    let properties = child.child("rPr");
                    let bold = properties
                        .and_then(|value| value.attr("b"))
                        .is_some_and(is_on);
                    let italic = properties
                        .and_then(|value| value.attr("i"))
                        .is_some_and(is_on);
                    let strike = properties
                        .and_then(|value| value.attr("strike"))
                        .is_some_and(|value| {
                            !value.eq_ignore_ascii_case("noStrike")
                                && !value.eq_ignore_ascii_case("none")
                                && value != "0"
                                && !value.eq_ignore_ascii_case("false")
                        });
                    let link = match properties.and_then(|value| value.child("hlinkClick")) {
                        Some(click) => link_target(
                            click,
                            part,
                            rels,
                            slide_numbers,
                            links_failed,
                        ),
                        None => None,
                    };
                    let mut inner = String::new();
                    walk_paragraph(
                        zip,
                        part,
                        rels,
                        child,
                        &mut inner,
                        media,
                        missing_images,
                        slide_numbers,
                        links_extracted,
                        links_failed,
                    )?;
                    let mut text = wrap_run(&inner, bold, italic, strike);
                    if let Some(target) = link {
                        *links_extracted += 1;
                        text = wrap_link(text, &target);
                    }
                    out.push_str(&text);
                }
                "pic" => {
                    let mut embed = None;
                    child.walk(&mut |value| {
                        if embed.is_none() && value.name == "blip" {
                            embed = value.attr("embed").map(str::to_string);
                        }
                    });
                    if let Some(id) = embed {
                        let target = rels
                            .get(&id)
                            .and_then(|rel| ooxml::resolve_target(part, &rel.target));
                        let outcome = match target {
                            Some(image_part) => {
                                media.add(zip, &image_part).map_err(|error| invalid(&error))?
                            }
                            None => MediaOutcome::Missing,
                        };
                        match outcome {
                            MediaOutcome::Added(path) => {
                                out.push_str(&format!("![]({path})"));
                                continue;
                            }
                            MediaOutcome::Missing => *missing_images += 1,
                            MediaOutcome::UnsupportedType => {}
                        }
                    }
                }
                _ => walk_paragraph(
                    zip,
                    part,
                    rels,
                    child,
                    out,
                    media,
                    missing_images,
                    slide_numbers,
                    links_extracted,
                    links_failed,
                )?,
            },
        }
    }
    Ok(())
}

/// Resolve one `a:hlinkClick` to a Markdown link target.
fn link_target(
    click: &Element,
    part: &str,
    rels: &HashMap<String, ooxml::Relationship>,
    slide_numbers: &HashMap<String, usize>,
    links_failed: &mut usize,
) -> Option<String> {
    // Action-only links such as "next slide" have no readable target.
    let Some(id) = click.attr("r:id").or_else(|| click.attr("id")) else {
        return None;
    };
    let Some(rel) = rels.get(id) else {
        *links_failed += 1;
        return None;
    };
    if rel.kind.ends_with("/slide") {
        if let Some(number) = ooxml::resolve_target(part, &rel.target)
            .and_then(|target| slide_numbers.get(&target).copied())
        {
            return Some(format!("#slide-{number}"));
        }
        *links_failed += 1;
        return None;
    }
    let target = rel.target.trim();
    if target.starts_with("http://")
        || target.starts_with("https://")
        || target.starts_with("mailto:")
    {
        Some(target.to_string())
    } else {
        *links_failed += 1;
        None
    }
}

/// Keep the run text as the link label and keep outer spaces outside it.
fn wrap_link(inner: String, target: &str) -> String {
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        return inner;
    }
    let leading = inner.len() - inner.trim_start().len();
    let trailing = inner.len() - inner.trim_end().len();
    let escaped = target
        .replace(' ', "%20")
        .replace('(', "%28")
        .replace(')', "%29");
    format!(
        "{}[{}]({}){}",
        &inner[..leading],
        trimmed,
        escaped,
        &inner[inner.len() - trailing..]
    )
}

fn is_on(value: &str) -> bool {
    value == "1" || value.eq_ignore_ascii_case("true")
}

/// Wrap the non-space core of a run with Markdown emphasis markers.
fn wrap_run(inner: &str, bold: bool, italic: bool, strike: bool) -> String {
    if (!bold && !italic && !strike) || inner.trim().is_empty() {
        return inner.to_string();
    }
    let leading_len = inner.len() - inner.trim_start().len();
    let rest = &inner[leading_len..];
    let trailing_len = rest.len() - rest.trim_end().len();
    let core = &rest[..rest.len() - trailing_len];
    let mut text = core.to_string();
    if italic {
        text = format!("*{text}*");
    }
    if bold {
        text = format!("**{text}**");
    }
    if strike {
        text = format!("~~{text}~~");
    }
    format!(
        "{}{}{}",
        &inner[..leading_len],
        text,
        &rest[rest.len() - trailing_len..]
    )
}

fn read_notes(
    zip: &mut ZipArchive<Cursor<&[u8]>>,
    part: &str,
    media: &mut MediaStore,
    missing_images: &mut usize,
    slide_numbers: &HashMap<String, usize>,
    links_extracted: &mut usize,
    links_failed: &mut usize,
) -> Result<Vec<String>, ConvertError> {
    let Some(xml) = ooxml::part_text(zip, part).map_err(|error| invalid(&error))? else {
        return Ok(Vec::new());
    };
    let root = xmltree::parse(&xml)
        .map_err(|error| invalid(&format!("notes part '{part}' is not valid XML: {error}")))?;
    let rels = ooxml::relationships(zip, part).map_err(|error| invalid(&error))?;
    let mut lines = Vec::new();
    let mut shapes = Vec::new();
    root.walk(&mut |element| {
        if element.name == "sp" {
            shapes.push(element);
        }
    });
    for shape in shapes {
        let placeholder = shape
            .child("nvSpPr")
            .and_then(|value| value.child("nvPr"))
            .and_then(|value| value.child("ph"))
            .and_then(|value| value.attr("type"));
        if matches!(placeholder, Some("sldImg" | "sldNum" | "hdr" | "ftr" | "dt")) {
            continue;
        }
        let Some(body) = shape.child("txBody") else {
            continue;
        };
        for paragraph in body.children_named("p") {
            let text = paragraph_text(
                zip,
                part,
                &rels,
                paragraph,
                media,
                missing_images,
                slide_numbers,
                links_extracted,
                links_failed,
            )?;
            let text = text.trim().to_string();
            if !text.is_empty() {
                lines.push(text);
            }
        }
    }
    Ok(lines)
}

fn read_comment_authors(
    zip: &mut ZipArchive<Cursor<&[u8]>>,
) -> Result<HashMap<String, String>, ConvertError> {
    let Some(xml) = ooxml::part_text(zip, "ppt/commentAuthors.xml").map_err(|error| invalid(&error))?
    else {
        return Ok(HashMap::new());
    };
    let root = xmltree::parse(&xml)
        .map_err(|error| invalid(&format!("comment authors are not valid XML: {error}")))?;
    let Some(list) = root.child("cmAuthorLst") else {
        return Ok(HashMap::new());
    };
    let mut authors = HashMap::new();
    for author in list.children_named("cmAuthor") {
        let Some(id) = author.attr("id") else {
            continue;
        };
        let name = author
            .attr("name")
            .map(collapse_whitespace)
            .filter(|value| !value.is_empty())
            .or_else(|| {
                author
                    .attr("initials")
                    .map(collapse_whitespace)
                    .filter(|value| !value.is_empty())
            });
        if let Some(name) = name {
            authors.insert(id.to_string(), name);
        }
    }
    Ok(authors)
}

/// Read legacy slide comments. Returns `None` for a part this stage does not
/// understand, so the caller can keep a warning for it.
fn read_comments(
    zip: &mut ZipArchive<Cursor<&[u8]>>,
    part: &str,
    authors: &HashMap<String, String>,
) -> Result<Option<Vec<SlideComment>>, ConvertError> {
    let Some(xml) = ooxml::part_text(zip, part).map_err(|error| invalid(&error))? else {
        return Ok(None);
    };
    let root = xmltree::parse(&xml)
        .map_err(|error| invalid(&format!("comments part '{part}' is not valid XML: {error}")))?;
    let Some(list) = root.child("cmLst") else {
        return Ok(None);
    };
    let entries: Vec<&Element> = list.children_named("cm").collect();
    if !entries.is_empty() && !entries.iter().any(|entry| entry.child("text").is_some()) {
        return Ok(None);
    }

    let mut comments = Vec::new();
    for entry in entries {
        let text = entry
            .children_named("text")
            .map(|value| collapse_whitespace(&value.text()))
            .filter(|value| !value.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if text.is_empty() {
            continue;
        }
        let author = entry
            .attr("authorId")
            .and_then(|id| authors.get(id))
            .cloned();
        comments.push(SlideComment {
            author,
            text,
            resolved: false,
            replies: Vec::new(),
        });
    }
    Ok(Some(comments))
}

fn is_modern_comment_rel(kind: &str, target: &str) -> bool {
    (kind.contains("schemas.microsoft.com/office/") && kind.ends_with("/comments"))
        || target.starts_with("ppt/comments/modernComment")
}

fn comment_key(comment: &SlideComment) -> (String, String) {
    (
        comment
            .author
            .as_deref()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase(),
        collapse_whitespace(&comment.text).to_ascii_lowercase(),
    )
}

fn read_modern_comment_authors(
    zip: &mut ZipArchive<Cursor<&[u8]>>,
    presentation_rels: &HashMap<String, ooxml::Relationship>,
) -> Result<HashMap<String, String>, ConvertError> {
    let mut parts: Vec<String> = presentation_rels
        .values()
        .filter(|rel| {
            rel.kind.contains("schemas.microsoft.com/office/") && rel.kind.ends_with("/authors")
        })
        .filter_map(|rel| ooxml::resolve_target("ppt/presentation.xml", &rel.target))
        .collect();
    parts.sort();
    parts.dedup();
    if parts.is_empty() {
        parts.push("ppt/authors.xml".to_string());
    }
    let mut authors = HashMap::new();
    for part in parts {
        let Some(xml) = ooxml::part_text(zip, &part).map_err(|error| invalid(&error))? else {
            continue;
        };
        let root = xmltree::parse(&xml).map_err(|error| {
            invalid(&format!(
                "comment authors part '{part}' is not valid XML: {error}"
            ))
        })?;
        let Some(list) = root.child("authorLst") else {
            continue;
        };
        for author in list.children_named("author") {
            let Some(id) = author.attr("id") else {
                continue;
            };
            let name = author
                .attr("name")
                .map(collapse_whitespace)
                .filter(|value| !value.is_empty())
                .or_else(|| {
                    author
                        .attr("initials")
                        .map(collapse_whitespace)
                        .filter(|value| !value.is_empty())
                });
            if let Some(name) = name {
                authors.insert(guid_key(id), name);
            }
        }
    }
    Ok(authors)
}

fn read_modern_comments(
    zip: &mut ZipArchive<Cursor<&[u8]>>,
    part: &str,
    authors: &HashMap<String, String>,
) -> Result<Option<Vec<SlideComment>>, ConvertError> {
    let Some(xml) = ooxml::part_text(zip, part).map_err(|error| invalid(&error))? else {
        return Ok(None);
    };
    let root = xmltree::parse(&xml).map_err(|error| {
        invalid(&format!(
            "modern comments part '{part}' is not valid XML: {error}"
        ))
    })?;
    let Some(list) = root.child("cmLst") else {
        return Ok(None);
    };
    let entries: Vec<&Element> = list.children_named("cm").collect();
    if !entries.is_empty() && !entries.iter().any(|entry| entry.child("txBody").is_some()) {
        return Ok(None);
    }
    let mut comments = Vec::new();
    for entry in entries {
        let text = entry
            .child("txBody")
            .map(comment_body_text)
            .unwrap_or_default();
        if text.is_empty() {
            continue;
        }
        let author = modern_author(authors, entry.attr("authorId").unwrap_or_default());
        let resolved = entry
            .attr("status")
            .map(|status| {
                matches!(
                    status.to_ascii_lowercase().as_str(),
                    "resolved" | "closed"
                )
            })
            .unwrap_or(false);
        let replies = entry
            .child("replyLst")
            .map(|list| {
                list.children_named("reply")
                    .filter_map(|reply| {
                        let text = reply
                            .child("txBody")
                            .map(comment_body_text)
                            .unwrap_or_default();
                        if text.is_empty() {
                            return None;
                        }
                        Some(SlideReply {
                            author: modern_author(
                                authors,
                                reply.attr("authorId").unwrap_or_default(),
                            ),
                            text,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        comments.push(SlideComment {
            author,
            text,
            resolved,
            replies,
        });
    }
    Ok(Some(comments))
}

fn comment_body_text(body: &Element) -> String {
    body.children_named("p")
        .map(|paragraph| collapse_whitespace(&paragraph.text()))
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn modern_author(authors: &HashMap<String, String>, id: &str) -> Option<String> {
    if id.trim().is_empty() {
        return None;
    }
    authors.get(&guid_key(id)).cloned()
}

fn guid_key(value: &str) -> String {
    value
        .trim()
        .trim_matches(|character: char| character == '{' || character == '}')
        .to_ascii_lowercase()
}

fn collapse_whitespace(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn find_element<'a>(element: &'a Element, name: &str) -> Option<&'a Element> {
    if element.name == name {
        return Some(element);
    }
    for node in &element.children {
        if let Node::Element(child) = node
            && let Some(found) = find_element(child, name)
        {
            return Some(found);
        }
    }
    None
}

fn invalid(message: &str) -> ConvertError {
    ConvertError::InvalidPptx {
        message: message.to_string(),
    }
}
