use std::collections::{BTreeSet, HashMap, VecDeque};
use std::io::Cursor;

use calamine::{Data, Reader, Xls};
use serde_json::{Value, json};

use super::charts::MAX_CACHED_POINTS;
use super::xlsx::{builtin_format, display_number};
use crate::converters::embedded::cfb_stream;
use crate::converters::{Converted, OutputFile, artifact, warning, write_csv};
use crate::error::ConvertError;
use crate::staging::sanitize_stem;

/// Largest image copied from the workbook.
const MAX_XLS_IMAGE_BYTES: usize = 16 * 1024 * 1024;
/// Most hyperlink entries written from one workbook.
const MAX_XLS_HYPERLINKS: usize = 5000;
/// HLINK option flags ([MS-OSHARED] Hyperlink Object).
const HLINK_URL: u32 = 0x0001;
const HLINK_PLACE: u32 = 0x0008;
const HLINK_LABEL: u32 = 0x0010;
const HLINK_TARGET_FRAME: u32 = 0x0080;
const HLINK_UNC_PATH: u32 = 0x0100;
/// StdLink and URL moniker class ids, as stored on disk.
const STD_LINK_CLSID: [u8; 16] = [
    0xD0, 0xC9, 0xEA, 0x79, 0xF9, 0xBA, 0xCE, 0x11, 0x8C, 0x82, 0x00, 0xAA, 0x00, 0x4B, 0xA9, 0x0B,
];
const URL_MONIKER_CLSID: [u8; 16] = [
    0xE0, 0xC9, 0xEA, 0x79, 0xF9, 0xBA, 0xCE, 0x11, 0x8C, 0x82, 0x00, 0xAA, 0x00, 0x4B, 0xA9, 0x0B,
];

/// Convert one legacy XLS workbook into CSV tables and workbook metadata.
pub(crate) fn convert(source_stem: &str, bytes: &[u8]) -> Result<Converted, ConvertError> {
    let mut workbook = Xls::new(Cursor::new(bytes)).map_err(|error| {
        invalid_xls(&format!(
            "file is not a readable legacy XLS workbook: {error}"
        ))
    })?;
    let names = workbook.sheet_names();
    if names.is_empty() {
        return Err(invalid_xls("the workbook has no worksheets"));
    }

    let date1904 = workbook.has_1904_epoch();
    let date_system = if date1904 { "1904" } else { "1900" };
    let mut converted = Converted::default();
    let mut used_tables = BTreeSet::new();
    let mut sheets: Vec<Value> = Vec::new();
    let mut formulas: Vec<Value> = Vec::new();
    let mut comments_json: Vec<Value> = Vec::new();
    let mut empty_sheets: Vec<String> = Vec::new();
    let mut formula_failures: Vec<String> = Vec::new();
    let mut merged_count = 0usize;
    let mut unapplied_formats = 0usize;
    let biff = parse_biff_metadata(bytes);
    let mut image_entries: Vec<Value> = Vec::new();
    let mut chart_entries: Vec<Value> = Vec::new();
    let mut hyperlink_rows: Vec<(String, String, String, bool, String)> = Vec::new();
    let mut hyperlink_failures = biff
        .as_ref()
        .map(|metadata| metadata.hyperlink_failures)
        .unwrap_or(0);
    let mut sheet_values: HashMap<String, Vec<Vec<String>>> = HashMap::new();

    for (index, name) in names.iter().enumerate() {
        let range = workbook.worksheet_range(name).map_err(|error| {
            invalid_xls(&format!("worksheet '{name}' could not be read: {error}"))
        })?;
        let biff_sheet = biff.as_ref().and_then(|metadata| {
            metadata
                .sheets
                .iter()
                .find(|sheet| sheet.name == *name)
                .or_else(|| metadata.sheets.get(index))
        });
        let sheet_merged: Vec<String> = biff_sheet
            .map(|sheet| sheet.merged.clone())
            .unwrap_or_default();
        let mut sheet_comments: Vec<Value> = Vec::new();
        if let Some(info) = biff_sheet {
            for comment in &info.comments {
                let entry = json!({
                    "kind": "legacy",
                    "sheet": name,
                    "cell": cell_label(comment.row as u32, comment.col as u32),
                    "author": comment.author,
                    "text": comment.text,
                });
                sheet_comments.push(entry.clone());
                comments_json.push(entry);
            }
        }
        merged_count += sheet_merged.len();
        let start = range.start().unwrap_or((0, 0));
        let mut rows: Vec<Vec<String>> = vec![Vec::new(); start.0 as usize];
        for (row_offset, row) in range.rows().enumerate() {
            let sheet_row = start.0 as usize + row_offset;
            let mut values: Vec<String> = vec![String::new(); start.1 as usize];
            for (col_offset, data) in row.iter().enumerate() {
                let sheet_col = start.1 as usize + col_offset;
                let format = u16::try_from(sheet_row)
                    .ok()
                    .zip(u16::try_from(sheet_col).ok())
                    .and_then(|(row, col)| {
                        biff_sheet.and_then(|meta| meta.formats.get(&(row, col)))
                    });
                let text = match format {
                    Some(format) => {
                        let (text, applied) = formatted_cell_text(data, format, date1904);
                        if !applied {
                            unapplied_formats += 1;
                        }
                        text
                    }
                    None => cell_text(data),
                };
                values.push(text);
            }
            rows.push(values);
        }
        while rows
            .last()
            .is_some_and(|row| row.iter().all(String::is_empty))
        {
            rows.pop();
        }
        let mut columns = rows.iter().map(Vec::len).max().unwrap_or(0);
        while columns > 0
            && rows
                .iter()
                .all(|row| row.get(columns - 1).is_none_or(|cell| cell.is_empty()))
        {
            columns -= 1;
        }
        for row in &mut rows {
            row.truncate(columns);
        }
        sheet_values.insert(name.clone(), rows.clone());

        let mut sheet_hyperlinks: Vec<Value> = Vec::new();
        if let Some(info) = biff_sheet {
            for link in &info.hyperlinks {
                let mut overflow = false;
                for row in link.row_first..=link.row_last {
                    for col in link.col_first..=link.col_last {
                        if hyperlink_rows.len() >= MAX_XLS_HYPERLINKS {
                            overflow = true;
                            break;
                        }
                        let cell = cell_label(row as u32, col as u32);
                        let label = rows
                            .get(row as usize)
                            .and_then(|line| line.get(col as usize))
                            .map(|value| value.trim().to_string())
                            .unwrap_or_default();
                        sheet_hyperlinks.push(json!({
                            "cell": cell,
                            "target": link.target,
                        }));
                        hyperlink_rows.push((
                            name.clone(),
                            cell,
                            link.target.clone(),
                            link.internal,
                            label,
                        ));
                    }
                    if overflow {
                        break;
                    }
                }
                if overflow {
                    hyperlink_failures += 1;
                }
            }
        }

        if rows.is_empty() || columns == 0 {
            empty_sheets.push(name.clone());
            sheets.push(json!({
                "name": name,
                "index": index,
                "table": null,
                "rows": 0,
                "columns": 0,
                "merged": sheet_merged,
                "comments": sheet_comments,
                "hyperlinks": sheet_hyperlinks,
            }));
            continue;
        }

        let path = unique_table(&mut used_tables, name);
        converted.files.push(OutputFile {
            path: path.clone(),
            bytes: write_csv(&rows)?,
        });
        converted.artifacts.push(artifact("table", &path));
        let row_count = rows.len();
        sheets.push(json!({
            "name": name,
            "index": index,
            "table": path,
            "rows": row_count,
            "columns": columns,
            "merged": sheet_merged,
            "comments": sheet_comments,
            "hyperlinks": sheet_hyperlinks,
        }));
        converted.summary.push(format!(
            "Sheet '{name}': {row_count} rows, {columns} columns."
        ));

        match workbook.worksheet_formula(name) {
            Ok(formula_range) => {
                let formula_start = formula_range.start().unwrap_or((0, 0));
                for (row, column, formula) in formula_range.used_cells() {
                    if formula.trim().is_empty() {
                        continue;
                    }
                    let absolute = (
                        formula_start.0 + row as u32,
                        formula_start.1 + column as u32,
                    );
                    let cached = range.get_value(absolute).map(cell_text);
                    let cached_type = range.get_value(absolute).map(cell_kind);
                    formulas.push(json!({
                        "sheet": name,
                        "cell": cell_label(absolute.0, absolute.1),
                        "formula": formula.trim_start_matches('='),
                        "cached": cached,
                        "cached_type": cached_type,
                    }));
                }
            }
            Err(error) => formula_failures.push(format!("{name} ({error})")),
        }
    }

    let mut chart_count = 0usize;
    let mut chart_cache_truncated = false;
    if let Some(metadata) = &biff {
        for chart in &metadata.charts {
            let series: Vec<Value> = chart
                .series
                .iter()
                .map(|series| {
                    let cached = series
                        .value_range
                        .as_ref()
                        .map(|range| {
                            chart_range_values(range, &sheet_values, &mut chart_cache_truncated)
                        })
                        .unwrap_or_default();
                    let cached_categories = series
                        .category_range
                        .as_ref()
                        .map(|range| {
                            chart_range_values(range, &sheet_values, &mut chart_cache_truncated)
                        })
                        .unwrap_or_default();
                    json!({
                        "name_ref": series.name_ref,
                        "category_ref": series.category_ref,
                        "value_ref": series.value_ref,
                        "cached_categories": cached_categories,
                        "cached": cached,
                    })
                })
                .collect();
            chart_count += 1;
            let path = format!("charts/chart_{chart_count}.json");
            let body = json!({
                "schema_version": 1,
                "sheet": chart.sheet,
                "anchor": null,
                "type": chart.chart_type,
                "title": chart.title,
                "series": series,
                "render": "unavailable",
            });
            push_json(&mut converted.files, &path, &body)?;
            converted.artifacts.push(artifact("chart", &path));
            chart_entries.push(json!({ "path": path }));
        }
    }

    let mut image_count = 0usize;
    if let Some(metadata) = &biff {
        for (index, image) in metadata.images.iter().enumerate() {
            let path = format!("images/image_{}.{}", index + 1, image.extension);
            converted.files.push(OutputFile {
                path: path.clone(),
                bytes: image.bytes.clone(),
            });
            converted.artifacts.push(artifact("image", &path));
            image_entries.push(json!({ "path": path }));
            image_count += 1;
        }
    }
    let workbook_json = json!({
        "schema_version": 1,
        "source_name": source_stem,
        "date_system": date_system,
        "sheet_count": names.len(),
        "sheets": sheets,
        "formula_count": formulas.len(),
        "comment_count": comments_json.len(),
        "hyperlink_count": hyperlink_rows.len(),
        "image_count": image_count,
        "images": image_entries,
        "chart_count": chart_count,
        "charts": chart_entries,
    });
    push_json(
        &mut converted.files,
        "metadata/workbook.json",
        &workbook_json,
    )?;
    converted
        .artifacts
        .push(artifact("workbook", "metadata/workbook.json"));

    if !formulas.is_empty() {
        let body = json!({
            "schema_version": 1,
            "formulas": formulas,
        });
        push_json(&mut converted.files, "metadata/formulas.json", &body)?;
        converted
            .artifacts
            .push(artifact("formulas", "metadata/formulas.json"));
    }

    if !hyperlink_rows.is_empty() {
        let mut content = String::from("## Hyperlinks\n\n");
        for (sheet, cell, target, internal, label) in &hyperlink_rows {
            let position = format!("{sheet}!{cell}");
            let label = label.trim();
            if *internal {
                let shown = if label.is_empty() { target.as_str() } else { label };
                content.push_str(&format!(
                    "- {position}: [{}](#{})\n",
                    markdown_link_label(shown),
                    escape_link_target(target)
                ));
            } else if label.is_empty() || label == target {
                content.push_str(&format!(
                    "- {position}: <{}>\n",
                    escape_link_target(target)
                ));
            } else {
                content.push_str(&format!(
                    "- {position}: [{}]({})\n",
                    markdown_link_label(label),
                    escape_link_target(target)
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
            .map(|(sheet, cell, target, _, _)| {
                json!({
                    "sheet": sheet,
                    "cell": cell,
                    "target": target,
                })
            })
            .collect();
        let body = json!({
            "schema_version": 1,
            "hyperlinks": entries,
        });
        push_json(&mut converted.files, "metadata/hyperlinks.json", &body)?;
        converted
            .artifacts
            .push(artifact("hyperlinks", "metadata/hyperlinks.json"));
        converted
            .summary
            .push(format!("Hyperlinks: {}.", hyperlink_rows.len()));
    }

    let comment_count = comments_json.len();
    if comment_count > 0 {
        let body = json!({
            "schema_version": 1,
            "comments": comments_json,
        });
        push_json(&mut converted.files, "metadata/comments.json", &body)?;
        converted
            .artifacts
            .push(artifact("comments", "metadata/comments.json"));
        converted.summary.push(format!("Comments: {comment_count}."));
    }
    if merged_count > 0 {
        converted
            .summary
            .push(format!("Merged ranges: {merged_count}."));
    }
    if image_count > 0 {
        converted.summary.push(format!("Images: {image_count}."));
    }
    if chart_count > 0 {
        converted.summary.push(format!("Charts: {chart_count}."));
    }

    if !empty_sheets.is_empty() {
        converted.warnings.push(warning(
            "EMPTY_SHEET",
            &format!(
                "Sheets without cells were left out: {}.",
                empty_sheets.join(", ")
            ),
        ));
    }
    if !formula_failures.is_empty() {
        converted.warnings.push(warning(
            "FORMULAS_NOT_EXTRACTED",
            &format!(
                "Formulas could not be read for: {}. Their cached cell values were kept.",
                formula_failures.join(", ")
            ),
        ));
    }
    if unapplied_formats > 0 {
        converted.warnings.push(warning(
            "NUMBER_FORMAT_NOT_APPLIED",
            &format!(
                "{} cells use a number format this stage does not apply; their raw values were kept.",
                unapplied_formats
            ),
        ));
    }
    if let Some(metadata) = &biff
        && metadata.image_failures > 0
    {
        converted.warnings.push(warning(
            "IMAGES_NOT_EXTRACTED",
            &format!(
                "{} embedded image(s) could not be extracted (unsupported format, invalid data, or over the {MAX_XLS_IMAGE_BYTES} byte limit).",
                metadata.image_failures
            ),
        ));
    }
    if let Some(metadata) = &biff
        && metadata.chart_failures > 0
    {
        converted.warnings.push(warning(
            "CHARTS_NOT_EXTRACTED",
            &format!(
                "{} chart(s) could not be read; their surrounding data is kept.",
                metadata.chart_failures
            ),
        ));
    }
    if chart_count > 0 {
        converted.warnings.push(warning(
            "CHART_RENDER_UNAVAILABLE",
            "Chart data was extracted, but the original chart image cannot be rendered.",
        ));
    }
    if chart_cache_truncated {
        converted.warnings.push(warning(
            "CHART_CACHE_TRUNCATED",
            "A chart had more cached points than the limit; later points were left out.",
        ));
    }
    if hyperlink_failures > 0 {
        converted.warnings.push(warning(
            "HYPERLINKS_NOT_EXTRACTED",
            &format!(
                "{hyperlink_failures} hyperlink record(s) could not be read, use an unsupported link type, or exceed the {MAX_XLS_HYPERLINKS}-entry limit; some link targets are not in the package."
            ),
        ));
    }
    let limits_message = if biff.is_some() {
        "Legacy XLS conversion keeps cell values, formulas, merged cells, comments, cell display formats, images, chart data, and hyperlinks."
    } else {
        "Legacy XLS conversion keeps cell values and formulas. Charts, images, comments, merged cells, cell display formats, and hyperlinks are not extracted."
    };
    converted
        .warnings
        .push(warning("LEGACY_XLS_LIMITS", limits_message));
    converted.summary.insert(
        0,
        format!(
            "Workbook: {} sheets, date system {date_system}.",
            names.len()
        ),
    );

    Ok(converted)
}

struct BiffMetadata {
    sheets: Vec<BiffSheetMeta>,
    images: Vec<BiffImage>,
    image_failures: usize,
    charts: Vec<BiffChart>,
    chart_failures: usize,
    hyperlink_failures: usize,
}

struct BiffChart {
    sheet: String,
    chart_type: String,
    title: Option<String>,
    series: Vec<BiffSeries>,
}

struct BiffSeries {
    name_ref: Option<String>,
    category_ref: Option<String>,
    value_ref: Option<String>,
    category_range: Option<ChartRange>,
    value_range: Option<ChartRange>,
}

#[derive(Clone)]
struct ChartRange {
    sheet: String,
    row_first: u32,
    row_last: u32,
    col_first: u32,
    col_last: u32,
}

struct BoundSheet {
    position: u32,
    name: String,
}

struct Xti {
    supbook: u16,
    sheet_first: u16,
}

#[derive(Default)]
struct FormulaContent {
    reference: Option<ChartRange>,
    literal: Option<String>,
}

#[derive(Default)]
struct AiEntry {
    rt: u8,
    content: FormulaContent,
    cached: Option<String>,
}

#[derive(Default)]
struct SeriesBuilder {
    depth: usize,
    ais: HashMap<u8, AiEntry>,
    last_ai: Option<u8>,
    has_link: bool,
    has_parent: bool,
}

impl SeriesBuilder {
    fn into_series(self) -> Option<BiffSeries> {
        if !self.has_link || self.has_parent {
            return None;
        }
        let name = self.ais.get(&0);
        let values = self.ais.get(&1);
        let categories = self.ais.get(&2);
        let name_ref = name.and_then(|entry| match entry.rt {
            2 => entry.content.reference.as_ref().map(format_chart_ref),
            1 => entry
                .content
                .literal
                .clone()
                .or_else(|| entry.cached.clone()),
            _ => entry.cached.clone(),
        });
        let value_range = values.and_then(|entry| {
            (entry.rt == 2)
                .then(|| entry.content.reference.clone())
                .flatten()
        });
        let value_ref = value_range.as_ref().map(format_chart_ref);
        let category_range = categories.and_then(|entry| {
            (entry.rt == 2)
                .then(|| entry.content.reference.clone())
                .flatten()
        });
        let category_ref = category_range.as_ref().map(format_chart_ref);
        if name_ref.is_none() && value_ref.is_none() && category_ref.is_none() {
            return None;
        }
        Some(BiffSeries {
            name_ref,
            category_ref,
            value_ref,
            category_range,
            value_range,
        })
    }
}

struct BiffImage {
    extension: &'static str,
    bytes: Vec<u8>,
}

struct BiffSheetMeta {
    name: String,
    merged: Vec<String>,
    comments: Vec<BiffComment>,
    formats: HashMap<(u16, u16), String>,
    hyperlinks: Vec<BiffHyperlink>,
}

struct BiffHyperlink {
    row_first: u16,
    row_last: u16,
    col_first: u16,
    col_last: u16,
    target: String,
    internal: bool,
}

struct BiffComment {
    row: u16,
    col: u16,
    author: String,
    text: String,
}

struct TxoTail {
    remaining: usize,
    high_byte: Option<bool>,
    text: String,
}

/// Parse merged cell ranges, cell comments, and cell formats from BIFF records.
fn parse_biff_metadata(bytes: &[u8]) -> Option<BiffMetadata> {
    let stream = cfb_stream(bytes, &["Workbook", "Book"])?;
    let records = read_biff_records(&stream);
    let mut images = Vec::new();
    let mut image_failures = 0usize;
    collect_drawing_images(&records, &mut images, &mut image_failures);
    let boundsheets = parse_boundsheets(&records);
    if boundsheets.is_empty() {
        return None;
    }
    let first_sheet = boundsheets
        .iter()
        .map(|sheet| sheet.position)
        .min()
        .unwrap_or(u32::MAX);
    let mut custom_formats: HashMap<u16, String> = HashMap::new();
    let mut xf_formats: Vec<u16> = Vec::new();
    for (position, id, payload) in &records {
        if *position as u32 >= first_sheet {
            break;
        }
        match *id {
            0x041E => {
                if let Some((format_id, code)) = parse_format_record(payload) {
                    custom_formats.insert(format_id, code);
                }
            }
            0x00E0 => {
                if let Some(format_id) = read_u16(payload, 2) {
                    xf_formats.push(format_id);
                }
            }
            _ => {}
        }
    }
    let format_for_xf = |xf: u16| -> Option<String> {
        let id = *xf_formats.get(xf as usize)?;
        let code = custom_formats
            .get(&id)
            .cloned()
            .unwrap_or_else(|| builtin_format(id as u32).to_string());
        if code.is_empty() || code.eq_ignore_ascii_case("general") || code == "@" {
            None
        } else {
            Some(code)
        }
    };
    let xtis = parse_extern_sheets(&records, first_sheet);
    let supbooks = parse_supbooks(&records, first_sheet);
    let (charts, chart_failures) = collect_charts(&records, &boundsheets, &xtis, &supbooks);
    let mut hyperlink_failures = 0usize;
    let mut sheets = Vec::new();
    for sheet in &boundsheets {
        let start_pos = sheet.position;
        let name = sheet.name.clone();
        let Some(start) = records
            .iter()
            .position(|(position, _, _)| *position as u32 == start_pos)
        else {
            continue;
        };
        let mut merged = Vec::new();
        let mut comments = Vec::new();
        let mut hyperlinks = Vec::new();
        let mut formats: HashMap<(u16, u16), String> = HashMap::new();
        let mut pending_comments: VecDeque<String> = VecDeque::new();
        let mut txo: Option<TxoTail> = None;
        let mut index = start;
        if records[index].1 == 0x0809 {
            index += 1;
        }
        let mut depth = 1usize;
        while index < records.len() {
            let (_, id, payload) = records[index];
            if id == 0x0809 {
                depth += 1;
                index += 1;
                continue;
            }
            if id == 0x000A {
                if depth == 1 {
                    break;
                }
                depth -= 1;
                index += 1;
                continue;
            }
            if depth > 1 {
                index += 1;
                continue;
            }
            match id {
                0x01B8 => {
                    let mut joined = payload.to_vec();
                    let mut next = index + 1;
                    while next < records.len() && records[next].1 == 0x003C {
                        joined.extend_from_slice(records[next].2);
                        next += 1;
                    }
                    match parse_hlink(&joined) {
                        Some(link) => hyperlinks.push(link),
                        None => hyperlink_failures += 1,
                    }
                    index = next - 1;
                }
                0x00E5 => merged.extend(parse_merged_cells(payload)),
                0x0203 | 0x027E | 0x0006 => {
                    if payload.len() >= 6 {
                        let row = read_u16(payload, 0).unwrap_or(0);
                        let col = read_u16(payload, 2).unwrap_or(0);
                        let xf = read_u16(payload, 4).unwrap_or(0);
                        if let Some(code) = format_for_xf(xf) {
                            formats.insert((row, col), code);
                        }
                    }
                }
                0x00BD => {
                    if payload.len() >= 6 {
                        let row = read_u16(payload, 0).unwrap_or(0);
                        let col_first = read_u16(payload, 2).unwrap_or(0);
                        let count = (payload.len() - 6) / 6;
                        for index in 0..count {
                            let offset = 4 + index * 6;
                            let Some(xf) = read_u16(payload, offset) else {
                                break;
                            };
                            let col = col_first.saturating_add(index as u16);
                            if let Some(code) = format_for_xf(xf) {
                                formats.insert((row, col), code);
                            }
                        }
                    }
                }
                0x01B6 => {
                    txo = read_u16(payload, 10).and_then(|cch| {
                        (cch > 0).then(|| TxoTail {
                            remaining: cch as usize,
                            high_byte: None,
                            text: String::new(),
                        })
                    });
                }
                0x003C => {
                    if let Some(mut state) = txo.take() {
                        let high_byte = match state.high_byte {
                            Some(value) => value,
                            None => {
                                let flags = payload.first().copied().unwrap_or(0);
                                let value = flags & 0x01 != 0;
                                state.high_byte = Some(value);
                                value
                            }
                        };
                        let width = if high_byte { 2 } else { 1 };
                        let available = payload.len().saturating_sub(1) / width;
                        let take = state.remaining.min(available);
                        state.text.push_str(&decode_biff_chars(
                            &payload[1..],
                            0,
                            take,
                            high_byte,
                        ));
                        state.remaining -= take;
                        if state.remaining == 0 {
                            pending_comments.push_back(state.text);
                        } else {
                            state.high_byte = None;
                            txo = Some(state);
                        }
                    }
                }
                0x001C => {
                    if payload.len() >= 11 {
                        let row = read_u16(payload, 0).unwrap_or(0);
                        let col = read_u16(payload, 2).unwrap_or(0);
                        let author_len = read_u16(payload, 8).unwrap_or(0) as usize;
                        let high_byte = payload[10] & 0x01 != 0;
                        let author = decode_biff_chars(payload, 11, author_len, high_byte);
                        let text = pending_comments.pop_front().unwrap_or_default();
                        if !text.trim().is_empty() {
                            comments.push(BiffComment {
                                row,
                                col,
                                author,
                                text,
                            });
                        }
                    }
                }
                _ => {}
            }
            index += 1;
        }
        sheets.push(BiffSheetMeta {
            name,
            merged,
            comments,
            formats,
            hyperlinks,
        });
    }
    Some(BiffMetadata {
        sheets,
        images,
        image_failures,
        charts,
        chart_failures,
        hyperlink_failures,
    })
}

/// Collect PNG and JPEG images from the workbook drawing group and sheet
/// drawing records, joining BIFF continuation records first.
fn collect_drawing_images(
    records: &[(usize, u16, &[u8])],
    images: &mut Vec<BiffImage>,
    failures: &mut usize,
) {
    let mut index = 0usize;
    while index < records.len() {
        let (_, id, payload) = records[index];
        if id == 0x00EB || id == 0x00EC {
            let mut drawing = payload.to_vec();
            let mut next = index + 1;
            while next < records.len()
                && matches!(records[next].1, 0x00EB | 0x00EC | 0x003C)
            {
                drawing.extend_from_slice(records[next].2);
                next += 1;
            }
            collect_escher_blips(&drawing, images, failures);
            index = next;
        } else {
            index += 1;
        }
    }
}

fn collect_escher_blips(data: &[u8], images: &mut Vec<BiffImage>, failures: &mut usize) {
    let mut offset = 0usize;
    while offset + 8 <= data.len() {
        let Some(version_instance) = read_u16(data, offset) else {
            break;
        };
        let Some(record_type) = read_u16(data, offset + 2) else {
            break;
        };
        let Some(length) = read_u32(data, offset + 4) else {
            break;
        };
        let start = offset + 8;
        let Some(end) = start
            .checked_add(length as usize)
            .filter(|end| *end <= data.len())
        else {
            break;
        };
        let payload = &data[start..end];
        if (0xF018..=0xF117).contains(&record_type) {
            match parse_blip(payload) {
                Some(image) => {
                    if !images.iter().any(|existing| existing.bytes == image.bytes) {
                        images.push(image);
                    }
                }
                None => *failures += 1,
            }
        } else if record_type == 0xF007 {
            // OfficeArtBSE: 36-byte header, an optional name, then the BLIP record.
            if let Some(name_length) = payload.get(33).copied().map(usize::from)
                && let Some(rest) = payload.get(36 + name_length..)
            {
                collect_escher_blips(rest, images, failures);
            }
        } else if version_instance & 0x000F == 0x000F {
            collect_escher_blips(payload, images, failures);
        }
        offset = end;
    }
}

fn parse_blip(payload: &[u8]) -> Option<BiffImage> {
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
    const PNG_END: &[u8] = &[0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82];
    const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF];
    if payload.is_empty() || payload.len() > MAX_XLS_IMAGE_BYTES {
        return None;
    }
    let window = &payload[..payload.len().min(64)];
    if let Some(position) = window.windows(PNG.len()).position(|bytes| bytes == PNG) {
        let bytes = &payload[position..];
        return bytes.ends_with(PNG_END).then(|| BiffImage {
            extension: "png",
            bytes: bytes.to_vec(),
        });
    }
    if let Some(position) = window.windows(JPEG.len()).position(|bytes| bytes == JPEG) {
        let bytes = &payload[position..];
        return bytes.ends_with(&[0xFF, 0xD9]).then(|| BiffImage {
            extension: "jpg",
            bytes: bytes.to_vec(),
        });
    }
    None
}

fn read_biff_records(stream: &[u8]) -> Vec<(usize, u16, &[u8])> {
    let mut records = Vec::new();
    let mut offset = 0usize;
    while offset + 4 <= stream.len() {
        let id = u16::from_le_bytes([stream[offset], stream[offset + 1]]);
        let length = u16::from_le_bytes([stream[offset + 2], stream[offset + 3]]) as usize;
        let start = offset + 4;
        let Some(end) = start.checked_add(length) else {
            break;
        };
        let Some(payload) = stream.get(start..end) else {
            break;
        };
        records.push((offset, id, payload));
        offset = end;
    }
    records
}

fn parse_boundsheets(records: &[(usize, u16, &[u8])]) -> Vec<BoundSheet> {
    let mut sheets = Vec::new();
    for (_, id, payload) in records {
        if *id != 0x0085 || payload.len() < 8 {
            continue;
        }
        let Some(position) = read_u32(payload, 0) else {
            continue;
        };
        let length = payload[6] as usize;
        let high_byte = payload[7] & 0x01 != 0;
        let name = decode_biff_chars(payload, 8, length, high_byte);
        if !name.is_empty() {
            sheets.push(BoundSheet { position, name });
        }
    }
    sheets
}

/// Read a FORMAT record: a format id and the format code string. BIFF8 uses
/// a Unicode string; older BIFF uses a byte string.
fn parse_format_record(payload: &[u8]) -> Option<(u16, String)> {
    let format_id = read_u16(payload, 0)?;
    if payload.len() >= 5 {
        let count = read_u16(payload, 2)? as usize;
        let high_byte = payload[4] & 0x01 != 0;
        let expected = 5usize.checked_add(count.checked_mul(if high_byte { 2 } else { 1 })?)?;
        if payload.len() >= expected {
            let code = decode_biff_chars(payload, 5, count, high_byte);
            if !code.is_empty() {
                return Some((format_id, code));
            }
        }
    }
    let count = *payload.get(2)? as usize;
    let code = decode_biff_chars(payload, 3, count, false);
    (!code.is_empty()).then_some((format_id, code))
}

/// Parse one BIFF8 HLINK record. Returns URL, mailto, UNC, and internal
/// workbook-cell targets; other monikers (for example local files) are not
/// supported and return `None`.
fn parse_hlink(data: &[u8]) -> Option<BiffHyperlink> {
    if data.len() < 32 {
        return None;
    }
    let row_first = read_u16(data, 0)?;
    let row_last = read_u16(data, 2)?;
    let col_first = read_u16(data, 4)?;
    let col_last = read_u16(data, 6)?;
    if row_last < row_first || col_last < col_first || col_last > 255 {
        return None;
    }
    if data.get(8..24)? != STD_LINK_CLSID {
        return None;
    }
    if read_u32(data, 24)? != 2 {
        return None;
    }
    let flags = read_u32(data, 28)?;
    let mut pos = 32usize;
    if flags & HLINK_LABEL != 0 {
        read_hlink_string(data, &mut pos)?;
    }
    if flags & HLINK_TARGET_FRAME != 0 {
        read_hlink_string(data, &mut pos)?;
    }
    let mut url: Option<String> = None;
    if flags & HLINK_URL != 0 {
        if flags & HLINK_UNC_PATH != 0 {
            let value = read_hlink_string(data, &mut pos)?.trim().to_string();
            if !value.is_empty() {
                url = Some(value);
            }
        } else {
            if data.get(pos..pos + 16)? != URL_MONIKER_CLSID {
                return None;
            }
            pos += 16;
            let size = read_u32(data, pos)? as usize;
            pos += 4;
            let available = data.len().saturating_sub(pos);
            let take = size.min(available);
            let value = decode_utf16le_until_nul(data, pos, take).trim().to_string();
            pos += take;
            if !value.is_empty() {
                url = Some(value);
            }
        }
    }
    let mut location: Option<String> = None;
    if flags & HLINK_PLACE != 0 {
        let value = read_hlink_string(data, &mut pos)?.trim().to_string();
        if !value.is_empty() {
            location = Some(value);
        }
    }
    let (target, internal) = match (url, location) {
        (Some(url), Some(location)) => (format!("{url}#{location}"), false),
        (Some(url), None) => (url, false),
        (None, Some(location)) => (location, true),
        (None, None) => return None,
    };
    Some(BiffHyperlink {
        row_first,
        row_last,
        col_first,
        col_last,
        target,
        internal,
    })
}

fn read_hlink_string(data: &[u8], pos: &mut usize) -> Option<String> {
    let count = read_u32(data, *pos)? as usize;
    *pos = (*pos).checked_add(4)?;
    let byte_len = count.checked_mul(2)?;
    let end = pos.checked_add(byte_len)?;
    let slice = data.get(*pos..end)?;
    let mut units = Vec::with_capacity(count.min(4096));
    for pair in slice.chunks_exact(2) {
        units.push(u16::from_le_bytes([pair[0], pair[1]]));
    }
    *pos = end;
    Some(
        String::from_utf16_lossy(&units)
            .trim_end_matches('\0')
            .to_string(),
    )
}

fn decode_utf16le_until_nul(data: &[u8], offset: usize, byte_len: usize) -> String {
    let end = offset.saturating_add(byte_len).min(data.len());
    let slice = data.get(offset..end).unwrap_or_default();
    let mut units = Vec::with_capacity(slice.len() / 2);
    for pair in slice.chunks_exact(2) {
        let value = u16::from_le_bytes([pair[0], pair[1]]);
        if value == 0 {
            break;
        }
        units.push(value);
    }
    String::from_utf16_lossy(&units)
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

fn parse_merged_cells(payload: &[u8]) -> Vec<String> {
    let Some(count) = read_u16(payload, 0) else {
        return Vec::new();
    };
    let mut merged = Vec::new();
    for index in 0..(count as usize).min(10_000) {
        let offset = 2 + index * 8;
        let (Some(row_first), Some(row_last), Some(col_first), Some(col_last)) = (
            read_u16(payload, offset),
            read_u16(payload, offset + 2),
            read_u16(payload, offset + 4),
            read_u16(payload, offset + 6),
        ) else {
            break;
        };
        if row_last < row_first || col_last < col_first {
            continue;
        }
        merged.push(format!(
            "{}:{}",
            cell_label(row_first as u32, col_first as u32),
            cell_label(row_last as u32, col_last as u32)
        ));
    }
    merged
}

fn read_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn decode_biff_chars(bytes: &[u8], offset: usize, count: usize, high_byte: bool) -> String {
    if high_byte {
        let mut units = Vec::with_capacity(count.min(4096));
        for index in 0..count {
            let Some(value) = read_u16(bytes, offset + index * 2) else {
                break;
            };
            units.push(value);
        }
        char::decode_utf16(units)
            .map(|value| value.unwrap_or('\u{FFFD}'))
            .collect()
    } else {
        let end = offset.saturating_add(count).min(bytes.len());
        bytes
            .get(offset..end)
            .unwrap_or_default()
            .iter()
            .map(|byte| char::from(*byte))
            .collect()
    }
}

fn parse_extern_sheets(records: &[(usize, u16, &[u8])], first_sheet: u32) -> Vec<Xti> {
    let mut xtis = Vec::new();
    for (position, id, payload) in records {
        if *position as u32 >= first_sheet {
            break;
        }
        if *id != 0x0017 {
            continue;
        }
        let count = read_u16(payload, 0).unwrap_or(0) as usize;
        for index in 0..count.min(10_000) {
            let offset = 2 + index * 6;
            let (Some(supbook), Some(sheet_first)) =
                (read_u16(payload, offset), read_u16(payload, offset + 2))
            else {
                break;
            };
            xtis.push(Xti {
                supbook,
                sheet_first,
            });
        }
    }
    xtis
}

fn parse_supbooks(records: &[(usize, u16, &[u8])], first_sheet: u32) -> Vec<u16> {
    records
        .iter()
        .take_while(|(position, _, _)| (*position as u32) < first_sheet)
        .filter(|(_, id, payload)| *id == 0x01AE && payload.len() >= 4)
        .filter_map(|(_, _, payload)| read_u16(payload, 2))
        .collect()
}

fn collect_charts(
    records: &[(usize, u16, &[u8])],
    boundsheets: &[BoundSheet],
    xtis: &[Xti],
    supbooks: &[u16],
) -> (Vec<BiffChart>, usize) {
    let mut charts = Vec::new();
    let mut failures = 0usize;
    let mut index = 0usize;
    while index < records.len() {
        let (offset, id, payload) = records[index];
        if id != 0x0809 || read_u16(payload, 2) != Some(0x0020) {
            index += 1;
            continue;
        }
        let start = index + 1;
        let mut depth = 1usize;
        let mut end = records.len();
        let mut scan = start;
        while scan < records.len() {
            match records[scan].1 {
                0x0809 => depth += 1,
                0x000A => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        end = scan;
                        break;
                    }
                }
                _ => {}
            }
            scan += 1;
        }
        let host_sheet = boundsheets
            .iter()
            .filter(|sheet| sheet.position as usize <= offset)
            .max_by_key(|sheet| sheet.position)
            .map(|sheet| sheet.name.clone())
            .unwrap_or_else(|| "Chart".to_string());
        match parse_chart_substream(&records[start..end], &host_sheet, xtis, boundsheets, supbooks)
        {
            Some(chart) => charts.push(chart),
            None => failures += 1,
        }
        index = end.saturating_add(1);
    }
    (charts, failures)
}

fn parse_chart_substream(
    records: &[(usize, u16, &[u8])],
    host_sheet: &str,
    xtis: &[Xti],
    boundsheets: &[BoundSheet],
    supbooks: &[u16],
) -> Option<BiffChart> {
    let mut chart_type = String::new();
    let mut title: Option<String> = None;
    let mut pending_label_text: Option<String> = None;
    let mut series_items: Vec<BiffSeries> = Vec::new();
    let mut current: Option<SeriesBuilder> = None;
    for &(_, id, payload) in records {
        match id {
            0x1003 => current = Some(SeriesBuilder::default()),
            0x1033 => {
                if let Some(builder) = current.as_mut() {
                    builder.depth += 1;
                }
            }
            0x1034 => {
                let finished = match current.as_mut() {
                    Some(builder) => {
                        if builder.depth > 0 {
                            builder.depth -= 1;
                        }
                        builder.depth == 0
                    }
                    None => false,
                };
                if finished
                    && let Some(builder) = current.take()
                    && let Some(item) = builder.into_series()
                {
                    series_items.push(item);
                }
            }
            0x1051 => {
                if let Some(builder) = current.as_mut()
                    && let Some((ai_id, rt, formula)) = parse_brai(payload)
                {
                    let content = parse_chart_formula(
                        formula,
                        host_sheet,
                        xtis,
                        boundsheets,
                        supbooks,
                    );
                    builder.ais.insert(ai_id, AiEntry { rt, content, cached: None });
                    builder.last_ai = Some(ai_id);
                }
            }
            0x100D => {
                let text = parse_series_text(payload);
                if let Some(builder) = current.as_mut() {
                    if let Some(ai_id) = builder.last_ai
                        && let Some(entry) = builder.ais.get_mut(&ai_id)
                        && entry.cached.is_none()
                        && !text.is_empty()
                    {
                        entry.cached = Some(text);
                    }
                } else if !text.is_empty() {
                    pending_label_text = Some(text);
                }
            }
            0x1027 => {
                if current.is_none()
                    && read_u16(payload, 0) == Some(1)
                    && title.is_none()
                    && let Some(text) = pending_label_text.take()
                {
                    title = Some(text);
                }
            }
            0x1045 => {
                if let Some(builder) = current.as_mut() {
                    builder.has_link = true;
                }
            }
            0x104A => {
                if let Some(builder) = current.as_mut() {
                    builder.has_parent = true;
                }
            }
            0x1017 | 0x1018 | 0x1019 | 0x101A | 0x101B | 0x103E | 0x103F | 0x1040 | 0x1061 => {
                if chart_type.is_empty() {
                    chart_type = chart_type_name(id, payload).to_string();
                }
            }
            _ => {}
        }
    }
    if let Some(builder) = current.take()
        && let Some(item) = builder.into_series()
    {
        series_items.push(item);
    }
    if chart_type.is_empty() && series_items.is_empty() && title.is_none() {
        return None;
    }
    Some(BiffChart {
        sheet: host_sheet.to_string(),
        chart_type,
        title,
        series: series_items,
    })
}

fn chart_type_name(id: u16, payload: &[u8]) -> &'static str {
    match id {
        0x1017 => "bar",
        0x1018 => "line",
        0x1019 => {
            if read_u16(payload, 2).is_some_and(|donut| donut > 0) {
                "doughnut"
            } else {
                "pie"
            }
        }
        0x101A => "area",
        0x101B => {
            if read_u16(payload, 4).is_some_and(|flags| flags & 0x0001 != 0) {
                "bubble"
            } else {
                "scatter"
            }
        }
        0x103E | 0x1040 => "radar",
        0x103F => "surface",
        0x1061 => "pie",
        _ => "",
    }
}

fn parse_brai(payload: &[u8]) -> Option<(u8, u8, &[u8])> {
    if payload.len() < 8 {
        return None;
    }
    let id = payload[0];
    let rt = payload[1];
    let cce = read_u16(payload, 6)? as usize;
    let rgce = payload.get(8..8usize.checked_add(cce)?)?;
    Some((id, rt, rgce))
}

fn parse_series_text(payload: &[u8]) -> String {
    if payload.len() < 4 {
        return String::new();
    }
    let count = payload[2] as usize;
    let high_byte = payload[3] & 0x01 != 0;
    decode_biff_chars(payload, 4, count, high_byte)
}

fn parse_chart_formula(
    formula: &[u8],
    host_sheet: &str,
    xtis: &[Xti],
    boundsheets: &[BoundSheet],
    supbooks: &[u16],
) -> FormulaContent {
    let mut content = FormulaContent::default();
    let mut index = 0usize;
    while index < formula.len() {
        let code = base_ptg(formula[index]);
        match code {
            0x10 | 0x15 | 0x16 => index += 1,
            0x17 => {
                let (Some(count), Some(flags)) = (
                    formula.get(index + 1).copied(),
                    formula.get(index + 2).copied(),
                ) else {
                    break;
                };
                let high_byte = flags & 0x01 != 0;
                let width = if high_byte { 2 } else { 1 };
                let start = index + 3;
                let Some(length) = (count as usize).checked_mul(width) else {
                    break;
                };
                let Some(end) = start
                    .checked_add(length)
                    .filter(|end| *end <= formula.len())
                else {
                    break;
                };
                content.literal = Some(decode_biff_chars(
                    formula,
                    start,
                    count as usize,
                    high_byte,
                ));
                index = end;
            }
            0x1C => index += 2,
            0x1D => {
                if let Some(value) = formula.get(index + 1) {
                    content.literal = Some(if *value != 0 { "TRUE" } else { "FALSE" }.to_string());
                }
                index += 2;
            }
            0x1E => {
                if let Some(value) = read_u16(formula, index + 1) {
                    content.literal = Some(value.to_string());
                }
                index += 3;
            }
            0x1F => {
                if let Some(slice) = formula.get(index + 1..index + 9)
                    && let Ok(bytes) = <[u8; 8]>::try_from(slice)
                {
                    let value = f64::from_le_bytes(bytes);
                    if value.is_finite() {
                        content.literal = Some(float_text(value));
                    }
                }
                index += 9;
            }
            0x24 => {
                if let (Some(row), Some(col)) =
                    (read_u16(formula, index + 1), read_u16(formula, index + 3))
                {
                    let col = col & 0x3fff;
                    set_chart_reference(
                        &mut content,
                        host_sheet.to_string(),
                        row as u32,
                        row as u32,
                        col as u32,
                        col as u32,
                    );
                }
                index += 5;
            }
            0x25 => {
                if let (Some(row_first), Some(row_last), Some(col_first), Some(col_last)) = (
                    read_u16(formula, index + 1),
                    read_u16(formula, index + 3),
                    read_u16(formula, index + 5),
                    read_u16(formula, index + 7),
                ) {
                    set_chart_reference(
                        &mut content,
                        host_sheet.to_string(),
                        row_first as u32,
                        row_last as u32,
                        (col_first & 0x3fff) as u32,
                        (col_last & 0x3fff) as u32,
                    );
                }
                index += 9;
            }
            0x2A => index += 5,
            0x2B => index += 9,
            0x39 => index += 7,
            0x3A => {
                if let (Some(xti), Some(row), Some(col)) = (
                    read_u16(formula, index + 1),
                    read_u16(formula, index + 3),
                    read_u16(formula, index + 5),
                ) && let Some(sheet) = xti_sheet(xti, xtis, boundsheets, supbooks)
                {
                    let col = col & 0x3fff;
                    set_chart_reference(
                        &mut content,
                        sheet,
                        row as u32,
                        row as u32,
                        col as u32,
                        col as u32,
                    );
                }
                index += 7;
            }
            0x3B => {
                if let (
                    Some(xti),
                    Some(row_first),
                    Some(row_last),
                    Some(col_first),
                    Some(col_last),
                ) = (
                    read_u16(formula, index + 1),
                    read_u16(formula, index + 3),
                    read_u16(formula, index + 5),
                    read_u16(formula, index + 7),
                    read_u16(formula, index + 9),
                ) && let Some(sheet) = xti_sheet(xti, xtis, boundsheets, supbooks)
                {
                    set_chart_reference(
                        &mut content,
                        sheet,
                        row_first as u32,
                        row_last as u32,
                        (col_first & 0x3fff) as u32,
                        (col_last & 0x3fff) as u32,
                    );
                }
                index += 11;
            }
            0x3C => index += 7,
            0x3D => index += 11,
            _ => break,
        }
    }
    content
}

fn base_ptg(code: u8) -> u8 {
    if (0x40..=0x5d).contains(&code) {
        code - 0x20
    } else if (0x60..=0x7d).contains(&code) {
        code - 0x40
    } else {
        code
    }
}

fn set_chart_reference(
    content: &mut FormulaContent,
    sheet: String,
    row_first: u32,
    row_last: u32,
    col_first: u32,
    col_last: u32,
) {
    if content.reference.is_some() {
        return;
    }
    let (row_first, row_last) = if row_first <= row_last {
        (row_first, row_last)
    } else {
        (row_last, row_first)
    };
    let (col_first, col_last) = if col_first <= col_last {
        (col_first, col_last)
    } else {
        (col_last, col_first)
    };
    content.reference = Some(ChartRange {
        sheet,
        row_first,
        row_last,
        col_first,
        col_last,
    });
}

fn xti_sheet(
    xti: u16,
    xtis: &[Xti],
    boundsheets: &[BoundSheet],
    supbooks: &[u16],
) -> Option<String> {
    let entry = xtis.get(xti as usize)?;
    if let Some(internal) = supbooks.iter().position(|code| *code == 0x0401)
        && entry.supbook as usize != internal
    {
        return None;
    }
    let sheet = boundsheets.get(entry.sheet_first as usize)?;
    Some(sheet.name.clone())
}

fn format_chart_ref(range: &ChartRange) -> String {
    let sheet = chart_sheet_name(&range.sheet);
    if range.row_first == range.row_last && range.col_first == range.col_last {
        format!(
            "{sheet}!{}",
            absolute_cell_label(range.row_first, range.col_first)
        )
    } else {
        format!(
            "{sheet}!{}:{}",
            absolute_cell_label(range.row_first, range.col_first),
            absolute_cell_label(range.row_last, range.col_last)
        )
    }
}

fn absolute_cell_label(row: u32, column: u32) -> String {
    let label = cell_label(row, column);
    let split = label
        .find(|ch: char| ch.is_ascii_digit())
        .unwrap_or(label.len());
    format!("${}${}", &label[..split], &label[split..])
}

fn chart_sheet_name(name: &str) -> String {
    let simple = !name.is_empty()
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '.');
    if simple {
        name.to_string()
    } else {
        format!("'{}'", name.replace('\'', "''"))
    }
}

fn chart_range_values(
    range: &ChartRange,
    sheets: &HashMap<String, Vec<Vec<String>>>,
    truncated: &mut bool,
) -> Vec<String> {
    let Some(rows) = sheets.get(&range.sheet) else {
        return Vec::new();
    };
    let mut values = Vec::new();
    for row in range.row_first..=range.row_last {
        for col in range.col_first..=range.col_last {
            if values.len() >= MAX_CACHED_POINTS {
                *truncated = true;
                return values;
            }
            let value = rows
                .get(row as usize)
                .and_then(|line| line.get(col as usize))
                .cloned()
                .unwrap_or_default();
            values.push(value);
        }
    }
    values
}

fn push_json(
    files: &mut Vec<OutputFile>,
    path: &str,
    value: &Value,
) -> Result<(), ConvertError> {
    let mut bytes = serde_json::to_vec_pretty(value)
        .map_err(|error| invalid_xls(&format!("could not build {path}: {error}")))?;
    bytes.push(b'\n');
    files.push(OutputFile {
        path: path.to_string(),
        bytes,
    });
    Ok(())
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

/// Apply a BIFF cell format to a numeric cell. Dates from calamine and
/// non-numeric cells keep their normal text.
fn formatted_cell_text(data: &Data, format: &str, date1904: bool) -> (String, bool) {
    let raw = match data {
        Data::Int(value) => value.to_string(),
        Data::Float(value) => float_text(*value),
        _ => return (cell_text(data), true),
    };
    display_number(&raw, format, date1904)
}

fn cell_text(data: &Data) -> String {
    match data {
        Data::Empty => String::new(),
        Data::Int(value) => value.to_string(),
        Data::Float(value) => float_text(*value),
        Data::String(value) => value.clone(),
        Data::Bool(value) => {
            if *value {
                "TRUE".to_string()
            } else {
                "FALSE".to_string()
            }
        }
        Data::DateTime(value) => {
            let (year, month, day, hour, minute, second, milli) = value.to_ymd_hms_milli();
            if hour == 0 && minute == 0 && second == 0 && milli == 0 {
                format!("{year:04}-{month:02}-{day:02}")
            } else if milli == 0 {
                format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")
            } else {
                format!(
                    "{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}.{milli:03}"
                )
            }
        }
        Data::DateTimeIso(value) | Data::DurationIso(value) => value.clone(),
        Data::Error(value) => value.to_string(),
    }
}

fn cell_kind(data: &Data) -> &'static str {
    match data {
        Data::Empty => "empty",
        Data::Int(_) => "int",
        Data::Float(_) => "float",
        Data::String(_) => "string",
        Data::Bool(_) => "bool",
        Data::DateTime(_) => "datetime",
        Data::DateTimeIso(_) => "datetime_iso",
        Data::DurationIso(_) => "duration_iso",
        Data::Error(_) => "error",
    }
}

fn float_text(value: f64) -> String {
    if value == 0.0 {
        return "0".to_string();
    }
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{value:.0}")
    } else {
        value.to_string()
    }
}

fn cell_label(row: u32, column: u32) -> String {
    let mut letters = String::new();
    let mut number = column + 1;
    while number > 0 {
        let remainder = (number - 1) % 26;
        letters.push(char::from(b'A' + remainder as u8));
        number = (number - 1) / 26;
    }
    format!(
        "{}{}",
        letters.chars().rev().collect::<String>(),
        row + 1
    )
}

fn invalid_xls(message: &str) -> ConvertError {
    ConvertError::InvalidXls {
        message: message.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_column_letters() {
        assert_eq!(cell_label(0, 0), "A1");
        assert_eq!(cell_label(2, 1), "B3");
        assert_eq!(cell_label(9, 26), "AA10");
    }

    #[test]
    fn keeps_integral_floats_without_a_decimal() {
        assert_eq!(float_text(2501.0), "2501");
        assert_eq!(float_text(1250.5), "1250.5");
        assert_eq!(float_text(0.0), "0");
    }
}
