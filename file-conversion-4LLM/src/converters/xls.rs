use std::collections::{BTreeSet, HashMap, VecDeque};
use std::io::Cursor;

use calamine::{Data, Reader, Xls};
use serde_json::{Value, json};

use super::xlsx::{builtin_format, display_number};
use crate::converters::embedded::cfb_stream;
use crate::converters::{Converted, OutputFile, artifact, warning, write_csv};
use crate::error::ConvertError;
use crate::staging::sanitize_stem;

/// Largest image copied from the workbook.
const MAX_XLS_IMAGE_BYTES: usize = 16 * 1024 * 1024;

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
        "image_count": image_count,
        "images": image_entries,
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
    let limits_message = if biff.is_some() {
        "Legacy XLS conversion keeps cell values, formulas, merged cells, comments, cell display formats, and images. Charts are not extracted."
    } else {
        "Legacy XLS conversion keeps cell values and formulas. Charts, images, comments, merged cells, and cell display formats are not extracted."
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
        .map(|(position, _)| *position)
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
    let mut sheets = Vec::new();
    for (start_pos, name) in boundsheets {
        let Some(start) = records
            .iter()
            .position(|(position, _, _)| *position as u32 == start_pos)
        else {
            continue;
        };
        let mut merged = Vec::new();
        let mut comments = Vec::new();
        let mut formats: HashMap<(u16, u16), String> = HashMap::new();
        let mut pending_comments: VecDeque<String> = VecDeque::new();
        let mut txo: Option<TxoTail> = None;
        let mut index = start;
        if records[index].1 == 0x0809 {
            index += 1;
        }
        while index < records.len() {
            let (_, id, payload) = records[index];
            if id == 0x000A {
                break;
            }
            match id {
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
        });
    }
    Some(BiffMetadata {
        sheets,
        images,
        image_failures,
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

fn parse_boundsheets(records: &[(usize, u16, &[u8])]) -> Vec<(u32, String)> {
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
            sheets.push((position, name));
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
