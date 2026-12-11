use std::collections::BTreeSet;
use std::io::Cursor;

use calamine::{Data, Reader, Xls};
use serde_json::{Value, json};

use crate::converters::{Converted, OutputFile, artifact, warning, write_csv};
use crate::error::ConvertError;
use crate::staging::sanitize_stem;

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

    let date_system = if workbook.has_1904_epoch() {
        "1904"
    } else {
        "1900"
    };
    let mut converted = Converted::default();
    let mut used_tables = BTreeSet::new();
    let mut sheets: Vec<Value> = Vec::new();
    let mut formulas: Vec<Value> = Vec::new();
    let mut empty_sheets: Vec<String> = Vec::new();
    let mut formula_failures: Vec<String> = Vec::new();

    for (index, name) in names.iter().enumerate() {
        let range = workbook.worksheet_range(name).map_err(|error| {
            invalid_xls(&format!("worksheet '{name}' could not be read: {error}"))
        })?;
        let start = range.start().unwrap_or((0, 0));
        let mut rows: Vec<Vec<String>> = vec![Vec::new(); start.0 as usize];
        for row in range.rows() {
            let mut values: Vec<String> = vec![String::new(); start.1 as usize];
            values.extend(row.iter().map(cell_text));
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

    let workbook_json = json!({
        "schema_version": 1,
        "source_name": source_stem,
        "date_system": date_system,
        "sheet_count": names.len(),
        "sheets": sheets,
        "formula_count": formulas.len(),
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
    converted.warnings.push(warning(
        "LEGACY_XLS_LIMITS",
        "Legacy XLS conversion keeps cell values and formulas. Charts, images, comments, merged cells, and cell display formats are not extracted.",
    ));
    converted.summary.insert(
        0,
        format!(
            "Workbook: {} sheets, date system {date_system}.",
            names.len()
        ),
    );

    Ok(converted)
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
