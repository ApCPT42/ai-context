use std::collections::{BTreeSet, HashMap};
use std::io::{Cursor, Read};

use quick_xml::Reader;
use quick_xml::events::{BytesEnd, BytesStart, Event};
use serde_json::{Value, json};
use zip::ZipArchive;

use crate::converters::{Converted, OutputFile, artifact, warning};
use crate::error::ConvertError;
use crate::staging::sanitize_stem;

/// Largest XML part read from the workbook.
const MAX_XML_PART: u64 = 32 * 1024 * 1024;
/// Largest image copied from the workbook.
const MAX_IMAGE_PART: u64 = 16 * 1024 * 1024;
const MAX_SHEET_ROWS: u32 = 100_000;
const MAX_SHEET_COLUMNS: u32 = 512;
const MAX_CACHED_POINTS: usize = 10_000;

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
    let formats = parse_styles(part_text(&mut zip, "xl/styles.xml")?.as_deref())?;

    let names: Vec<String> = zip.file_names().map(str::to_string).collect();
    let mut findings = Findings {
        comments: names
            .iter()
            .filter(|name| name.starts_with("xl/comments"))
            .count(),
        external_links: names
            .iter()
            .filter(|name| name.starts_with("xl/externalLinks/"))
            .count(),
        pivot: names.iter().any(|name| name.starts_with("xl/pivotTables/")),
        macros: names.iter().any(|name| name == "xl/vbaProject.bin"),
        ..Findings::default()
    };

    let mut used_tables = BTreeSet::new();
    let mut sheet_meta: Vec<Value> = Vec::new();
    let mut formulas_json: Vec<Value> = Vec::new();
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

        let parsed = parse_sheet(&xml, &shared, &formats, workbook.date1904)?;
        findings.conditional |= parsed.has_conditional;
        findings.validation |= parsed.has_validation;
        findings.pivot |= parsed.has_pivot;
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

        let rows = parsed.cells.iter().map(|cell| cell.row + 1).max().unwrap_or(0);
        let columns = parsed
            .cells
            .iter()
            .map(|cell| cell.col + 1)
            .max()
            .unwrap_or(0);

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
                                let info = parse_chart(&xml)?;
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

        let hyperlinks: Vec<Value> = parsed
            .hyperlinks
            .iter()
            .filter_map(|(cell, rel_id)| {
                let rel = sheet_rels.get(rel_id)?;
                Some(json!({"cell": cell, "target": rel.target}))
            })
            .collect();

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
            "hyperlinks": hyperlinks,
            "auto_filter": parsed.auto_filter,
            "images": sheet_images,
            "charts": sheet_charts,
        }));
    }

    let workbook_json = json!({
        "schema_version": 1,
        "source_name": source_stem,
        "date_system": if workbook.date1904 { "1904" } else { "1900" },
        "sheet_count": workbook.sheets.len(),
        "sheets": sheet_meta,
        "images": image_entries,
        "charts": chart_entries,
        "formula_count": formulas_json.len(),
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

    if image_count > 0 {
        summary.push(format!("Images: {image_count}."));
    }
    if chart_count > 0 {
        summary.push(format!("Charts: {chart_count}."));
    }

    findings.chart_cache_truncated = chart_cache_truncated;
    converted.warnings = findings.to_warnings(chart_count);
    converted.summary = summary;
    Ok(converted)
}

#[derive(Default)]
struct Findings {
    conditional: bool,
    validation: bool,
    pivot: bool,
    shared_formula: bool,
    comments: usize,
    external_links: usize,
    macros: bool,
    limit: bool,
    unapplied_formats: usize,
    empty_sheets: Vec<String>,
    missing_images: usize,
    large_images: usize,
    missing_charts: usize,
    chart_cache_truncated: bool,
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
        if self.conditional {
            warnings.push(warning(
                "CONDITIONAL_FORMATTING_NOT_EXTRACTED",
                "Conditional formatting rules were not extracted.",
            ));
        }
        if self.validation {
            warnings.push(warning(
                "DATA_VALIDATION_NOT_EXTRACTED",
                "Data validation rules were not extracted.",
            ));
        }
        if self.pivot {
            warnings.push(warning(
                "PIVOT_NOT_EXTRACTED",
                "Pivot table definitions were not extracted.",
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
                    "The workbook has {} comment part(s); they were not extracted.",
                    self.comments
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
}

#[derive(Debug)]
struct SheetRef {
    name: String,
    state: String,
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
}

struct ParsedSheet {
    cells: Vec<SheetCell>,
    formulas: Vec<FormulaRecord>,
    merges: Vec<String>,
    hidden_rows: Vec<u32>,
    hidden_columns: Vec<String>,
    hyperlinks: Vec<(String, String)>,
    drawing_rel: Option<String>,
    auto_filter: Option<String>,
    has_conditional: bool,
    has_validation: bool,
    has_pivot: bool,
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
        has_conditional: false,
        has_validation: false,
        has_pivot: false,
        shared_formula: false,
        limit_reached: false,
        unapplied_formats: 0,
    };

    let mut cell: Option<CellBuilder> = None;
    let mut in_value = false;
    let mut in_formula = false;
    let mut in_inline = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(event)) => match local_name(&event).as_str() {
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
                        builder.formula_type = attr(&event, "t");
                    }
                }
                "is" => in_inline = true,
                "row" => {
                    if attr(&event, "hidden").as_deref() == Some("1")
                        && let Some(row) = attr(&event, "r").and_then(|value| value.parse::<u32>().ok())
                        && row > 0
                    {
                        parsed.hidden_rows.push(row - 1);
                    }
                }
                "conditionalFormatting" => parsed.has_conditional = true,
                "dataValidation" => parsed.has_validation = true,
                "pivotTableParts" | "pivotTableDefinition" => parsed.has_pivot = true,
                _ => {}
            },
            Ok(Event::Empty(event)) => match local_name(&event).as_str() {
                "f" => {
                    if let Some(builder) = cell.as_mut() {
                        builder.formula_type = attr(&event, "t");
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
                    if let (Some(reference), Some(rel)) = (attr(&event, "ref"), attr(&event, "id"))
                    {
                        parsed.hyperlinks.push((reference, rel));
                    }
                }
                "drawing" => parsed.drawing_rel = attr(&event, "id"),
                "autoFilter" => parsed.auto_filter = attr(&event, "ref"),
                "conditionalFormatting" => parsed.has_conditional = true,
                "dataValidation" => parsed.has_validation = true,
                "pivotTableParts" | "pivotTableDefinition" => parsed.has_pivot = true,
                _ => {}
            },
            Ok(Event::Text(event)) => {
                let text = event
                    .unescape()
                    .map_err(|error| invalid_xlsx(&error.to_string()))?;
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
                if let Some(builder) = cell.as_mut() {
                    let text = String::from_utf8_lossy(&event);
                    if in_value {
                        builder.value.push_str(&text);
                    } else if in_formula {
                        builder.formula.push_str(&text);
                    } else if in_inline {
                        builder.inline.push_str(&text);
                    }
                }
            }
            Ok(Event::End(event)) => match end_name(&event).as_str() {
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
                _ => {}
            },
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(error) => return Err(invalid_xlsx(&error.to_string())),
        }
    }

    Ok(parsed)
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

    let has_formula = !builder.formula.is_empty()
        || builder.formula_type.as_deref() == Some("shared");
    if has_formula {
        let (status, formula) = if builder.formula_type.as_deref() == Some("shared")
            && builder.formula.is_empty()
        {
            parsed.shared_formula = true;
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

fn parse_workbook(xml: &str) -> Result<WorkbookMeta, ConvertError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut meta = WorkbookMeta::default();

    loop {
        match reader.read_event() {
            Ok(Event::Start(event)) | Ok(Event::Empty(event)) => match local_name(&event).as_str() {
                "sheet" => {
                    let name = attr(&event, "name").unwrap_or_default();
                    if !name.is_empty() {
                        meta.sheets.push(SheetRef {
                            name,
                            state: attr(&event, "state")
                                .unwrap_or_else(|| "visible".to_string()),
                            rel_id: attr(&event, "id").unwrap_or_default(),
                        });
                    }
                }
                "workbookPr" => {
                    meta.date1904 = attr(&event, "date1904")
                        .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
                        .unwrap_or(false);
                }
                _ => {}
            },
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

struct Relationship {
    target: String,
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

fn parse_styles(xml: Option<&str>) -> Result<Vec<String>, ConvertError> {
    let Some(xml) = xml else {
        return Ok(Vec::new());
    };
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

    Ok(format_ids
        .into_iter()
        .map(|id| {
            custom
                .get(&id)
                .cloned()
                .unwrap_or_else(|| builtin_format(id).to_string())
        })
        .collect())
}

fn builtin_format(id: u32) -> &'static str {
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

struct ChartInfo {
    chart_type: String,
    title: Option<String>,
    series: Vec<Value>,
    cached_truncated: bool,
}

fn parse_chart(xml: &str) -> Result<ChartInfo, ConvertError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut chart_type = String::new();
    let mut title = None;
    let mut title_buffer = String::new();
    let mut in_title = false;
    let mut series: Vec<Value> = Vec::new();
    let mut current: Option<ChartSeries> = None;
    let mut in_tx = false;
    let mut in_cat = false;
    let mut in_val = false;
    let mut in_cache = false;
    let mut cached_truncated = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(event)) | Ok(Event::Empty(event)) => {
                let name = local_name(&event);
                match name.as_str() {
                    "barChart" | "bar3DChart" | "lineChart" | "line3DChart" | "pieChart"
                    | "pie3DChart" | "doughnutChart" | "scatterChart" | "areaChart"
                    | "area3DChart" | "radarChart" | "bubbleChart" | "surfaceChart"
                    | "surface3DChart" | "stockChart" | "ofPieChart" => {
                        if chart_type.is_empty() {
                            chart_type = name.trim_end_matches("Chart").to_ascii_lowercase();
                        }
                    }
                    "title" => {
                        in_title = true;
                        title_buffer.clear();
                    }
                    "ser" => current = Some(ChartSeries::default()),
                    "tx" => in_tx = true,
                    "cat" => in_cat = true,
                    "val" => in_val = true,
                    "numCache" | "strCache" => in_cache = true,
                    _ => {}
                }
            }
            Ok(Event::Text(event)) => {
                let text = event
                    .unescape()
                    .map_err(|error| invalid_xlsx(&error.to_string()))?;
                if in_title {
                    title_buffer.push_str(&text);
                }
                if let Some(series) = current.as_mut() {
                    if in_tx && series.name_ref.is_none() {
                        series.name_ref = Some(text.trim().to_string());
                    } else if in_cat && series.category_ref.is_none() {
                        series.category_ref = Some(text.trim().to_string());
                    } else if in_val && in_cache {
                        if series.cached.len() < MAX_CACHED_POINTS {
                            series.cached.push(text.trim().to_string());
                        } else {
                            cached_truncated = true;
                        }
                    } else if in_val && series.value_ref.is_none() {
                        series.value_ref = Some(text.trim().to_string());
                    }
                }
            }
            Ok(Event::End(event)) => {
                let name = end_name(&event);
                match name.as_str() {
                    "title" => {
                        in_title = false;
                        let text = title_buffer.trim();
                        if !text.is_empty() && title.is_none() {
                            title = Some(text.to_string());
                        }
                    }
                    "ser" => {
                        if let Some(item) = current.take() {
                            series_json_push(&mut series, item);
                        }
                    }
                    "tx" => in_tx = false,
                    "cat" => in_cat = false,
                    "val" => {
                        in_val = false;
                        in_cache = false;
                    }
                    "numCache" | "strCache" => in_cache = false,
                    _ => {}
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(error) => return Err(invalid_xlsx(&error.to_string())),
        }
    }

    Ok(ChartInfo {
        chart_type,
        title,
        series,
        cached_truncated,
    })
}

fn series_json_push(list: &mut Vec<Value>, current: ChartSeries) {
    list.push(json!({
        "name_ref": current.name_ref,
        "category_ref": current.category_ref,
        "value_ref": current.value_ref,
        "cached": current.cached,
    }));
}

#[derive(Default)]
struct ChartSeries {
    name_ref: Option<String>,
    category_ref: Option<String>,
    value_ref: Option<String>,
    cached: Vec<String>,
}

fn display_number(raw: &str, format: &str, date1904: bool) -> (String, bool) {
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
