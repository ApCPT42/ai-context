use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{Cursor, Read};

use quick_xml::Reader;
use quick_xml::events::{BytesEnd, BytesStart, Event};
use serde_json::{Value, json};
use zip::ZipArchive;

use super::charts::parse_chart;
use crate::converters::{Converted, OutputFile, artifact, warning};
use crate::error::ConvertError;
use crate::staging::sanitize_stem;
use crate::xmltree;

/// Largest XML part read from the workbook.
const MAX_XML_PART: u64 = 32 * 1024 * 1024;
/// Largest image copied from the workbook.
const MAX_IMAGE_PART: u64 = 16 * 1024 * 1024;
const MAX_SHEET_ROWS: u32 = 100_000;
const MAX_SHEET_COLUMNS: u32 = 512;
const MAX_PIVOT_SHARED_ITEMS: usize = 1_000;
/// Most hyperlink entries written from one workbook.
const MAX_XLSX_HYPERLINKS: usize = 5_000;

const BUILTIN_FORMATS: &[&str] = &[
    // 0-8
    "General",
    "0",
    "0.00",
    "#,##0",
    "#,##0.00",
    "\"$\"#,##0_);(\"$\"#,##0)",
    "\"$\"#,##0_);[Red](\"$\"#,##0)",
    "\"$\"#,##0.00_);(\"$\"#,##0.00)",
    "\"$\"#,##0.00_);[Red](\"$\"#,##0.00)",
    // 9-22
    "0%",
    "0.00%",
    "0.00E+00",
    "# ?/?",
    "# ??/??",
    "mm-dd-yy",
    "d-mmm-yy",
    "d-mmm",
    "mmm-yy",
    "h:mm AM/PM",
    "h:mm:ss AM/PM",
    "h:mm",
    "h:mm:ss",
    "m/d/yy h:mm",
    // 23-36 reserved
    "General",
    "General",
    "General",
    "General",
    "General",
    "General",
    "General",
    "General",
    "General",
    "General",
    "General",
    "General",
    "General",
    "General",
    // 37-44
    "#,##0 ;(#,##0)",
    "#,##0 ;[Red](#,##0)",
    "#,##0.00;(#,##0.00)",
    "#,##0.00;[Red](#,##0.00)",
    "_(* #,##0_);_(* \\(#,##0\\);_(* \"-\"_);_(@_)",
    "_(\"$\"* #,##0_);_(\"$\"* \\(#,##0\\);_(\"$\"* \"-\"_);_(@_)",
    "_(* #,##0.00_);_(* \\(#,##0.00\\);_(* \"-\"??_);_(@_)",
    "_(\"$\"* #,##0.00_);_(\"$\"* \\(#,##0.00\\);_(\"$\"* \"-\"??_);_(@_)",
    // 45-49
    "mm:ss",
    "[h]:mm:ss",
    "mmss.0",
    "##0.0E+0",
    "@",
];

/// Convert one XLSX workbook into tables, metadata, images, and charts.
pub(crate) fn convert(source_stem: &str, bytes: &[u8]) -> Result<Converted, ConvertError> {
    let mut zip = ZipArchive::new(Cursor::new(bytes))
        .map_err(|error| invalid_xlsx(&format!("file is not a readable ZIP archive: {error}")))?;

    let workbook_text = part_text(&mut zip, "xl/workbook.xml")?
        .ok_or_else(|| invalid_xlsx("xl/workbook.xml is missing; this is not an XLSX workbook"))?;
    let workbook = parse_workbook(&workbook_text)?;
    if workbook.sheets.is_empty() {
        return Err(invalid_xlsx("the workbook has no worksheets"));
    }

    let workbook_rels = match part_text(&mut zip, "xl/_rels/workbook.xml.rels")? {
        Some(xml) => parse_relationships(&xml)?,
        None => HashMap::new(),
    };
    let shared = parse_shared_strings(part_text(&mut zip, "xl/sharedStrings.xml")?.as_deref())?;
    let styles = parse_styles(part_text(&mut zip, "xl/styles.xml")?.as_deref())?;
    let formats = &styles.formats;

    let names: Vec<String> = zip.file_names().map(str::to_string).collect();
    let mut findings = Findings {
        external_links: names
            .iter()
            .filter(|name| name.starts_with("xl/externalLinks/"))
            .count(),
        macros: names.iter().any(|name| name == "xl/vbaProject.bin"),
        ..Findings::default()
    };

    let mut used_tables = BTreeSet::new();
    let mut hyperlink_rows: Vec<HyperlinkRow> = Vec::new();
    let mut hyperlink_failures = 0usize;
    let mut sheet_meta: Vec<Value> = Vec::new();
    let mut formulas_json: Vec<Value> = Vec::new();
    let mut comments_json: Vec<Value> = Vec::new();
    let mut conditional_json: Vec<Value> = Vec::new();
    let mut validation_json: Vec<Value> = Vec::new();
    let mut pivot_json: Vec<Value> = Vec::new();
    let mut extracted_comment_parts: BTreeSet<String> = BTreeSet::new();
    let mut extracted_threaded_parts: BTreeSet<String> = BTreeSet::new();
    let mut missing_comment_parts = 0usize;
    let mut persons: HashMap<String, String> = HashMap::new();
    let mut person_parts: Vec<String> = workbook_rels
        .values()
        .filter(|rel| {
            let target = resolve_part("xl", &rel.target);
            rel.kind.ends_with("/person") || target.starts_with("xl/persons/")
        })
        .map(|rel| resolve_part("xl", &rel.target))
        .collect();
    person_parts.sort();
    person_parts.dedup();
    for person_part in person_parts {
        match part_text(&mut zip, &person_part)? {
            Some(xml) => persons.extend(parse_persons(&xml)?),
            None => missing_comment_parts += 1,
        }
    }
    let mut extracted_pivot_parts: BTreeSet<String> = BTreeSet::new();
    let mut missing_pivot_parts = 0usize;
    let mut pivot_cache_meta: HashMap<String, Value> = HashMap::new();
    let mut image_parts: HashMap<String, String> = HashMap::new();
    let mut chart_parts: HashMap<String, String> = HashMap::new();
    let mut image_entries: Vec<Value> = Vec::new();
    let mut chart_entries: Vec<Value> = Vec::new();
    let mut image_count = 0u32;
    let mut chart_count = 0u32;
    let mut chart_cache_truncated = false;

    let mut converted = Converted::default();
    let mut summary = vec![format!(
        "Workbook: {} sheets, date system {}.",
        workbook.sheets.len(),
        if workbook.date1904 { "1904" } else { "1900" }
    )];

    for (index, sheet) in workbook.sheets.iter().enumerate() {
        let part = workbook_rels
            .get(&sheet.rel_id)
            .map(|rel| resolve_part("xl", &rel.target))
            .unwrap_or_else(|| format!("xl/worksheets/sheet{}.xml", index + 1));
        let xml = part_text(&mut zip, &part)?.ok_or_else(|| {
            invalid_xlsx(&format!(
                "worksheet '{}' is missing its part '{part}'",
                sheet.name
            ))
        })?;

        let parsed = parse_sheet(&xml, &shared, formats, workbook.date1904)?;
        findings.shared_formula |= parsed.shared_formula;
        findings.limit |= parsed.limit_reached;
        findings.unapplied_formats += parsed.unapplied_formats;

        let sheet_rels = match rels_path(&part)
            .map(|path| part_text(&mut zip, &path))
            .transpose()?
            .flatten()
        {
            Some(xml) => parse_relationships(&xml)?,
            None => HashMap::new(),
        };

        let mut sheet_comments: Vec<Value> = Vec::new();
        let mut threaded_parts: Vec<(String, String)> = Vec::new();
        let mut legacy_parts: Vec<(String, String)> = Vec::new();
        for (rel_id, rel) in &sheet_rels {
            let target = resolve_part(parent_dir(&part), &rel.target);
            let threaded = rel.kind.ends_with("/threadedComment")
                || rel.kind.ends_with("/threadedComments")
                || target.starts_with("xl/threadedComments/");
            if threaded {
                threaded_parts.push((rel_id.clone(), target));
            } else if rel.kind.ends_with("/comments") {
                legacy_parts.push((rel_id.clone(), target));
            }
        }
        threaded_parts.sort();
        legacy_parts.sort();
        let mut threaded_cells: BTreeSet<String> = BTreeSet::new();
        for (_, comment_part) in threaded_parts {
            match part_text(&mut zip, &comment_part)? {
                Some(xml) => {
                    extracted_threaded_parts.insert(comment_part.clone());
                    for comment in parse_threaded_comments(&xml, &persons)? {
                        if !comment.cell.is_empty() {
                            threaded_cells.insert(comment.cell.to_ascii_uppercase());
                        }
                        let entry = comment.to_json(&sheet.name);
                        sheet_comments.push(entry.clone());
                        comments_json.push(entry);
                    }
                }
                None => missing_comment_parts += 1,
            }
        }
        for (_, comment_part) in legacy_parts {
            match part_text(&mut zip, &comment_part)? {
                Some(xml) => {
                    extracted_comment_parts.insert(comment_part.clone());
                    for comment in parse_comments(&xml)? {
                        if is_threaded_fallback(&comment, &threaded_cells) {
                            continue;
                        }
                        let entry = json!({
                            "kind": "legacy",
                            "sheet": sheet.name,
                            "cell": comment.cell,
                            "author": comment.author,
                            "text": comment.text,
                        });
                        sheet_comments.push(entry.clone());
                        comments_json.push(entry);
                    }
                }
                None => missing_comment_parts += 1,
            }
        }

        let mut sheet_pivots: Vec<Value> = Vec::new();
        let mut pivot_candidates: Vec<String> = Vec::new();
        let mut seen_pivot_parts: BTreeSet<String> = BTreeSet::new();
        for rel_id in &parsed.pivot_parts {
            match sheet_rels.get(rel_id) {
                Some(rel) if rel.kind.ends_with("/pivotTable") => {
                    let target = resolve_part(parent_dir(&part), &rel.target);
                    if seen_pivot_parts.insert(target.clone()) {
                        pivot_candidates.push(target);
                    }
                }
                _ => missing_pivot_parts += 1,
            }
        }
        let mut extra_pivots: Vec<(String, String)> = sheet_rels
            .iter()
            .filter(|(_, rel)| rel.kind.ends_with("/pivotTable"))
            .map(|(id, rel)| (id.clone(), resolve_part(parent_dir(&part), &rel.target)))
            .collect();
        extra_pivots.sort();
        for (_, target) in extra_pivots {
            if seen_pivot_parts.insert(target.clone()) {
                pivot_candidates.push(target);
            }
        }
        for pivot_part in pivot_candidates {
            if !extracted_pivot_parts.insert(pivot_part.clone()) {
                continue;
            }
            let Some(xml) = part_text(&mut zip, &pivot_part)? else {
                missing_pivot_parts += 1;
                continue;
            };
            let Some(pivot) = parse_pivot_definition(&xml, &sheet.name, &pivot_part)? else {
                missing_pivot_parts += 1;
                continue;
            };
            let cache = match find_pivot_cache_part(
                &mut zip,
                &pivot_part,
                pivot.cache_id,
                &workbook,
                &workbook_rels,
            )? {
                Some(cache_part) => {
                    if let Some(value) = pivot_cache_meta.get(&cache_part).cloned() {
                        Some(value)
                    } else {
                        match part_text(&mut zip, &cache_part)? {
                            Some(xml) => match parse_pivot_cache_definition(&xml, &cache_part)? {
                                Some((value, truncated)) => {
                                    findings.pivot_cache_truncated |= truncated;
                                    pivot_cache_meta.insert(cache_part, value.clone());
                                    Some(value)
                                }
                                None => None,
                            },
                            None => None,
                        }
                    }
                }
                None => None,
            };
            let entry = pivot.to_json(cache);
            sheet_pivots.push(entry.clone());
            pivot_json.push(entry);
        }

        let rows = parsed.cells.iter().map(|cell| cell.row + 1).max().unwrap_or(0);
        let columns = parsed
            .cells
            .iter()
            .map(|cell| cell.col + 1)
            .max()
            .unwrap_or(0);

        let sheet_hyperlinks = resolve_sheet_hyperlinks(
            &sheet.name,
            &parsed.hyperlinks,
            &parsed.cells,
            &sheet_rels,
            &mut hyperlink_rows,
            &mut hyperlink_failures,
        );

        let table_path = if rows > 0 && columns > 0 {
            let path = unique_table(&mut used_tables, &sheet.name);
            converted.files.push(OutputFile {
                path: path.clone(),
                bytes: write_sheet_csv(&parsed.cells, rows, columns)?,
            });
            converted.artifacts.push(artifact("table", &path));
            summary.push(format!(
                "Sheet '{}': {rows} rows, {columns} columns.",
                sheet.name
            ));
            Some(path)
        } else {
            findings.empty_sheets.push(sheet.name.clone());
            None
        };

        for record in &parsed.formulas {
            formulas_json.push(json!({
                "sheet": sheet.name,
                "cell": record.cell,
                "formula": record.formula,
                "cached": record.cached,
                "cached_type": record.cached_type,
                "status": record.status,
            }));
        }

        let sheet_conditional: Vec<Value> = parsed
            .conditional_rules
            .iter()
            .map(|rule| rule.to_json(&sheet.name, &styles.dxfs))
            .collect();
        conditional_json.extend(sheet_conditional.iter().cloned());
        let sheet_validations: Vec<Value> = parsed
            .data_validations
            .iter()
            .map(|rule| rule.to_json(&sheet.name))
            .collect();
        validation_json.extend(sheet_validations.iter().cloned());

        let mut sheet_images: Vec<Value> = Vec::new();
        let mut sheet_charts: Vec<Value> = Vec::new();

        if let Some(drawing_rel) = &parsed.drawing_rel
            && let Some(rel) = sheet_rels.get(drawing_rel)
        {
            let drawing_part = resolve_part(parent_dir(&part), &rel.target);
            if let Some(drawing_xml) = part_text(&mut zip, &drawing_part)? {
                let drawing_rels = match rels_path(&drawing_part)
                    .map(|path| part_text(&mut zip, &path))
                    .transpose()?
                    .flatten()
                {
                    Some(xml) => parse_relationships(&xml)?,
                    None => HashMap::new(),
                };
                for item in parse_drawing(&drawing_xml)? {
                    match item {
                        DrawingItem::Image {
                            rel_id,
                            from,
                            to,
                        } => {
                            let Some(rel) = drawing_rels.get(&rel_id) else {
                                findings.missing_images += 1;
                                continue;
                            };
                            let media = resolve_part("xl/drawings", &rel.target);
                            let output = if let Some(path) = image_parts.get(&media) {
                                path.clone()
                            } else {
                                match image_part(&mut zip, &media, MAX_IMAGE_PART)? {
                                    PartRead::Found(bytes) => {
                                        image_count += 1;
                                        let path = format!(
                                            "images/image_{image_count}.{}",
                                            image_extension(&media)
                                        );
                                        converted.files.push(OutputFile {
                                            path: path.clone(),
                                            bytes,
                                        });
                                        converted.artifacts.push(artifact("image", &path));
                                        image_parts.insert(media.clone(), path.clone());
                                        path
                                    }
                                    PartRead::Missing => {
                                        findings.missing_images += 1;
                                        continue;
                                    }
                                    PartRead::TooLarge => {
                                        findings.large_images += 1;
                                        continue;
                                    }
                                }
                            };
                            let anchor = anchor_label(from, to);
                            let entry = json!({
                                "path": output,
                                "sheet": sheet.name,
                                "anchor": anchor,
                                "part": media,
                            });
                            sheet_images.push(entry.clone());
                            image_entries.push(entry);
                        }
                        DrawingItem::Chart {
                            rel_id,
                            from,
                            to,
                        } => {
                            let Some(rel) = drawing_rels.get(&rel_id) else {
                                findings.missing_charts += 1;
                                continue;
                            };
                            let chart_part = resolve_part("xl/drawings", &rel.target);
                            let output = if let Some(path) = chart_parts.get(&chart_part) {
                                path.clone()
                            } else {
                                let Some(xml) = part_text(&mut zip, &chart_part)? else {
                                    findings.missing_charts += 1;
                                    continue;
                                };
                                let info = parse_chart(&xml).map_err(|error| {
                                    invalid_xlsx(&format!(
                                        "chart XML is not valid: {error}"
                                    ))
                                })?;
                                if info.cached_truncated {
                                    chart_cache_truncated = true;
                                }
                                chart_count += 1;
                                let path = format!("charts/chart_{chart_count}.json");
                                let body = json!({
                                    "schema_version": 1,
                                    "sheet": sheet.name,
                                    "anchor": anchor_label(from, to),
                                    "type": info.chart_type,
                                    "title": info.title,
                                    "series": info.series,
                                    "render": "unavailable",
                                });
                                let mut bytes = serde_json::to_vec_pretty(&body).map_err(
                                    |error| {
                                        invalid_xlsx(&format!(
                                            "could not build chart JSON: {error}"
                                        ))
                                    },
                                )?;
                                bytes.push(b'\n');
                                converted.files.push(OutputFile {
                                    path: path.clone(),
                                    bytes,
                                });
                                converted.artifacts.push(artifact("chart", &path));
                                chart_parts.insert(chart_part.clone(), path.clone());
                                path
                            };
                            let entry = json!({
                                "path": output,
                                "sheet": sheet.name,
                                "anchor": anchor_label(from, to),
                                "type": "chart",
                            });
                            sheet_charts.push(entry.clone());
                            chart_entries.push(entry);
                        }
                    }
                }
            }
        }

        sheet_meta.push(json!({
            "name": sheet.name,
            "index": index,
            "state": sheet.state,
            "table": table_path,
            "rows": rows,
            "columns": columns,
            "merged": parsed.merges,
            "hidden_rows": parsed.hidden_rows,
            "hidden_columns": parsed.hidden_columns,
            "hyperlinks": sheet_hyperlinks,
            "auto_filter": parsed.auto_filter,
            "images": sheet_images,
            "charts": sheet_charts,
            "comments": sheet_comments,
            "conditional_formatting": sheet_conditional,
            "data_validations": sheet_validations,
            "pivot_tables": sheet_pivots,
        }));
    }

    // Comment parts that no worksheet points to cannot be extracted.
    let orphan_comment_parts = names
        .iter()
        .filter(|name| {
            name.starts_with("xl/comments")
                && name.ends_with(".xml")
                && !extracted_comment_parts.contains(*name)
        })
        .count();
    let orphan_threaded_parts = names
        .iter()
        .filter(|name| {
            name.starts_with("xl/threadedComments/")
                && name.ends_with(".xml")
                && !name.contains("/_rels/")
                && !extracted_threaded_parts.contains(*name)
        })
        .count();
    findings.comments = orphan_comment_parts + orphan_threaded_parts + missing_comment_parts;
    let orphan_pivot_parts = names
        .iter()
        .filter(|name| {
            name.starts_with("xl/pivotTables/")
                && name.ends_with(".xml")
                && !name.contains("/_rels/")
                && !extracted_pivot_parts.contains(*name)
        })
        .count();
    findings.pivots = missing_pivot_parts + orphan_pivot_parts;

    let workbook_json = json!({
        "schema_version": 1,
        "source_name": source_stem,
        "date_system": if workbook.date1904 { "1904" } else { "1900" },
        "sheet_count": workbook.sheets.len(),
        "sheets": sheet_meta,
        "images": image_entries,
        "charts": chart_entries,
        "formula_count": formulas_json.len(),
        "comment_count": comments_json.len(),
        "hyperlink_count": hyperlink_rows.len(),
        "conditional_formatting_count": conditional_json.len(),
        "data_validation_count": validation_json.len(),
        "pivot_table_count": pivot_json.len(),
    });
    let mut workbook_bytes = serde_json::to_vec_pretty(&workbook_json)
        .map_err(|error| invalid_xlsx(&format!("could not build workbook JSON: {error}")))?;
    workbook_bytes.push(b'\n');
    converted.files.push(OutputFile {
        path: "metadata/workbook.json".to_string(),
        bytes: workbook_bytes,
    });
    converted
        .artifacts
        .push(artifact("workbook", "metadata/workbook.json"));

    if !formulas_json.is_empty() {
        let body = json!({
            "schema_version": 1,
            "formulas": formulas_json,
        });
        let mut bytes = serde_json::to_vec_pretty(&body)
            .map_err(|error| invalid_xlsx(&format!("could not build formula JSON: {error}")))?;
        bytes.push(b'\n');
        converted.files.push(OutputFile {
            path: "metadata/formulas.json".to_string(),
            bytes,
        });
        converted
            .artifacts
            .push(artifact("formulas", "metadata/formulas.json"));
        summary.push(format!("Formulas: {}.", formulas_json.len()));
    }

    if !comments_json.is_empty() {
        let comment_count = comments_json.len();
        let body = json!({
            "schema_version": 1,
            "comments": comments_json,
        });
        let mut bytes = serde_json::to_vec_pretty(&body)
            .map_err(|error| invalid_xlsx(&format!("could not build comment JSON: {error}")))?;
        bytes.push(b'\n');
        converted.files.push(OutputFile {
            path: "metadata/comments.json".to_string(),
            bytes,
        });
        converted
            .artifacts
            .push(artifact("comments", "metadata/comments.json"));
        summary.push(format!("Comments: {comment_count}."));
    }

    if !conditional_json.is_empty() {
        let count = conditional_json.len();
        let body = json!({
            "schema_version": 1,
            "rules": conditional_json,
        });
        let mut bytes = serde_json::to_vec_pretty(&body).map_err(|error| {
            invalid_xlsx(&format!("could not build conditional formatting JSON: {error}"))
        })?;
        bytes.push(b'\n');
        converted.files.push(OutputFile {
            path: "metadata/conditional_formatting.json".to_string(),
            bytes,
        });
        converted.artifacts.push(artifact(
            "conditional_formatting",
            "metadata/conditional_formatting.json",
        ));
        summary.push(format!("Conditional formatting rules: {count}."));
    }

    if !validation_json.is_empty() {
        let count = validation_json.len();
        let body = json!({
            "schema_version": 1,
            "validations": validation_json,
        });
        let mut bytes = serde_json::to_vec_pretty(&body).map_err(|error| {
            invalid_xlsx(&format!("could not build data validation JSON: {error}"))
        })?;
        bytes.push(b'\n');
        converted.files.push(OutputFile {
            path: "metadata/data_validations.json".to_string(),
            bytes,
        });
        converted
            .artifacts
            .push(artifact("data_validations", "metadata/data_validations.json"));
        summary.push(format!("Data validations: {count}."));
    }

    if !pivot_json.is_empty() {
        let count = pivot_json.len();
        let body = json!({
            "schema_version": 1,
            "pivot_tables": pivot_json,
        });
        let mut bytes = serde_json::to_vec_pretty(&body)
            .map_err(|error| invalid_xlsx(&format!("could not build pivot table JSON: {error}")))?;
        bytes.push(b'\n');
        converted.files.push(OutputFile {
            path: "metadata/pivot_tables.json".to_string(),
            bytes,
        });
        converted
            .artifacts
            .push(artifact("pivot_tables", "metadata/pivot_tables.json"));
        summary.push(format!("Pivot tables: {count}."));
    }

    if !hyperlink_rows.is_empty() {
        let mut content = String::from("## Hyperlinks\n\n");
        for link in &hyperlink_rows {
            let position = format!("{}!{}", link.sheet, link.cell);
            let label = link.label.trim();
            if link.internal {
                let shown = if label.is_empty() {
                    link.target.as_str()
                } else {
                    label
                };
                content.push_str(&format!(
                    "- {position}: [{}](#{})\n",
                    markdown_link_label(shown),
                    escape_link_target(&link.target)
                ));
            } else if label.is_empty() || label == link.target {
                content.push_str(&format!(
                    "- {position}: <{}>\n",
                    escape_link_target(&link.target)
                ));
            } else {
                content.push_str(&format!(
                    "- {position}: [{}]({})\n",
                    markdown_link_label(label),
                    escape_link_target(&link.target)
                ));
            }
        }
        converted.files.push(OutputFile {
            path: "content.md".to_string(),
            bytes: content.into_bytes(),
        });
        converted.artifacts.push(artifact("content", "content.md"));
        let entries: Vec<Value> = hyperlink_rows
            .iter()
            .map(|link| {
                json!({
                    "sheet": link.sheet,
                    "cell": link.cell,
                    "target": link.target,
                })
            })
            .collect();
        let body = json!({
            "schema_version": 1,
            "hyperlinks": entries,
        });
        let mut bytes = serde_json::to_vec_pretty(&body)
            .map_err(|error| invalid_xlsx(&format!("could not build hyperlink JSON: {error}")))?;
        bytes.push(b'\n');
        converted.files.push(OutputFile {
            path: "metadata/hyperlinks.json".to_string(),
            bytes,
        });
        converted
            .artifacts
            .push(artifact("hyperlinks", "metadata/hyperlinks.json"));
        summary.push(format!("Hyperlinks: {}.", hyperlink_rows.len()));
    }
    if image_count > 0 {
        summary.push(format!("Images: {image_count}."));
    }
    if chart_count > 0 {
        summary.push(format!("Charts: {chart_count}."));
    }

    findings.hyperlinks = hyperlink_failures;
    findings.chart_cache_truncated = chart_cache_truncated;
    converted.warnings = findings.to_warnings(chart_count);
    converted.summary = summary;
    Ok(converted)
}

#[derive(Default)]
struct Findings {
    pivots: usize,
    shared_formula: bool,
    comments: usize,
    hyperlinks: usize,
    external_links: usize,
    macros: bool,
    limit: bool,
    unapplied_formats: usize,
    empty_sheets: Vec<String>,
    missing_images: usize,
    large_images: usize,
    missing_charts: usize,
    chart_cache_truncated: bool,
    pivot_cache_truncated: bool,
}

impl Findings {
    fn to_warnings(&self, charts: u32) -> Vec<crate::manifest::Warning> {
        let mut warnings = Vec::new();
        if charts > 0 {
            warnings.push(warning(
                "CHART_RENDER_UNAVAILABLE",
                "Chart data was extracted, but the original chart image cannot be rendered.",
            ));
        }
        if self.chart_cache_truncated {
            warnings.push(warning(
                "CHART_CACHE_TRUNCATED",
                "A chart had more cached points than the limit; later points were left out.",
            ));
        }
        if self.pivots > 0 {
            warnings.push(warning(
                "PIVOT_NOT_EXTRACTED",
                &format!(
                    "{} pivot table definition(s) could not be extracted.",
                    self.pivots
                ),
            ));
        }
        if self.pivot_cache_truncated {
            warnings.push(warning(
                "PIVOT_CACHE_TRUNCATED",
                "A pivot cache had more shared items than the limit; later items were left out.",
            ));
        }
        if self.shared_formula {
            warnings.push(warning(
                "SHARED_FORMULA_NOT_EXPANDED",
                "Shared formula cells were recorded as shared; their formula text was not expanded.",
            ));
        }
        if self.unapplied_formats > 0 {
            warnings.push(warning(
                "NUMBER_FORMAT_NOT_APPLIED",
                &format!(
                    "{} cells use a number format this stage does not apply; their raw values were kept.",
                    self.unapplied_formats
                ),
            ));
        }
        if !self.empty_sheets.is_empty() {
            warnings.push(warning(
                "EMPTY_SHEET",
                &format!(
                    "Sheets without cells were left out: {}.",
                    self.empty_sheets.join(", ")
                ),
            ));
        }
        if self.limit {
            warnings.push(warning(
                "SHEET_LIMIT_REACHED",
                &format!(
                    "Cells beyond {MAX_SHEET_ROWS} rows or {MAX_SHEET_COLUMNS} columns were left out."
                ),
            ));
        }
        if self.missing_images > 0 {
            warnings.push(warning(
                "IMAGE_NOT_FOUND",
                &format!(
                    "{} image references point to a part that is missing.",
                    self.missing_images
                ),
            ));
        }
        if self.large_images > 0 {
            warnings.push(warning(
                "IMAGE_TOO_LARGE",
                &format!(
                    "{} image(s) are larger than the {MAX_IMAGE_PART} byte limit; they were not copied.",
                    self.large_images
                ),
            ));
        }
        if self.missing_charts > 0 {
            warnings.push(warning(
                "CHART_NOT_FOUND",
                &format!(
                    "{} chart references point to a part that is missing.",
                    self.missing_charts
                ),
            ));
        }
        if self.comments > 0 {
            warnings.push(warning(
                "COMMENTS_NOT_EXTRACTED",
                &format!(
                    "{} comment part(s) could not be extracted or use a format this stage does not support.",
                    self.comments
                ),
            ));
        }
        if self.hyperlinks > 0 {
            warnings.push(warning(
                "HYPERLINKS_NOT_EXTRACTED",
                &format!(
                    "{} hyperlink record(s) could not be read, use an unsupported link type, point to a missing relationship, or exceed the {MAX_XLSX_HYPERLINKS}-entry limit.",
                    self.hyperlinks
                ),
            ));
        }
        if self.external_links > 0 {
            warnings.push(warning(
                "EXTERNAL_LINKS_IGNORED",
                "External workbook links were not opened or followed.",
            ));
        }
        if self.macros {
            warnings.push(warning(
                "MACROS_IGNORED",
                "The workbook contains VBA macros; they were not opened or run.",
            ));
        }
        warnings
    }
}

#[derive(Debug, Default)]
struct WorkbookMeta {
    sheets: Vec<SheetRef>,
    date1904: bool,
    pivot_caches: Vec<PivotCacheRef>,
}

#[derive(Debug)]
struct SheetRef {
    name: String,
    state: String,
    rel_id: String,
}

#[derive(Debug)]
struct PivotCacheRef {
    cache_id: u32,
    rel_id: String,
}

struct SheetCell {
    row: u32,
    col: u32,
    display: String,
}

struct FormulaRecord {
    cell: String,
    formula: Option<String>,
    cached: Option<String>,
    cached_type: &'static str,
    status: &'static str,
    shared_si: Option<u32>,
}

struct SheetHyperlink {
    reference: String,
    rel_id: Option<String>,
    location: Option<String>,
    display: Option<String>,
}

struct HyperlinkRow {
    sheet: String,
    cell: String,
    target: String,
    internal: bool,
    label: String,
}

struct ParsedSheet {
    cells: Vec<SheetCell>,
    formulas: Vec<FormulaRecord>,
    merges: Vec<String>,
    hidden_rows: Vec<u32>,
    hidden_columns: Vec<String>,
    hyperlinks: Vec<SheetHyperlink>,
    drawing_rel: Option<String>,
    auto_filter: Option<String>,
    conditional_rules: Vec<ConditionalRule>,
    data_validations: Vec<DataValidation>,
    pivot_parts: Vec<String>,
    shared_formula: bool,
    limit_reached: bool,
    unapplied_formats: usize,
}

struct CellBuilder {
    row: u32,
    col: u32,
    kind: String,
    style: usize,
    value: String,
    inline: String,
    formula: String,
    formula_type: Option<String>,
    shared_si: Option<u32>,
}

impl CellBuilder {
    fn new(reference: &str, kind: String, style: usize) -> Option<Self> {
        let (row, col) = parse_ref(reference)?;
        Some(Self {
            row,
            col,
            kind,
            style,
            value: String::new(),
            inline: String::new(),
            formula: String::new(),
            formula_type: None,
            shared_si: None,
        })
    }
}

fn read_formula_attrs(event: &BytesStart<'_>, builder: &mut CellBuilder) {
    builder.formula_type = attr(event, "t");
    builder.shared_si = if builder.formula_type.as_deref() == Some("shared") {
        attr(event, "si").and_then(|value| value.parse::<u32>().ok())
    } else {
        None
    };
}

#[derive(Clone)]
struct CfValue {
    kind: String,
    value: Option<String>,
}

struct ConditionalRule {
    sqref: String,
    rule_type: String,
    priority: Option<u32>,
    operator: Option<String>,
    text: Option<String>,
    dxf_id: Option<u32>,
    stop_if_true: bool,
    formulas: Vec<String>,
    cf_values: Vec<CfValue>,
    colors: Vec<String>,
    above_average: Option<bool>,
    bottom: bool,
    equal_average: Option<bool>,
    percent: bool,
    rank: Option<u32>,
    std_dev: Option<u32>,
    time_period: Option<String>,
    icon_set: Option<String>,
    show_value: Option<bool>,
    reverse: Option<bool>,
    show_icon_only: Option<bool>,
    min_length: Option<u32>,
    max_length: Option<u32>,
}

impl ConditionalRule {
    fn from_event(event: &BytesStart<'_>, sqref: &str) -> Self {
        let mut formulas = Vec::new();
        if let Some(formula) = attr(event, "formula") {
            formulas.push(formula);
        }
        Self {
            sqref: sqref.to_string(),
            rule_type: attr(event, "type").unwrap_or_default(),
            priority: attr(event, "priority").and_then(|value| value.parse().ok()),
            operator: attr(event, "operator"),
            text: attr(event, "text"),
            dxf_id: attr(event, "dxfId").and_then(|value| value.parse().ok()),
            stop_if_true: attr_bool(event, "stopIfTrue").unwrap_or(false),
            formulas,
            cf_values: Vec::new(),
            colors: Vec::new(),
            above_average: attr_bool(event, "aboveAverage"),
            bottom: attr_bool(event, "bottom").unwrap_or(false),
            equal_average: attr_bool(event, "equalAverage"),
            percent: attr_bool(event, "percent").unwrap_or(false),
            rank: attr(event, "rank").and_then(|value| value.parse().ok()),
            std_dev: attr(event, "stdDev").and_then(|value| value.parse().ok()),
            time_period: attr(event, "timePeriod"),
            icon_set: attr(event, "iconSet"),
            show_value: attr_bool(event, "showValue"),
            reverse: attr_bool(event, "reverse"),
            show_icon_only: attr_bool(event, "showIconOnly"),
            min_length: attr(event, "minLength").and_then(|value| value.parse().ok()),
            max_length: attr(event, "maxLength").and_then(|value| value.parse().ok()),
        }
    }

    fn to_json(&self, sheet: &str, dxfs: &[DxfStyle]) -> Value {
        let style = self
            .dxf_id
            .and_then(|id| dxfs.get(id as usize))
            .map(DxfStyle::to_json)
            .unwrap_or(Value::Null);
        let cf_values: Vec<Value> = self
            .cf_values
            .iter()
            .map(|item| json!({"type": item.kind, "value": item.value}))
            .collect();
        json!({
            "sheet": sheet,
            "sqref": self.sqref.as_str(),
            "type": self.rule_type.as_str(),
            "priority": self.priority,
            "operator": self.operator.as_deref(),
            "text": self.text.as_deref(),
            "dxf_id": self.dxf_id,
            "style": style,
            "stop_if_true": self.stop_if_true,
            "above_average": self.above_average,
            "bottom": self.bottom,
            "equal_average": self.equal_average,
            "percent": self.percent,
            "rank": self.rank,
            "std_dev": self.std_dev,
            "time_period": self.time_period.as_deref(),
            "icon_set": self.icon_set.as_deref(),
            "show_value": self.show_value,
            "reverse": self.reverse,
            "show_icon_only": self.show_icon_only,
            "min_length": self.min_length,
            "max_length": self.max_length,
            "formulas": self.formulas.as_slice(),
            "cfvo": cf_values,
            "colors": self.colors.as_slice(),
        })
    }
}

struct DataValidation {
    sqref: String,
    rule_type: String,
    operator: Option<String>,
    formula1: Option<String>,
    formula2: Option<String>,
    allow_blank: bool,
    hide_drop_down: bool,
    show_error_message: bool,
    show_input_message: bool,
    error_style: String,
    error_title: Option<String>,
    error: Option<String>,
    prompt_title: Option<String>,
    prompt: Option<String>,
}

impl DataValidation {
    fn from_event(event: &BytesStart<'_>) -> Self {
        Self {
            sqref: attr(event, "sqref").unwrap_or_default(),
            rule_type: attr(event, "type").unwrap_or_else(|| "none".to_string()),
            operator: attr(event, "operator"),
            formula1: None,
            formula2: None,
            allow_blank: attr_bool(event, "allowBlank").unwrap_or(false),
            hide_drop_down: attr_bool(event, "showDropDown").unwrap_or(false),
            show_error_message: attr_bool(event, "showErrorMessage").unwrap_or(false),
            show_input_message: attr_bool(event, "showInputMessage").unwrap_or(false),
            error_style: attr(event, "errorStyle").unwrap_or_else(|| "stop".to_string()),
            error_title: attr(event, "errorTitle"),
            error: attr(event, "error"),
            prompt_title: attr(event, "promptTitle"),
            prompt: attr(event, "prompt"),
        }
    }

    fn to_json(&self, sheet: &str) -> Value {
        json!({
            "sheet": sheet,
            "sqref": self.sqref.as_str(),
            "type": self.rule_type.as_str(),
            "operator": self.operator.as_deref(),
            "formula1": self.formula1.as_deref(),
            "formula2": self.formula2.as_deref(),
            "allow_blank": self.allow_blank,
            "hide_drop_down": self.hide_drop_down,
            "show_error_message": self.show_error_message,
            "show_input_message": self.show_input_message,
            "error_style": self.error_style.as_str(),
            "error_title": self.error_title.as_deref(),
            "error": self.error.as_deref(),
            "prompt_title": self.prompt_title.as_deref(),
            "prompt": self.prompt.as_deref(),
        })
    }
}

fn parse_sheet(
    xml: &str,
    shared: &[String],
    formats: &[String],
    date1904: bool,
) -> Result<ParsedSheet, ConvertError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);

    let mut parsed = ParsedSheet {
        cells: Vec::new(),
        formulas: Vec::new(),
        merges: Vec::new(),
        hidden_rows: Vec::new(),
        hidden_columns: Vec::new(),
        hyperlinks: Vec::new(),
        drawing_rel: None,
        auto_filter: None,
        conditional_rules: Vec::new(),
        data_validations: Vec::new(),
        pivot_parts: Vec::new(),
        shared_formula: false,
        limit_reached: false,
        unapplied_formats: 0,
    };

    let mut cell: Option<CellBuilder> = None;
    let mut in_value = false;
    let mut in_formula = false;
    let mut in_inline = false;
    let mut cf_sqref: Option<String> = None;
    let mut cf_rule: Option<ConditionalRule> = None;
    let mut cf_formula: Option<String> = None;
    let mut validation: Option<DataValidation> = None;
    let mut validation_field: Option<&'static str> = None;
    let mut ext_depth = 0u32;
    let mut ext_cf_start: Option<usize> = None;
    let mut ext_cf_sqref: Option<String> = None;
    let mut ext_sqref_buffer: Option<String> = None;

    loop {
        match reader.read_event() {
            Ok(Event::Start(event)) => {
                let name = local_name(&event);
                if name == "extLst" {
                    ext_depth += 1;
                } else if ext_depth > 0 {
                    match name.as_str() {
                        "conditionalFormatting" => {
                            ext_cf_start = Some(parsed.conditional_rules.len());
                            ext_cf_sqref = attr(&event, "sqref");
                            ext_sqref_buffer = None;
                        }
                        "cfRule" => {
                            cf_formula = None;
                            cf_rule = Some(ConditionalRule::from_event(
                                &event,
                                ext_cf_sqref.as_deref().unwrap_or(""),
                            ));
                        }
                        "f" => {
                            if cf_rule.is_some() {
                                cf_formula = Some(String::new());
                            }
                        }
                        "cfvo" => {
                            if let Some(rule) = cf_rule.as_mut() {
                                rule.cf_values.push(CfValue {
                                    kind: attr(&event, "type").unwrap_or_default(),
                                    value: attr(&event, "val"),
                                });
                            }
                        }
                        "color" | "fillColor" | "negativeFillColor" | "borderColor" => {
                            if let Some(rule) = cf_rule.as_mut()
                                && let Some(color) = event_color(&event)
                            {
                                rule.colors.push(color);
                            }
                        }
                        "iconSet" | "dataBar" => {
                            if let Some(rule) = cf_rule.as_mut() {
                                update_cf_container(rule, &event, &name);
                            }
                        }
                        "sqref" => ext_sqref_buffer = Some(String::new()),
                        "dataValidation" => {
                            validation = Some(DataValidation::from_event(&event));
                            validation_field = None;
                        }
                        "formula1" if validation.is_some() => {
                            validation_field = Some("formula1");
                        }
                        "formula2" if validation.is_some() => {
                            validation_field = Some("formula2");
                        }
                        _ => {}
                    }
                } else {
                    match name.as_str() {
                        "c" => {
                            cell = CellBuilder::new(
                                &attr(&event, "r").unwrap_or_default(),
                                attr(&event, "t").unwrap_or_else(|| "n".to_string()),
                                attr(&event, "s")
                                    .and_then(|value| value.parse().ok())
                                    .unwrap_or(0),
                            );
                            in_value = false;
                            in_formula = false;
                            in_inline = false;
                        }
                        "v" => in_value = true,
                        "f" => {
                            in_formula = true;
                            if let Some(builder) = cell.as_mut() {
                                read_formula_attrs(&event, builder);
                            }
                        }
                        "is" => in_inline = true,
                        "row" => {
                            if attr(&event, "hidden").as_deref() == Some("1")
                                && let Some(row) = attr(&event, "r")
                                    .and_then(|value| value.parse::<u32>().ok())
                                && row > 0
                            {
                                parsed.hidden_rows.push(row - 1);
                            }
                        }
                        "conditionalFormatting" => {
                            cf_sqref = Some(attr(&event, "sqref").unwrap_or_default());
                        }
                        "cfRule" => {
                            let sqref = cf_sqref.clone().unwrap_or_default();
                            cf_rule = Some(ConditionalRule::from_event(&event, &sqref));
                        }
                        "formula" if cf_rule.is_some() => {
                            cf_formula = Some(String::new());
                        }
                        "cfvo" => {
                            if let Some(rule) = cf_rule.as_mut() {
                                rule.cf_values.push(CfValue {
                                    kind: attr(&event, "type").unwrap_or_default(),
                                    value: attr(&event, "val"),
                                });
                            }
                        }
                        "color" => {
                            if let Some(rule) = cf_rule.as_mut()
                                && let Some(color) = event_color(&event)
                            {
                                rule.colors.push(color);
                            }
                        }
                        "iconSet" | "dataBar" => {
                            if let Some(rule) = cf_rule.as_mut() {
                                update_cf_container(rule, &event, &name);
                            }
                        }
                        "dataValidation" => {
                            validation = Some(DataValidation::from_event(&event));
                            validation_field = None;
                        }
                        "formula1" if validation.is_some() => {
                            validation_field = Some("formula1");
                        }
                        "formula2" if validation.is_some() => {
                            validation_field = Some("formula2");
                        }
                        "pivotTablePart" => {
                            if let Some(rel_id) = attr(&event, "id") {
                                parsed.pivot_parts.push(rel_id);
                            }
                        }
                        "hyperlink" => {
                            if let Some(link) = parse_hyperlink_attrs(&event) {
                                parsed.hyperlinks.push(link);
                            }
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::Empty(event)) => {
                let name = local_name(&event);
                if name == "extLst" {
                    // An empty extLst has no extension rules.
                } else if ext_depth > 0 {
                    match name.as_str() {
                        "cfRule" => {
                            parsed.conditional_rules.push(ConditionalRule::from_event(
                                &event,
                                ext_cf_sqref.as_deref().unwrap_or(""),
                            ));
                        }
                        "cfvo" => {
                            if let Some(rule) = cf_rule.as_mut() {
                                rule.cf_values.push(CfValue {
                                    kind: attr(&event, "type").unwrap_or_default(),
                                    value: attr(&event, "val"),
                                });
                            }
                        }
                        "color" | "fillColor" | "negativeFillColor" | "borderColor" => {
                            if let Some(rule) = cf_rule.as_mut()
                                && let Some(color) = event_color(&event)
                            {
                                rule.colors.push(color);
                            }
                        }
                        "iconSet" | "dataBar" => {
                            if let Some(rule) = cf_rule.as_mut() {
                                update_cf_container(rule, &event, &name);
                            }
                        }
                        "dataValidation" => {
                            parsed
                                .data_validations
                                .push(DataValidation::from_event(&event));
                        }
                        _ => {}
                    }
                } else {
                    match name.as_str() {
                        "f" => {
                            if let Some(builder) = cell.as_mut() {
                                read_formula_attrs(&event, builder);
                            }
                        }
                        "mergeCell" => {
                            if let Some(reference) = attr(&event, "ref") {
                                parsed.merges.push(reference);
                            }
                        }
                        "col" => {
                            if attr(&event, "hidden").as_deref() == Some("1") {
                                let min = attr(&event, "min")
                                    .and_then(|value| value.parse::<u32>().ok())
                                    .unwrap_or(1);
                                let max = attr(&event, "max")
                                    .and_then(|value| value.parse::<u32>().ok())
                                    .unwrap_or(min);
                                if min > 0 && max >= min {
                                    parsed.hidden_columns.push(column_range(min - 1, max - 1));
                                }
                            }
                        }
                        "hyperlink" => {
                            if let Some(link) = parse_hyperlink_attrs(&event) {
                                parsed.hyperlinks.push(link);
                            }
                        }
                        "drawing" => parsed.drawing_rel = attr(&event, "id"),
                        "autoFilter" => parsed.auto_filter = attr(&event, "ref"),
                        "cfRule" => {
                            let sqref = cf_sqref.clone().unwrap_or_default();
                            parsed
                                .conditional_rules
                                .push(ConditionalRule::from_event(&event, &sqref));
                        }
                        "cfvo" => {
                            if let Some(rule) = cf_rule.as_mut() {
                                rule.cf_values.push(CfValue {
                                    kind: attr(&event, "type").unwrap_or_default(),
                                    value: attr(&event, "val"),
                                });
                            }
                        }
                        "color" => {
                            if let Some(rule) = cf_rule.as_mut()
                                && let Some(color) = event_color(&event)
                            {
                                rule.colors.push(color);
                            }
                        }
                        "formula" if cf_rule.is_some() => {
                            if let Some(rule) = cf_rule.as_mut() {
                                rule.formulas.push(String::new());
                            }
                        }
                        "iconSet" | "dataBar" => {
                            if let Some(rule) = cf_rule.as_mut() {
                                update_cf_container(rule, &event, &name);
                            }
                        }
                        "dataValidation" => {
                            parsed
                                .data_validations
                                .push(DataValidation::from_event(&event));
                        }
                        "pivotTablePart" => {
                            if let Some(rel_id) = attr(&event, "id") {
                                parsed.pivot_parts.push(rel_id);
                            }
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::Text(event)) => {
                let text = event
                    .unescape()
                    .map_err(|error| invalid_xlsx(&error.to_string()))?;
                if let Some(buffer) = ext_sqref_buffer.as_mut() {
                    buffer.push_str(&text);
                }
                if let Some(buffer) = cf_formula.as_mut() {
                    buffer.push_str(&text);
                }
                if let Some(field) = validation_field
                    && let Some(rule) = validation.as_mut()
                {
                    match field {
                        "formula1" => rule
                            .formula1
                            .get_or_insert_with(String::new)
                            .push_str(&text),
                        "formula2" => rule
                            .formula2
                            .get_or_insert_with(String::new)
                            .push_str(&text),
                        _ => {}
                    }
                }
                if let Some(builder) = cell.as_mut() {
                    if in_value {
                        builder.value.push_str(&text);
                    } else if in_formula {
                        builder.formula.push_str(&text);
                    } else if in_inline {
                        builder.inline.push_str(&text);
                    }
                }
            }
            Ok(Event::CData(event)) => {
                let text = String::from_utf8_lossy(&event);
                if let Some(buffer) = ext_sqref_buffer.as_mut() {
                    buffer.push_str(&text);
                }
                if let Some(buffer) = cf_formula.as_mut() {
                    buffer.push_str(&text);
                }
                if let Some(field) = validation_field
                    && let Some(rule) = validation.as_mut()
                {
                    match field {
                        "formula1" => rule
                            .formula1
                            .get_or_insert_with(String::new)
                            .push_str(&text),
                        "formula2" => rule
                            .formula2
                            .get_or_insert_with(String::new)
                            .push_str(&text),
                        _ => {}
                    }
                }
                if let Some(builder) = cell.as_mut() {
                    if in_value {
                        builder.value.push_str(&text);
                    } else if in_formula {
                        builder.formula.push_str(&text);
                    } else if in_inline {
                        builder.inline.push_str(&text);
                    }
                }
            }
            Ok(Event::End(event)) => {
                let name = end_name(&event);
                if name == "extLst" {
                    ext_depth = ext_depth.saturating_sub(1);
                } else if ext_depth > 0 {
                    match name.as_str() {
                        "sqref" => {
                            if let Some(buffer) = ext_sqref_buffer.take() {
                                let value = buffer.trim().to_string();
                                if !value.is_empty() {
                                    ext_cf_sqref = Some(value);
                                }
                            }
                        }
                        "f" => {
                            if let Some(text) = cf_formula.take()
                                && let Some(rule) = cf_rule.as_mut()
                            {
                                rule.formulas.push(text);
                            }
                        }
                        "cfRule" => {
                            if let Some(rule) = cf_rule.take() {
                                parsed.conditional_rules.push(rule);
                            }
                        }
                        "formula1" | "formula2" if validation.is_some() => {
                            validation_field = None;
                        }
                        "dataValidation" => {
                            if let Some(rule) = validation.take() {
                                parsed.data_validations.push(rule);
                            }
                        }
                        "conditionalFormatting" => {
                            if let Some(sqref) = ext_cf_sqref.take() {
                                if let Some(start) = ext_cf_start.take() {
                                    for rule in &mut parsed.conditional_rules[start..] {
                                        rule.sqref = sqref.clone();
                                    }
                                }
                            } else {
                                ext_cf_start = None;
                            }
                            ext_sqref_buffer = None;
                            if let Some(rule) = cf_rule.take() {
                                parsed.conditional_rules.push(rule);
                            }
                        }
                        _ => {}
                    }
                } else {
                    match name.as_str() {
                        "v" => in_value = false,
                        "f" => in_formula = false,
                        "is" => in_inline = false,
                        "c" => {
                            if let Some(builder) = cell.take() {
                                finish_cell(builder, shared, formats, date1904, &mut parsed);
                            }
                            in_value = false;
                            in_formula = false;
                            in_inline = false;
                        }
                        "formula" if cf_rule.is_some() => {
                            if let Some(text) = cf_formula.take()
                                && let Some(rule) = cf_rule.as_mut()
                            {
                                rule.formulas.push(text);
                            }
                        }
                        "cfRule" => {
                            if let Some(rule) = cf_rule.take() {
                                parsed.conditional_rules.push(rule);
                            }
                        }
                        "conditionalFormatting" => cf_sqref = None,
                        "formula1" | "formula2" if validation.is_some() => {
                            validation_field = None;
                        }
                        "dataValidation" => {
                            if let Some(rule) = validation.take() {
                                parsed.data_validations.push(rule);
                            }
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(error) => return Err(invalid_xlsx(&error.to_string())),
        }
    }

    expand_shared_formulas(&mut parsed);
    Ok(parsed)
}

fn parse_hyperlink_attrs(event: &BytesStart<'_>) -> Option<SheetHyperlink> {
    let reference = attr(event, "ref")?;
    Some(SheetHyperlink {
        reference,
        rel_id: attr(event, "id"),
        location: attr(event, "location"),
        display: attr(event, "display"),
    })
}

fn supported_hyperlink_target(target: &str) -> Option<String> {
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

fn parse_hyperlink_range(reference: &str) -> Option<(u32, u32, u32, u32)> {
    let reference = reference.trim();
    let (start, end) = match reference.split_once(':') {
        Some((start, end)) => (start, end),
        None => (reference, reference),
    };
    let clean = |part: &str| parse_ref(&part.trim().replace('$', ""));
    let (row_first, col_first) = clean(start)?;
    let (row_last, col_last) = clean(end)?;
    if row_last < row_first || col_last < col_first {
        return None;
    }
    Some((row_first, col_first, row_last, col_last))
}

/// Resolve one sheet's hyperlink records into rows for content.md and
/// metadata, and return the per-sheet metadata entries.
fn resolve_sheet_hyperlinks(
    sheet: &str,
    links: &[SheetHyperlink],
    cells: &[SheetCell],
    relations: &HashMap<String, Relationship>,
    rows: &mut Vec<HyperlinkRow>,
    failures: &mut usize,
) -> Vec<Value> {
    let labels: HashMap<(u32, u32), String> = cells
        .iter()
        .map(|cell| ((cell.row, cell.col), cell.display.trim().to_string()))
        .collect();
    let mut sheet_json = Vec::new();
    for link in links {
        let rel_target = link
            .rel_id
            .as_deref()
            .and_then(|id| relations.get(id))
            .and_then(|rel| supported_hyperlink_target(&rel.target));
        let target = match rel_target {
            Some(target) => Some((target, false)),
            None => link
                .location
                .as_deref()
                .map(str::trim)
                .map(|value| value.trim_start_matches('#').trim())
                .filter(|value| !value.is_empty())
                .map(|value| (value.to_string(), true)),
        };
        let Some((target, internal)) = target else {
            *failures += 1;
            continue;
        };
        let Some((row_first, col_first, row_last, col_last)) =
            parse_hyperlink_range(&link.reference)
        else {
            *failures += 1;
            continue;
        };
        let mut overflow = false;
        for row in row_first..=row_last {
            for col in col_first..=col_last {
                if rows.len() >= MAX_XLSX_HYPERLINKS {
                    overflow = true;
                    break;
                }
                let cell = cell_ref(row, col);
                let label = labels
                    .get(&(row, col))
                    .filter(|value| !value.is_empty())
                    .cloned()
                    .or_else(|| {
                        link.display
                            .as_deref()
                            .map(str::trim)
                            .filter(|value| !value.is_empty())
                            .map(str::to_string)
                    })
                    .unwrap_or_default();
                sheet_json.push(json!({"cell": cell, "target": target}));
                rows.push(HyperlinkRow {
                    sheet: sheet.to_string(),
                    cell,
                    target: target.clone(),
                    internal,
                    label,
                });
            }
            if overflow {
                break;
            }
        }
        if overflow {
            *failures += 1;
        }
    }
    sheet_json
}

/// Keep a Markdown link target on one line and stop a stray `)` from ending it.
fn escape_link_target(target: &str) -> String {
    target
        .replace(' ', "%20")
        .replace('(', "%28")
        .replace(')', "%29")
}

fn markdown_link_label(text: &str) -> String {
    text.replace('[', "\\[").replace(']', "\\]")
}

fn update_cf_container(rule: &mut ConditionalRule, event: &BytesStart<'_>, name: &str) {
    match name {
        "iconSet" => {
            if let Some(value) = attr(event, "iconSet") {
                rule.icon_set = Some(value);
            }
            if let Some(value) = attr_bool(event, "showValue") {
                rule.show_value = Some(value);
            }
            if let Some(value) = attr_bool(event, "reverse") {
                rule.reverse = Some(value);
            }
            if let Some(value) = attr_bool(event, "showIconOnly") {
                rule.show_icon_only = Some(value);
            }
        }
        "dataBar" => {
            if let Some(value) = attr_bool(event, "showValue") {
                rule.show_value = Some(value);
            }
            if let Some(value) = attr(event, "minLength").and_then(|value| value.parse().ok()) {
                rule.min_length = Some(value);
            }
            if let Some(value) = attr(event, "maxLength").and_then(|value| value.parse().ok()) {
                rule.max_length = Some(value);
            }
        }
        _ => {}
    }
}

fn attr_bool(event: &BytesStart<'_>, name: &str) -> Option<bool> {
    attr(event, name).map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
}

fn event_color(event: &BytesStart<'_>) -> Option<String> {
    color_string(
        attr(event, "rgb").as_deref(),
        attr(event, "theme").as_deref(),
        attr(event, "tint").as_deref(),
        attr(event, "indexed").as_deref(),
        attr(event, "auto").as_deref(),
    )
}

fn color_string(
    rgb: Option<&str>,
    theme: Option<&str>,
    tint: Option<&str>,
    indexed: Option<&str>,
    auto: Option<&str>,
) -> Option<String> {
    if let Some(rgb) = rgb
        && !rgb.is_empty()
    {
        return Some(rgb.to_string());
    }
    if let Some(theme) = theme {
        return Some(match tint {
            Some(tint) => format!("theme:{theme}:{tint}"),
            None => format!("theme:{theme}"),
        });
    }
    if let Some(indexed) = indexed {
        return Some(format!("indexed:{indexed}"));
    }
    if auto.is_some() {
        return Some("auto".to_string());
    }
    None
}

fn finish_cell(
    builder: CellBuilder,
    shared: &[String],
    formats: &[String],
    date1904: bool,
    parsed: &mut ParsedSheet,
) {
    if builder.row >= MAX_SHEET_ROWS || builder.col >= MAX_SHEET_COLUMNS {
        parsed.limit_reached = true;
        return;
    }

    let raw = match builder.kind.as_str() {
        "s" => builder
            .value
            .trim()
            .parse::<usize>()
            .ok()
            .and_then(|index| shared.get(index))
            .cloned()
            .unwrap_or_default(),
        "inlineStr" => builder.inline.clone(),
        "str" | "e" | "d" => builder.value.clone(),
        "b" => match builder.value.trim() {
            "1" => "TRUE".to_string(),
            "0" => "FALSE".to_string(),
            other => other.to_string(),
        },
        _ => builder.value.clone(),
    };

    let format_code = formats
        .get(builder.style)
        .map(String::as_str)
        .unwrap_or("General");
    let (display, applied) = if builder.kind == "n" && !raw.trim().is_empty() {
        display_number(&raw, format_code, date1904)
    } else {
        (raw.clone(), true)
    };
    if !applied {
        parsed.unapplied_formats += 1;
    }

    let shared = builder.formula_type.as_deref() == Some("shared");
    let has_formula = !builder.formula.is_empty() || shared;
    if has_formula {
        let (status, formula) = if shared && builder.formula.is_empty() {
            ("shared", None)
        } else if raw.trim().is_empty() {
            ("missing", Some(builder.formula.clone()))
        } else {
            ("cached", Some(builder.formula.clone()))
        };
        parsed.formulas.push(FormulaRecord {
            cell: cell_ref(builder.row, builder.col),
            formula,
            cached: if raw.is_empty() {
                None
            } else {
                Some(raw.clone())
            },
            cached_type: match builder.kind.as_str() {
                "s" | "inlineStr" | "str" => "text",
                "b" => "boolean",
                "e" => "error",
                "d" => "date",
                _ => "number",
            },
            status,
            shared_si: if shared { builder.shared_si } else { None },
        });

        if !raw.is_empty() {
            parsed.cells.push(SheetCell {
                row: builder.row,
                col: builder.col,
                display,
            });
        }
    } else if !display.is_empty() {
        parsed.cells.push(SheetCell {
            row: builder.row,
            col: builder.col,
            display,
        });
    }
}

struct SheetComment {
    cell: String,
    author: String,
    text: String,
}

/// Read legacy cell comments from a `xl/comments*.xml` part.
fn parse_comments(xml: &str) -> Result<Vec<SheetComment>, ConvertError> {
    let root = xmltree::parse(xml)
        .map_err(|error| invalid_xlsx(&format!("comment XML is not valid: {error}")))?;
    let Some(comments) = root.child("comments") else {
        return Ok(Vec::new());
    };
    let authors: Vec<String> = comments
        .child("authors")
        .map(|authors| {
            authors
                .children_named("author")
                .map(|author| collapse_whitespace(&author.text()))
                .collect()
        })
        .unwrap_or_default();
    let mut result = Vec::new();
    let Some(list) = comments.child("commentList") else {
        return Ok(result);
    };
    for comment in list.children_named("comment") {
        let Some(cell) = comment.attr("ref") else {
            continue;
        };
        let author = comment
            .attr("authorId")
            .and_then(|value| value.parse::<usize>().ok())
            .and_then(|index| authors.get(index))
            .cloned()
            .unwrap_or_default();
        let text = comment
            .child("text")
            .map(|text| collapse_whitespace(&text.text()))
            .unwrap_or_default();
        if text.is_empty() {
            continue;
        }
        result.push(SheetComment {
            cell: cell.to_string(),
            author,
            text,
        });
    }
    Ok(result)
}

fn is_threaded_fallback(comment: &SheetComment, threaded_cells: &BTreeSet<String>) -> bool {
    if !threaded_cells.contains(&comment.cell.to_ascii_uppercase()) {
        return false;
    }
    comment.author.trim().starts_with("tc={")
        || comment.text.starts_with("[Threaded comment]")
}

#[derive(Clone)]
struct ThreadedMention {
    person_id: String,
    person: String,
    start_index: u32,
    length: u32,
}

struct ThreadedComment {
    id: String,
    thread_id: String,
    parent_id: Option<String>,
    cell: String,
    author: String,
    created_at: Option<String>,
    resolved: bool,
    text: String,
    mentions: Vec<ThreadedMention>,
}

impl ThreadedComment {
    fn to_json(&self, sheet: &str) -> Value {
        let mentions: Vec<Value> = self
            .mentions
            .iter()
            .map(|mention| {
                json!({
                    "person_id": mention.person_id.as_str(),
                    "person": mention.person.as_str(),
                    "start_index": mention.start_index,
                    "length": mention.length,
                })
            })
            .collect();
        json!({
            "kind": "threaded",
            "sheet": sheet,
            "cell": self.cell.as_str(),
            "author": self.author.as_str(),
            "text": self.text.as_str(),
            "id": self.id.as_str(),
            "thread_id": self.thread_id.as_str(),
            "parent_id": self.parent_id.as_deref(),
            "created_at": self.created_at.as_deref(),
            "resolved": self.resolved,
            "mentions": mentions,
        })
    }
}

struct RawThreadedComment {
    id: String,
    parent_id: Option<String>,
    cell: Option<String>,
    author: String,
    created_at: Option<String>,
    done: bool,
    text: String,
    mentions: Vec<ThreadedMention>,
}

fn parse_persons(xml: &str) -> Result<HashMap<String, String>, ConvertError> {
    let root = xmltree::parse(xml)
        .map_err(|error| invalid_xlsx(&format!("persons XML is not valid: {error}")))?;
    let mut persons = HashMap::new();
    let Some(list) = root.child("personList") else {
        return Ok(persons);
    };
    for person in list.children_named("person") {
        let Some(id) = person.attr("id") else {
            continue;
        };
        let name = person
            .attr("displayName")
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        persons.insert(guid_key(id), name.to_string());
    }
    Ok(persons)
}

fn person_name(persons: &HashMap<String, String>, id: &str) -> String {
    persons.get(&guid_key(id)).cloned().unwrap_or_default()
}

fn guid_key(value: &str) -> String {
    value
        .trim()
        .trim_matches(|character: char| character == '{' || character == '}')
        .to_ascii_lowercase()
}

/// Read modern threaded comments and resolve authors, replies, and mentions.
fn parse_threaded_comments(
    xml: &str,
    persons: &HashMap<String, String>,
) -> Result<Vec<ThreadedComment>, ConvertError> {
    let root = xmltree::parse(xml).map_err(|error| {
        invalid_xlsx(&format!("threaded comment XML is not valid: {error}"))
    })?;
    let Some(container) = root.child("ThreadedComments") else {
        return Ok(Vec::new());
    };
    let mut raw = Vec::new();
    for comment in container.children_named("threadedComment") {
        let id = comment.attr("id").unwrap_or_default().trim().to_string();
        if id.is_empty() {
            continue;
        }
        let parent_id = comment
            .attr("parentId")
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let cell = comment
            .attr("ref")
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let author = person_name(persons, comment.attr("personId").unwrap_or_default());
        let created_at = comment
            .attr("dT")
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let done = comment
            .attr("done")
            .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        let text = comment
            .child("text")
            .map(|text| text.text().trim().to_string())
            .unwrap_or_default();
        let mut mentions = Vec::new();
        if let Some(list) = comment.child("mentions") {
            for mention in list.children_named("mention") {
                let Some(person_id) = mention
                    .attr("mentionpersonId")
                    .filter(|value| !value.is_empty())
                else {
                    continue;
                };
                let Some(start_index) = mention
                    .attr("startIndex")
                    .and_then(|value| value.parse::<u32>().ok())
                else {
                    continue;
                };
                let Some(length) = mention
                    .attr("length")
                    .and_then(|value| value.parse::<u32>().ok())
                else {
                    continue;
                };
                mentions.push(ThreadedMention {
                    person_id: person_id.to_string(),
                    person: person_name(persons, person_id),
                    start_index,
                    length,
                });
            }
        }
        raw.push(RawThreadedComment {
            id,
            parent_id,
            cell,
            author,
            created_at,
            done,
            text,
            mentions,
        });
    }

    let mut by_id: HashMap<String, usize> = HashMap::new();
    for (index, entry) in raw.iter().enumerate() {
        by_id.entry(guid_key(&entry.id)).or_insert(index);
    }
    let mut result = Vec::with_capacity(raw.len());
    for (index, entry) in raw.iter().enumerate() {
        if entry.text.is_empty() {
            continue;
        }
        let mut chain = vec![index];
        let mut seen = HashSet::from([index]);
        let mut current = index;
        while let Some(parent_id) = raw[current].parent_id.as_deref() {
            let Some(&parent_index) = by_id.get(&guid_key(parent_id)) else {
                break;
            };
            if !seen.insert(parent_index) {
                break;
            }
            chain.push(parent_index);
            current = parent_index;
        }
        let root_index = *chain.last().unwrap_or(&index);
        let cell = chain
            .iter()
            .find_map(|&node| raw[node].cell.clone())
            .unwrap_or_default();
        result.push(ThreadedComment {
            id: entry.id.clone(),
            thread_id: raw[root_index].id.clone(),
            parent_id: entry.parent_id.clone(),
            cell,
            author: entry.author.clone(),
            created_at: entry.created_at.clone(),
            resolved: raw[root_index].done,
            text: entry.text.clone(),
            mentions: entry.mentions.clone(),
        });
    }
    Ok(result)
}

struct ParsedPivotTable {
    sheet: String,
    part: String,
    name: Option<String>,
    cache_id: Option<u32>,
    data_caption: Option<String>,
    use_auto_formatting: Option<bool>,
    item_print_titles: Option<bool>,
    outline: Option<bool>,
    outline_data: Option<bool>,
    multiple_field_filters: Option<bool>,
    compact: Option<bool>,
    compact_data: Option<bool>,
    row_grand_totals: Option<bool>,
    col_grand_totals: Option<bool>,
    location: Option<Value>,
    pivot_fields: Vec<Value>,
    row_fields: Vec<u32>,
    col_fields: Vec<u32>,
    page_fields: Vec<Value>,
    data_fields: Vec<Value>,
    style: Option<Value>,
}

impl ParsedPivotTable {
    fn to_json(&self, cache: Option<Value>) -> Value {
        json!({
            "sheet": self.sheet.as_str(),
            "part": self.part.as_str(),
            "name": self.name.as_deref(),
            "cache_id": self.cache_id,
            "location": self.location,
            "data_caption": self.data_caption.as_deref(),
            "use_auto_formatting": self.use_auto_formatting,
            "item_print_titles": self.item_print_titles,
            "outline": self.outline,
            "outline_data": self.outline_data,
            "multiple_field_filters": self.multiple_field_filters,
            "compact": self.compact,
            "compact_data": self.compact_data,
            "row_grand_totals": self.row_grand_totals,
            "col_grand_totals": self.col_grand_totals,
            "pivot_fields": self.pivot_fields.as_slice(),
            "row_fields": self.row_fields.as_slice(),
            "col_fields": self.col_fields.as_slice(),
            "page_fields": self.page_fields.as_slice(),
            "data_fields": self.data_fields.as_slice(),
            "style": self.style,
            "cache": cache,
        })
    }
}

fn parse_pivot_definition(
    xml: &str,
    sheet: &str,
    part: &str,
) -> Result<Option<ParsedPivotTable>, ConvertError> {
    let root = xmltree::parse(xml)
        .map_err(|error| invalid_xlsx(&format!("pivot table XML is not valid: {error}")))?;
    let Some(definition) = root.child("pivotTableDefinition") else {
        return Ok(None);
    };
    let location = definition.child("location").map(|location| {
        json!({
            "ref": location.attr("ref"),
            "first_header_row": element_u32(location, "firstHeaderRow"),
            "first_data_row": element_u32(location, "firstDataRow"),
            "first_data_col": element_u32(location, "firstDataCol"),
            "row_page_count": element_u32(location, "rowPageCount"),
            "col_page_count": element_u32(location, "colPageCount"),
        })
    });
    let mut pivot_fields = Vec::new();
    if let Some(fields) = definition.child("pivotFields") {
        for field in fields.children_named("pivotField") {
            let mut items = Vec::new();
            if let Some(item_list) = field.child("items") {
                for item in item_list.children_named("item") {
                    items.push(json!({
                        "index": element_u32(item, "x"),
                        "type": item.attr("t"),
                        "hidden": element_bool(item, "h"),
                        "calculated": element_bool(item, "c"),
                        "show_detail": element_bool(item, "sd"),
                    }));
                }
            }
            pivot_fields.push(json!({
                "name": field.attr("name"),
                "axis": field.attr("axis"),
                "data_field": element_bool(field, "dataField").unwrap_or(false),
                "show_all": element_bool(field, "showAll"),
                "sort_type": field.attr("sortType"),
                "include_new_items_in_filter": element_bool(field, "includeNewItemsInFilter"),
                "items": items,
            }));
        }
    }
    let row_fields = pivot_field_indexes(definition, "rowFields");
    let col_fields = pivot_field_indexes(definition, "colFields");
    let mut page_fields = Vec::new();
    if let Some(fields) = definition.child("pageFields") {
        for field in fields.children_named("pageField") {
            page_fields.push(json!({
                "field": element_u32(field, "fld"),
                "item": element_u32(field, "item"),
                "hierarchy": element_i32(field, "hier"),
            }));
        }
    }
    let mut data_fields = Vec::new();
    if let Some(fields) = definition.child("dataFields") {
        for field in fields.children_named("dataField") {
            data_fields.push(json!({
                "name": field.attr("name"),
                "field": element_u32(field, "fld"),
                "subtotal": field.attr("subtotal"),
                "show_data_as": field.attr("showDataAs"),
                "base_field": element_u32(field, "baseField"),
                "base_item": element_u32(field, "baseItem"),
                "number_format_id": element_u32(field, "numFmtId"),
            }));
        }
    }
    let style = definition.child("pivotTableStyleInfo").map(|style| {
        json!({
            "name": style.attr("name"),
            "show_row_headers": element_bool(style, "showRowHeaders"),
            "show_col_headers": element_bool(style, "showColHeaders"),
            "show_row_stripes": element_bool(style, "showRowStripes"),
            "show_col_stripes": element_bool(style, "showColStripes"),
            "show_last_column": element_bool(style, "showLastColumn"),
        })
    });
    Ok(Some(ParsedPivotTable {
        sheet: sheet.to_string(),
        part: part.to_string(),
        name: definition.attr("name").map(str::to_string),
        cache_id: element_u32(definition, "cacheId"),
        data_caption: definition.attr("dataCaption").map(str::to_string),
        use_auto_formatting: element_bool(definition, "useAutoFormatting"),
        item_print_titles: element_bool(definition, "itemPrintTitles"),
        outline: element_bool(definition, "outline"),
        outline_data: element_bool(definition, "outlineData"),
        multiple_field_filters: element_bool(definition, "multipleFieldFilters"),
        compact: element_bool(definition, "compact"),
        compact_data: element_bool(definition, "compactData"),
        row_grand_totals: element_bool(definition, "rowGrandTotals"),
        col_grand_totals: element_bool(definition, "colGrandTotals"),
        location,
        pivot_fields,
        row_fields,
        col_fields,
        page_fields,
        data_fields,
        style,
    }))
}

fn pivot_field_indexes(parent: &xmltree::Element, container: &str) -> Vec<u32> {
    parent
        .child(container)
        .map(|fields| {
            fields
                .children_named("field")
                .filter_map(|field| element_u32(field, "x"))
                .collect()
        })
        .unwrap_or_default()
}

fn element_u32(element: &xmltree::Element, name: &str) -> Option<u32> {
    element.attr(name)?.trim().parse().ok()
}

fn element_i32(element: &xmltree::Element, name: &str) -> Option<i32> {
    element.attr(name)?.trim().parse().ok()
}

fn element_bool(element: &xmltree::Element, name: &str) -> Option<bool> {
    let value = element.attr(name)?;
    Some(value == "1" || value.eq_ignore_ascii_case("true"))
}

fn parse_pivot_cache_definition(
    xml: &str,
    part: &str,
) -> Result<Option<(Value, bool)>, ConvertError> {
    let root = xmltree::parse(xml)
        .map_err(|error| invalid_xlsx(&format!("pivot cache XML is not valid: {error}")))?;
    let Some(definition) = root.child("pivotCacheDefinition") else {
        return Ok(None);
    };
    let source = definition.child("cacheSource").map(|source| {
        let worksheet = source.child("worksheetSource");
        json!({
            "type": source.attr("type"),
            "sheet": worksheet.and_then(|worksheet| worksheet.attr("sheet")),
            "ref": worksheet.and_then(|worksheet| worksheet.attr("ref")),
            "name": worksheet.and_then(|worksheet| worksheet.attr("name")),
        })
    });
    let mut fields = Vec::new();
    let mut truncated = false;
    if let Some(cache_fields) = definition.child("cacheFields") {
        for field in cache_fields.children_named("cacheField") {
            let mut shared_items: Vec<Value> = Vec::new();
            let mut observed = 0u32;
            let mut shared_truncated = false;
            let shared = field.child("sharedItems");
            if let Some(shared) = shared {
                for node in &shared.children {
                    let xmltree::Node::Element(item) = node else {
                        continue;
                    };
                    if !matches!(
                        item.name.as_str(),
                        "s" | "n" | "b" | "d" | "e" | "m"
                    ) {
                        continue;
                    }
                    observed = observed.saturating_add(1);
                    if shared_items.len() >= MAX_PIVOT_SHARED_ITEMS {
                        shared_truncated = true;
                        continue;
                    }
                    if item.name == "m" {
                        shared_items.push(Value::Null);
                    } else {
                        shared_items.push(Value::String(
                            item.attr("v").unwrap_or_default().to_string(),
                        ));
                    }
                }
            }
            if shared_truncated {
                truncated = true;
            }
            fields.push(json!({
                "name": field.attr("name"),
                "number_format_id": element_u32(field, "numFmtId"),
                "shared_item_count": shared
                    .and_then(|shared| element_u32(shared, "count"))
                    .unwrap_or(observed),
                "shared_items": shared_items,
                "shared_items_truncated": shared_truncated,
            }));
        }
    }
    let value = json!({
        "part": part,
        "source": source,
        "record_count": element_u32(definition, "recordCount"),
        "refreshed_by": definition.attr("refreshedBy"),
        "refreshed_date": definition
            .attr("refreshedDateIso")
            .or_else(|| definition.attr("refreshedDate")),
        "created_version": definition.attr("createdVersion"),
        "refreshed_version": definition.attr("refreshedVersion"),
        "refresh_on_load": element_bool(definition, "refreshOnLoad"),
        "enable_refresh": element_bool(definition, "enableRefresh"),
        "save_data": element_bool(definition, "saveData"),
        "fields": fields,
    });
    Ok(Some((value, truncated)))
}

fn find_pivot_cache_part(
    zip: &mut ZipArchive<Cursor<&[u8]>>,
    pivot_part: &str,
    cache_id: Option<u32>,
    workbook: &WorkbookMeta,
    workbook_rels: &HashMap<String, Relationship>,
) -> Result<Option<String>, ConvertError> {
    if let Some(rels_xml) = rels_path(pivot_part)
        .map(|path| part_text(zip, &path))
        .transpose()?
        .flatten()
    {
        let rels = parse_relationships(&rels_xml)?;
        let mut targets: Vec<String> = rels
            .values()
            .filter(|rel| rel.kind.ends_with("/pivotCacheDefinition"))
            .map(|rel| resolve_part(parent_dir(pivot_part), &rel.target))
            .collect();
        targets.sort();
        if let Some(target) = targets.into_iter().next() {
            return Ok(Some(target));
        }
    }
    if let Some(cache_id) = cache_id {
        let mut targets: Vec<String> = workbook
            .pivot_caches
            .iter()
            .filter(|cache| cache.cache_id == cache_id)
            .filter_map(|cache| workbook_rels.get(&cache.rel_id))
            .filter(|rel| rel.kind.is_empty() || rel.kind.ends_with("/pivotCacheDefinition"))
            .map(|rel| resolve_part("xl", &rel.target))
            .collect();
        targets.sort();
        if let Some(target) = targets.into_iter().next() {
            return Ok(Some(target));
        }
    }
    Ok(None)
}

struct SharedFormula {
    row: u32,
    col: u32,
    formula: String,
}

/// Fill in shared formula followers from the master cell that carries the
/// formula text, shifting relative references by the cell offset.
fn expand_shared_formulas(parsed: &mut ParsedSheet) {
    let mut masters: HashMap<u32, SharedFormula> = HashMap::new();
    for record in &parsed.formulas {
        if let Some(si) = record.shared_si
            && let Some(formula) = &record.formula
            && let Some((row, col)) = parse_ref(&record.cell)
        {
            masters.entry(si).or_insert_with(|| SharedFormula {
                row,
                col,
                formula: formula.clone(),
            });
        }
    }

    let mut unresolved = false;
    for record in &mut parsed.formulas {
        let Some(si) = record.shared_si else {
            continue;
        };
        if record.formula.is_some() || record.status != "shared" {
            continue;
        }
        let Some(master) = masters.get(&si) else {
            unresolved = true;
            continue;
        };
        let Some((row, col)) = parse_ref(&record.cell) else {
            unresolved = true;
            continue;
        };
        let row_delta = i64::from(row) - i64::from(master.row);
        let col_delta = i64::from(col) - i64::from(master.col);
        record.formula = Some(shift_formula(&master.formula, row_delta, col_delta));
        record.status = if record.cached.is_some() {
            "cached"
        } else {
            "missing"
        };
    }
    parsed.shared_formula = unresolved;
}

/// Shift relative A1 references in a formula by a row and column offset.
/// Absolute markers (`$`) stay fixed. String literals and quoted sheet names
/// are copied unchanged.
fn shift_formula(formula: &str, row_delta: i64, col_delta: i64) -> String {
    if row_delta == 0 && col_delta == 0 {
        return formula.to_string();
    }
    let bytes = formula.as_bytes();
    let mut out = String::with_capacity(formula.len());
    let mut index = 0usize;
    let mut in_string = false;
    let mut in_sheet = false;

    while index < bytes.len() {
        let byte = bytes[index];
        if in_string || in_sheet {
            if byte.is_ascii() {
                out.push(byte as char);
                index += 1;
            } else {
                let character = formula[index..].chars().next().unwrap_or('\u{FFFD}');
                out.push(character);
                index += character.len_utf8();
                continue;
            }
            if in_string && byte == b'"' {
                if index < bytes.len() && bytes[index] == b'"' {
                    out.push('"');
                    index += 1;
                    continue;
                }
                in_string = false;
            } else if in_sheet && byte == b'\'' {
                if index < bytes.len() && bytes[index] == b'\'' {
                    out.push('\'');
                    index += 1;
                    continue;
                }
                in_sheet = false;
            }
            continue;
        }
        if byte == b'"' {
            in_string = true;
            out.push('"');
            index += 1;
            continue;
        }
        if byte == b'\'' {
            in_sheet = true;
            out.push('\'');
            index += 1;
            continue;
        }

        if byte == b'$' || byte.is_ascii_alphabetic() {
            let start = index;
            let col_absolute = byte == b'$';
            let mut cursor = index + if col_absolute { 1 } else { 0 };
            let letter_start = cursor;
            while cursor < bytes.len()
                && bytes[cursor].is_ascii_alphabetic()
                && cursor - letter_start < 3
            {
                cursor += 1;
            }
            let letters = &formula[letter_start..cursor];
            let mut row_absolute = false;
            if cursor < bytes.len() && bytes[cursor] == b'$' {
                row_absolute = true;
                cursor += 1;
            }
            let digit_start = cursor;
            while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
                cursor += 1;
            }
            let digits = &formula[digit_start..cursor];
            let before_ok = start == 0
                || !matches!(bytes[start - 1], b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.');
            let after = bytes.get(cursor).copied();
            let after_ok = !matches!(after, Some(b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'!' | b'('));

            if before_ok
                && after_ok
                && !letters.is_empty()
                && !digits.is_empty()
                && letters.len() <= 3
            {
                let mut column = 0u32;
                for letter in letters.bytes() {
                    column = column * 26 + u32::from(letter.to_ascii_uppercase() - b'A' + 1);
                }
                let row: i64 = digits.parse().unwrap_or(0);
                if (1..=16_384).contains(&column) && (1..=1_048_576).contains(&row) {
                    let new_col = if col_absolute {
                        i64::from(column)
                    } else {
                        i64::from(column) + col_delta
                    };
                    let new_row = if row_absolute {
                        row
                    } else {
                        row + row_delta
                    };
                    if (1..=16_384).contains(&new_col) && (1..=1_048_576).contains(&new_row) {
                        if col_absolute {
                            out.push('$');
                        }
                        out.push_str(&column_letters((new_col - 1) as u32));
                        if row_absolute {
                            out.push('$');
                        }
                        out.push_str(&new_row.to_string());
                        index = cursor;
                        continue;
                    }
                }
            }
        }

        // Copy one full UTF-8 character when the byte is not ASCII.
        if byte.is_ascii() {
            out.push(byte as char);
            index += 1;
        } else {
            let character = formula[index..].chars().next().unwrap_or('\u{FFFD}');
            out.push(character);
            index += character.len_utf8();
        }
    }
    out
}

fn collapse_whitespace(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn parse_workbook(xml: &str) -> Result<WorkbookMeta, ConvertError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut meta = WorkbookMeta::default();
    let mut in_pivot_caches = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(event)) => {
                let name = local_name(&event);
                if name == "pivotCaches" {
                    in_pivot_caches = true;
                } else if name == "pivotCache" && in_pivot_caches {
                    read_pivot_cache_ref(&event, &mut meta);
                } else if name == "sheet" {
                    read_sheet_ref(&event, &mut meta);
                } else if name == "workbookPr" {
                    read_workbook_pr(&event, &mut meta);
                }
            }
            Ok(Event::Empty(event)) => {
                let name = local_name(&event);
                if name == "pivotCache" && in_pivot_caches {
                    read_pivot_cache_ref(&event, &mut meta);
                } else if name == "sheet" {
                    read_sheet_ref(&event, &mut meta);
                } else if name == "workbookPr" {
                    read_workbook_pr(&event, &mut meta);
                }
            }
            Ok(Event::End(event)) => {
                if end_name(&event) == "pivotCaches" {
                    in_pivot_caches = false;
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(error) => return Err(invalid_xlsx(&error.to_string())),
        }
    }

    if meta.sheets.is_empty() {
        return Err(invalid_xlsx("the workbook has no worksheets"));
    }
    Ok(meta)
}

fn read_sheet_ref(event: &BytesStart<'_>, meta: &mut WorkbookMeta) {
    let name = attr(event, "name").unwrap_or_default();
    if !name.is_empty() {
        meta.sheets.push(SheetRef {
            name,
            state: attr(event, "state").unwrap_or_else(|| "visible".to_string()),
            rel_id: attr(event, "id").unwrap_or_default(),
        });
    }
}

fn read_workbook_pr(event: &BytesStart<'_>, meta: &mut WorkbookMeta) {
    meta.date1904 = attr(event, "date1904")
        .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
}

fn read_pivot_cache_ref(event: &BytesStart<'_>, meta: &mut WorkbookMeta) {
    if let (Some(cache_id), Some(rel_id)) = (
        attr(event, "cacheId").and_then(|value| value.parse::<u32>().ok()),
        attr(event, "id"),
    ) {
        meta.pivot_caches.push(PivotCacheRef { cache_id, rel_id });
    }
}

struct Relationship {
    target: String,
    kind: String,
}

fn parse_relationships(xml: &str) -> Result<HashMap<String, Relationship>, ConvertError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut rels = HashMap::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(event)) | Ok(Event::Empty(event)) => {
                if local_name(&event) == "Relationship"
                    && let Some(id) = attr(&event, "Id")
                {
                    rels.insert(
                        id,
                        Relationship {
                            target: attr(&event, "Target").unwrap_or_default(),
                            kind: attr(&event, "Type").unwrap_or_default(),
                        },
                    );
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(error) => return Err(invalid_xlsx(&error.to_string())),
        }
    }

    Ok(rels)
}

fn parse_shared_strings(xml: Option<&str>) -> Result<Vec<String>, ConvertError> {
    let Some(xml) = xml else {
        return Ok(Vec::new());
    };
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut strings = Vec::new();
    let mut current: Option<String> = None;
    let mut skip_depth = 0u32;

    loop {
        match reader.read_event() {
            Ok(Event::Start(event)) => match local_name(&event).as_str() {
                "si" => current = Some(String::new()),
                "rPh" | "phoneticPr" => skip_depth += 1,
                _ => {}
            },
            Ok(Event::Empty(event)) => {
                if local_name(&event) == "si" {
                    strings.push(String::new());
                }
            }
            Ok(Event::End(event)) => match end_name(&event).as_str() {
                "si" => strings.push(current.take().unwrap_or_default()),
                "rPh" | "phoneticPr" => skip_depth = skip_depth.saturating_sub(1),
                _ => {}
            },
            Ok(Event::Text(event)) => {
                if skip_depth == 0
                    && let Some(buffer) = current.as_mut()
                {
                    let text = event
                        .unescape()
                        .map_err(|error| invalid_xlsx(&error.to_string()))?;
                    buffer.push_str(&text);
                }
            }
            Ok(Event::CData(event)) => {
                if skip_depth == 0
                    && let Some(buffer) = current.as_mut()
                {
                    buffer.push_str(&String::from_utf8_lossy(&event));
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(error) => return Err(invalid_xlsx(&error.to_string())),
        }
    }

    Ok(strings)
}

#[derive(Default)]
struct ParsedStyles {
    formats: Vec<String>,
    dxfs: Vec<DxfStyle>,
}

#[derive(Default)]
struct DxfStyle {
    bold: bool,
    italic: bool,
    underline: bool,
    strikethrough: bool,
    font_color: Option<String>,
    fill_color: Option<String>,
    number_format: Option<String>,
}

impl DxfStyle {
    fn to_json(&self) -> Value {
        json!({
            "bold": self.bold,
            "italic": self.italic,
            "underline": self.underline,
            "strikethrough": self.strikethrough,
            "font_color": self.font_color.as_deref(),
            "fill_color": self.fill_color.as_deref(),
            "number_format": self.number_format.as_deref(),
        })
    }
}

fn parse_dxf_styles(xml: Option<&str>) -> Result<Vec<DxfStyle>, ConvertError> {
    let Some(xml) = xml else {
        return Ok(Vec::new());
    };
    let root = xmltree::parse(xml)
        .map_err(|error| invalid_xlsx(&format!("style XML is not valid: {error}")))?;
    let Some(style_sheet) = root.child("styleSheet") else {
        return Ok(Vec::new());
    };
    let Some(dxfs) = style_sheet.child("dxfs") else {
        return Ok(Vec::new());
    };
    let mut styles = Vec::new();
    for dxf in dxfs.children_named("dxf") {
        let mut style = DxfStyle::default();
        if let Some(font) = dxf.child("font") {
            style.bold = flag_child(font, "b");
            style.italic = flag_child(font, "i");
            style.underline = flag_child(font, "u");
            style.strikethrough = flag_child(font, "strike");
            style.font_color = font.child("color").and_then(element_color);
        }
        if let Some(fill) = dxf.child("fill") {
            let pattern = fill.child("patternFill").unwrap_or(fill);
            style.fill_color = pattern
                .child("bgColor")
                .and_then(element_color)
                .or_else(|| pattern.child("fgColor").and_then(element_color));
        }
        if let Some(num_fmt) = dxf.child("numFmt") {
            style.number_format = num_fmt.attr("formatCode").map(str::to_string);
        }
        styles.push(style);
    }
    Ok(styles)
}

fn flag_child(parent: &xmltree::Element, name: &str) -> bool {
    parent
        .child(name)
        .is_some_and(|element| !matches!(element.attr("val"), Some("0" | "false")))
}

fn element_color(element: &xmltree::Element) -> Option<String> {
    color_string(
        element.attr("rgb"),
        element.attr("theme"),
        element.attr("tint"),
        element.attr("indexed"),
        element.attr("auto"),
    )
}

fn parse_styles(xml: Option<&str>) -> Result<ParsedStyles, ConvertError> {
    let Some(xml) = xml else {
        return Ok(ParsedStyles::default());
    };
    let dxfs = parse_dxf_styles(Some(xml))?;
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut custom: HashMap<u32, String> = HashMap::new();
    let mut format_ids: Vec<u32> = Vec::new();
    let mut in_cell_xfs = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(event)) | Ok(Event::Empty(event)) => {
                match local_name(&event).as_str() {
                    "numFmt" => {
                        if let Some(id) = attr(&event, "numFmtId").and_then(|v| v.parse().ok())
                            && let Some(code) = attr(&event, "formatCode")
                        {
                            custom.insert(id, code);
                        }
                    }
                    "cellXfs" => in_cell_xfs = true,
                    "xf" if in_cell_xfs => {
                        format_ids.push(
                            attr(&event, "numFmtId")
                                .and_then(|value| value.parse().ok())
                                .unwrap_or(0),
                        );
                    }
                    _ => {}
                }
            }
            Ok(Event::End(event)) => {
                if end_name(&event) == "cellXfs" {
                    in_cell_xfs = false;
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(error) => return Err(invalid_xlsx(&error.to_string())),
        }
    }

    let formats = format_ids
        .into_iter()
        .map(|id| {
            custom
                .get(&id)
                .cloned()
                .unwrap_or_else(|| builtin_format(id).to_string())
        })
        .collect();
    Ok(ParsedStyles { formats, dxfs })
}

pub(crate) fn builtin_format(id: u32) -> &'static str {
    BUILTIN_FORMATS.get(id as usize).copied().unwrap_or("General")
}

enum DrawingItem {
    Image {
        rel_id: String,
        from: Option<(u32, u32)>,
        to: Option<(u32, u32)>,
    },
    Chart {
        rel_id: String,
        from: Option<(u32, u32)>,
        to: Option<(u32, u32)>,
    },
}

#[derive(Default)]
struct Anchor {
    from: Option<(u32, u32)>,
    to: Option<(u32, u32)>,
    point: Option<(u32, u32)>,
    point_col: Option<u32>,
    point_row: Option<u32>,
    in_from: bool,
    in_to: bool,
    image_rel: Option<String>,
    chart_rel: Option<String>,
}

fn parse_drawing(xml: &str) -> Result<Vec<DrawingItem>, ConvertError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut items = Vec::new();
    let mut anchor: Option<Anchor> = None;
    let mut marker: Option<&'static str> = None;

    loop {
        match reader.read_event() {
            Ok(Event::Start(event)) | Ok(Event::Empty(event)) => {
                match local_name(&event).as_str() {
                    "twoCellAnchor" | "oneCellAnchor" | "absoluteAnchor" => {
                        anchor = Some(Anchor::default())
                    }
                    "from" => {
                        if let Some(anchor) = anchor.as_mut() {
                            anchor.in_from = true;
                            anchor.point = Some((0, 0));
                            anchor.point_col = None;
                            anchor.point_row = None;
                        }
                    }
                    "to" => {
                        if let Some(anchor) = anchor.as_mut() {
                            anchor.in_to = true;
                            anchor.point = Some((0, 0));
                            anchor.point_col = None;
                            anchor.point_row = None;
                        }
                    }
                    "col" => marker = Some("col"),
                    "row" => marker = Some("row"),
                    "blip" => {
                        if let Some(rel) = attr(&event, "embed")
                            && let Some(anchor) = anchor.as_mut()
                        {
                            anchor.image_rel = Some(rel);
                        }
                    }
                    "chart" => {
                        if let Some(rel) = attr(&event, "id")
                            && let Some(anchor) = anchor.as_mut()
                        {
                            anchor.chart_rel = Some(rel);
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Text(event)) => {
                if let (Some(marker), Some(anchor)) = (marker, anchor.as_mut()) {
                    let text = event
                        .unescape()
                        .map_err(|error| invalid_xlsx(&error.to_string()))?;
                    let value: u32 = text.trim().parse().unwrap_or(0);
                    match marker {
                        "col" => anchor.point_col = Some(value),
                        "row" => anchor.point_row = Some(value),
                        _ => {}
                    }
                }
            }
            Ok(Event::End(event)) => match end_name(&event).as_str() {
                "col" | "row" => {
                    if let Some(anchor) = anchor.as_mut() {
                        let point = (
                            anchor.point_col.unwrap_or(0),
                            anchor.point_row.unwrap_or(0),
                        );
                        if anchor.in_from {
                            anchor.point = Some(point);
                        } else if anchor.in_to {
                            anchor.point = Some(point);
                        }
                    }
                    marker = None;
                }
                "from" => {
                    if let Some(anchor) = anchor.as_mut() {
                        anchor.from = anchor.point;
                        anchor.in_from = false;
                        anchor.point = None;
                    }
                }
                "to" => {
                    if let Some(anchor) = anchor.as_mut() {
                        anchor.to = anchor.point;
                        anchor.in_to = false;
                        anchor.point = None;
                    }
                }
                "twoCellAnchor" | "oneCellAnchor" | "absoluteAnchor" => {
                    if let Some(anchor) = anchor.take() {
                        if let Some(rel_id) = anchor.image_rel {
                            items.push(DrawingItem::Image {
                                rel_id,
                                from: anchor.from,
                                to: anchor.to,
                            });
                        }
                        if let Some(rel_id) = anchor.chart_rel {
                            items.push(DrawingItem::Chart {
                                rel_id,
                                from: anchor.from,
                                to: anchor.to,
                            });
                        }
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(error) => return Err(invalid_xlsx(&error.to_string())),
        }
    }

    Ok(items)
}

pub(crate) fn display_number(raw: &str, format: &str, date1904: bool) -> (String, bool) {
    let value: f64 = match raw.trim().parse() {
        Ok(value) => value,
        Err(_) => return (raw.to_string(), true),
    };
    if format.is_empty() || format.eq_ignore_ascii_case("general") || format == "@" {
        return (raw.to_string(), true);
    }

    let cleaned = strip_format_literals(format);
    if is_date_format(&cleaned) {
        if let Some(text) = format_serial(value, date1904, &cleaned) {
            return (text, true);
        }
        return (raw.to_string(), false);
    }

    if cleaned.contains('%') {
        let decimals = decimals_in(&cleaned);
        return (
            format!("{:.prec$}%", value * 100.0, prec = decimals),
            true,
        );
    }

    if let Some((min_int, decimals, thousands)) = currency_pattern(format) {
        let body = formatted_number(value.abs(), min_int, decimals, thousands);
        let out = if value < 0.0 && format.contains(';') {
            format!("(${body})")
        } else if value < 0.0 {
            format!("-${body}")
        } else {
            format!("${body}")
        };
        return (out, true);
    }

    let Some((min_int, decimals, thousands, exact)) = numeric_pattern(&cleaned) else {
        return (raw.to_string(), false);
    };
    if !exact {
        return (raw.to_string(), false);
    }
    if min_int == 1 && decimals == 0 && !thousands {
        return (raw.to_string(), true);
    }

    let text = formatted_number(value, min_int, decimals, thousands);
    let out = if value < 0.0 {
        format!("-{text}")
    } else {
        text
    };
    (out, true)
}

/// Read a plain number pattern from the positive section of a currency
/// format such as `"$"#,##0.00_);("$"#,##0.00)`.
fn currency_pattern(format: &str) -> Option<(usize, usize, bool)> {
    if !format.contains('$') {
        return None;
    }
    let section = format.split(';').next().unwrap_or(format);
    let mut pattern = String::new();
    for character in section.chars() {
        if matches!(character, '#' | '0' | '?' | '.' | ',') {
            pattern.push(character);
        }
    }
    let (min_int, decimals, thousands, exact) = numeric_pattern(&pattern)?;
    if !exact {
        return None;
    }
    Some((min_int, decimals, thousands))
}

fn formatted_number(value: f64, min_int: usize, decimals: usize, thousands: bool) -> String {
    let text = format!("{:.prec$}", value.abs(), prec = decimals);
    let mut parts = text.splitn(2, '.');
    let mut integer = parts.next().unwrap_or_default().to_string();
    let fraction = parts.next().unwrap_or_default();
    if integer.len() < min_int {
        integer.insert_str(0, &"0".repeat(min_int - integer.len()));
    }
    if thousands {
        integer = group_thousands(&integer);
    }
    let mut out = integer;
    if decimals > 0 {
        out.push('.');
        out.push_str(fraction);
    }
    out
}

fn strip_format_literals(format: &str) -> String {
    let mut out = String::new();
    let mut chars = format.chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            '"' => {
                for inner in chars.by_ref() {
                    if inner == '"' {
                        break;
                    }
                }
            }
            '\\' => {
                chars.next();
            }
            '_' | '*' => {
                chars.next();
            }
            '[' => {
                let mut inside = String::new();
                for inner in chars.by_ref() {
                    if inner == ']' {
                        break;
                    }
                    inside.push(inner);
                }
                if inside
                    .chars()
                    .all(|inner| matches!(inner, 'h' | 'H' | 'm' | 'M' | 's' | 'S'))
                {
                    out.push('[');
                    out.push_str(&inside);
                    out.push(']');
                }
            }
            _ => out.push(character),
        }
    }
    out
}

fn is_date_format(format: &str) -> bool {
    let lower = format.to_ascii_lowercase();
    lower.contains('y')
        || lower.contains('d')
        || lower.contains('h')
        || lower.contains('s')
}

fn decimals_in(format: &str) -> usize {
    match format.split_once('.') {
        Some((_, rest)) => rest.chars().filter(|c| matches!(c, '0' | '#')).count(),
        None => 0,
    }
}

/// Return minimum integer zeros, decimals, grouping, and whether every
/// placeholder is exact.
fn numeric_pattern(format: &str) -> Option<(usize, usize, bool, bool)> {
    let mut seen = false;
    let mut min_int = 0usize;
    let mut decimals = 0usize;
    let mut thousands = false;
    let mut after_dot = false;
    let mut exact = true;

    for character in format.chars() {
        match character {
            '0' | '#' | '?' => {
                seen = true;
                if after_dot {
                    decimals += 1;
                    if character != '0' {
                        exact = false;
                    }
                } else if character == '0' {
                    min_int += 1;
                }
            }
            '.' => {
                if after_dot {
                    return None;
                }
                after_dot = true;
            }
            ',' => {
                if after_dot {
                    return None;
                }
                thousands = true;
            }
            _ => return None,
        }
    }

    if seen {
        Some((min_int.max(1), decimals, thousands, exact))
    } else {
        None
    }
}

fn group_thousands(integer: &str) -> String {
    let mut out = String::with_capacity(integer.len() + integer.len() / 3);
    for (index, character) in integer.chars().enumerate() {
        if index > 0 && (integer.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(character);
    }
    out
}

fn format_serial(value: f64, date1904: bool, format: &str) -> Option<String> {
    if !value.is_finite() || value < 0.0 || value > 2_958_465.0 {
        return None;
    }

    let mut days = value.floor() as i64;
    let mut seconds = ((value - value.floor()) * 86_400.0).round() as i64;
    if seconds >= 86_400 {
        days += 1;
        seconds -= 86_400;
    }
    if !date1904 && days >= 60 {
        days -= 1;
    }

    let base = if date1904 {
        days_from_civil(1904, 1, 1)
    } else {
        days_from_civil(1899, 12, 31)
    };
    let (year, month, day) = civil_from_days(base + days);
    let lower = format.to_ascii_lowercase();
    let has_date = lower.contains('y') || lower.contains('d');
    let has_time = lower.contains('h') || lower.contains('s');
    // A time-only value sits on its system's base date (1899 or 1904).
    if has_date && !(1900..=9999).contains(&year) {
        return None;
    }
    let hour = seconds / 3_600;
    let minute = (seconds % 3_600) / 60;
    let second = seconds % 60;

    if has_date && has_time {
        Some(format!(
            "{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}"
        ))
    } else if has_date {
        Some(format!("{year:04}-{month:02}-{day:02}"))
    } else if has_time {
        Some(format!("{hour:02}:{minute:02}:{second:02}"))
    } else {
        None
    }
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = (year - era * 400) as u64;
    let month_prime = if month > 2 { month - 3 } else { month + 9 } as u64;
    let day_of_year = (153 * month_prime + 2) / 5 + day as u64 - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era as i64 - 719_468
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let days = days + 719_468;
    let era = if days >= 0 { days } else { days - 146_096 } / 146_097;
    let day_of_era = (days - era * 146_097) as u64;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era as i64 + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_prime + 2) / 5 + 1) as u32;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

fn write_sheet_csv(
    cells: &[SheetCell],
    rows: u32,
    columns: u32,
) -> Result<Vec<u8>, ConvertError> {
    let mut map: HashMap<(u32, u32), &str> = HashMap::with_capacity(cells.len());
    for cell in cells {
        map.insert((cell.row, cell.col), cell.display.as_str());
    }

    let mut writer = ::csv::WriterBuilder::new()
        .terminator(::csv::Terminator::Any(b'\n'))
        .flexible(true)
        .from_writer(Vec::new());
    for row in 0..rows {
        let mut record = Vec::with_capacity(columns as usize);
        for column in 0..columns {
            record.push(map.get(&(row, column)).copied().unwrap_or("").to_string());
        }
        writer
            .write_record(&record)
            .map_err(|error| ConvertError::InvalidCsv {
                message: error.to_string(),
            })?;
    }
    writer.flush().map_err(|error| ConvertError::InvalidCsv {
        message: error.to_string(),
    })?;
    writer
        .into_inner()
        .map_err(|error| ConvertError::InvalidCsv {
            message: error.to_string(),
        })
}

fn unique_table(used: &mut BTreeSet<String>, sheet: &str) -> String {
    let stem = sanitize_stem(sheet);
    let mut candidate = stem.clone();
    let mut attempt = 2;
    while !used.insert(candidate.to_ascii_lowercase()) {
        candidate = format!("{stem}-{attempt}");
        attempt += 1;
    }
    format!("tables/{candidate}.csv")
}

fn parse_ref(reference: &str) -> Option<(u32, u32)> {
    let mut letters = String::new();
    let mut digits = String::new();
    for character in reference.chars() {
        if character.is_ascii_alphabetic() && digits.is_empty() {
            letters.push(character.to_ascii_uppercase());
        } else if character.is_ascii_digit() {
            digits.push(character);
        } else {
            break;
        }
    }
    if letters.is_empty() || digits.is_empty() {
        return None;
    }

    let mut column = 0u32;
    for letter in letters.bytes() {
        column = column.checked_mul(26)?.checked_add((letter - b'A' + 1) as u32)?;
    }
    let row: u32 = digits.parse().ok()?;
    if row == 0 || column == 0 {
        return None;
    }
    Some((row - 1, column - 1))
}

fn cell_ref(row: u32, column: u32) -> String {
    format!("{}{}", column_letters(column), row + 1)
}

fn column_letters(column: u32) -> String {
    let mut value = column + 1;
    let mut letters = String::new();
    while value > 0 {
        let remainder = (value - 1) % 26;
        letters.insert(0, (b'A' + remainder as u8) as char);
        value = (value - 1) / 26;
    }
    letters
}

fn column_range(min: u32, max: u32) -> String {
    let start = column_letters(min);
    let end = column_letters(max);
    if start == end {
        start
    } else {
        format!("{start}:{end}")
    }
}

fn anchor_label(from: Option<(u32, u32)>, to: Option<(u32, u32)>) -> Value {
    match (from, to) {
        (Some((col, row)), Some((to_col, to_row))) => json!({
            "from": cell_ref(row, col),
            "to": cell_ref(to_row, to_col),
        }),
        (Some((col, row)), None) => json!({
            "from": cell_ref(row, col),
        }),
        _ => Value::Null,
    }
}

fn image_extension(part: &str) -> String {
    part.rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .filter(|extension| {
            !extension.is_empty()
                && extension.len() <= 5
                && extension.chars().all(|c| c.is_ascii_alphanumeric())
        })
        .unwrap_or_else(|| "bin".to_string())
}

fn resolve_part(base: &str, target: &str) -> String {
    let raw = if target.starts_with('/') {
        target.trim_start_matches('/').to_string()
    } else if base.is_empty() {
        target.to_string()
    } else {
        format!("{base}/{target}")
    };
    let mut parts: Vec<&str> = Vec::new();
    for segment in raw.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

fn parent_dir(part: &str) -> &str {
    part.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("")
}

fn rels_path(part: &str) -> Option<String> {
    let (dir, file) = part.rsplit_once('/')?;
    Some(format!("{dir}/_rels/{file}.rels"))
}

enum PartRead {
    Found(Vec<u8>),
    Missing,
    TooLarge,
}

/// Read one image part. A missing part or a part over the limit is reported
/// to the caller so only that image is skipped.
fn image_part(
    zip: &mut ZipArchive<Cursor<&[u8]>>,
    name: &str,
    limit: u64,
) -> Result<PartRead, ConvertError> {
    let entry = match zip.by_name(name) {
        Ok(entry) => entry,
        Err(zip::result::ZipError::FileNotFound) => return Ok(PartRead::Missing),
        Err(error) => {
            return Err(invalid_xlsx(&format!(
                "could not read part '{name}': {error}"
            )));
        }
    };
    if entry.size() > limit {
        return Ok(PartRead::TooLarge);
    }

    let mut bytes = Vec::new();
    entry
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| invalid_xlsx(&format!("could not read part '{name}': {error}")))?;
    if bytes.len() as u64 > limit {
        return Ok(PartRead::TooLarge);
    }
    Ok(PartRead::Found(bytes))
}

fn part_bytes(
    zip: &mut ZipArchive<Cursor<&[u8]>>,
    name: &str,
    limit: u64,
) -> Result<Option<Vec<u8>>, ConvertError> {
    let entry = match zip.by_name(name) {
        Ok(entry) => entry,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(error) => {
            return Err(invalid_xlsx(&format!(
                "could not read part '{name}': {error}"
            )));
        }
    };
    if entry.size() > limit {
        return Err(invalid_xlsx(&format!(
            "part '{name}' is larger than the {limit} byte limit"
        )));
    }

    let mut bytes = Vec::new();
    entry
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| invalid_xlsx(&format!("could not read part '{name}': {error}")))?;
    if bytes.len() as u64 > limit {
        return Err(invalid_xlsx(&format!(
            "part '{name}' is larger than the {limit} byte limit"
        )));
    }
    Ok(Some(bytes))
}

fn part_text(
    zip: &mut ZipArchive<Cursor<&[u8]>>,
    name: &str,
) -> Result<Option<String>, ConvertError> {
    match part_bytes(zip, name, MAX_XML_PART)? {
        Some(bytes) => String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| invalid_xlsx(&format!("part '{name}' is not valid UTF-8 XML"))),
        None => Ok(None),
    }
}

fn local_name(event: &BytesStart<'_>) -> String {
    local_bytes(event.name().as_ref())
}

fn end_name(event: &BytesEnd<'_>) -> String {
    local_bytes(event.name().as_ref())
}

fn local_bytes(raw: &[u8]) -> String {
    let name = String::from_utf8_lossy(raw).into_owned();
    name.rsplit(':').next().unwrap_or(&name).to_string()
}

fn attr(event: &BytesStart<'_>, name: &str) -> Option<String> {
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

fn invalid_xlsx(message: &str) -> ConvertError {
    ConvertError::InvalidXlsx {
        message: message.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reference_round_trips() {
        assert_eq!(parse_ref("A1"), Some((0, 0)));
        assert_eq!(parse_ref("AB12"), Some((11, 27)));
        assert_eq!(cell_ref(0, 0), "A1");
        assert_eq!(cell_ref(11, 27), "AB12");
    }

    #[test]
    fn formats_leading_zeros_and_dates() {
        assert_eq!(display_number("1", "00000", false).0, "00001");
        assert_eq!(display_number("125000.5", "#,##0.00", false).0, "125,000.50");
        assert_eq!(display_number("45292", "yyyy-mm-dd", false).0, "2024-01-01");
        assert_eq!(display_number("0.125", "0.00%", false).0, "12.50%");
        assert_eq!(display_number("2", "General", false).0, "2");
    }

    #[test]
    fn builtin_table_matches_ecma_ids() {
        assert!(builtin_format(5).contains('$'));
        assert!(builtin_format(8).contains('$'));
        assert_eq!(builtin_format(9), "0%");
        assert_eq!(builtin_format(10), "0.00%");
        assert_eq!(builtin_format(11), "0.00E+00");
        assert_eq!(builtin_format(41), "_(* #,##0_);_(* \\(#,##0\\);_(* \"-\"_);_(@_)");
        assert_eq!(builtin_format(45), "mm:ss");
        assert_eq!(builtin_format(46), "[h]:mm:ss");
        assert_eq!(builtin_format(47), "mmss.0");
        assert_eq!(builtin_format(48), "##0.0E+0");
        assert_eq!(builtin_format(49), "@");
    }

    #[test]
    fn applies_builtin_currency_and_time_formats() {
        assert_eq!(
            display_number("125000.5", builtin_format(7), false).0,
            "$125,000.50"
        );
        assert_eq!(
            display_number("-125000.5", builtin_format(7), false).0,
            "($125,000.50)"
        );
        assert_eq!(
            display_number("0.5", builtin_format(46), false).0,
            "12:00:00"
        );
    }

    #[test]
    fn merged_anchor_uses_cell_names() {
        let value = anchor_label(Some((3, 1)), Some((6, 10)));
        assert_eq!(value["from"], "D2");
        assert_eq!(value["to"], "G11");
    }

    #[test]
    fn shifts_relative_formula_references() {
        assert_eq!(shift_formula("A2+1", 2, 0), "A4+1");
        assert_eq!(shift_formula("$A2+B$1", 1, 1), "$A3+C$1");
        assert_eq!(shift_formula("SUM(A1:B2)", 1, 0), "SUM(A2:B3)");
        assert_eq!(
            shift_formula("Premium!A2+\"A1\"", 1, 0),
            "Premium!A3+\"A1\""
        );
        assert_eq!(shift_formula("'Q1'!A2", 1, 0), "'Q1'!A3");
        assert_eq!(shift_formula("LOG10(A1)", 1, 0), "LOG10(A2)");
    }

    #[test]
    fn parses_legacy_comments_with_authors() {
        let xml = r#"<?xml version="1.0"?>
<comments xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
<authors><author>Ana</author><author>Budi</author></authors>
<commentList>
<comment ref="B2" authorId="1"><text><r><t>Periksa </t></r><r><t>nilai</t></r></text></comment>
</commentList>
</comments>"#;
        let comments = parse_comments(xml).unwrap();
        assert_eq!(comments.len(), 1);
        assert_eq!(comments[0].cell, "B2");
        assert_eq!(comments[0].author, "Budi");
        assert_eq!(comments[0].text, "Periksa nilai");
    }

    #[test]
    fn resolution_keeps_parts_inside_the_archive() {
        assert_eq!(
            resolve_part("xl/worksheets", "../drawings/drawing1.xml"),
            "xl/drawings/drawing1.xml"
        );
        assert_eq!(
            resolve_part("xl", "worksheets/sheet1.xml"),
            "xl/worksheets/sheet1.xml"
        );
    }
}
