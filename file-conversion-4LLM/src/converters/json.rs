use serde_json::Value;

use crate::converters::{Converted, OutputFile, artifact, write_csv};
use crate::error::ConvertError;
use crate::staging::sanitize_stem;

/// Keep the full JSON document in `metadata/data.json`. When the root is an
/// array of flat objects, also write a table with every key as a column.
pub(crate) fn convert(source_stem: &str, text: &str) -> Result<Converted, ConvertError> {
    let value: Value = serde_json::from_str(text).map_err(|error| ConvertError::InvalidJson {
        message: error.to_string(),
    })?;

    let mut pretty = serde_json::to_vec_pretty(&value).map_err(|error| ConvertError::InvalidJson {
        message: error.to_string(),
    })?;
    pretty.push(b'\n');

    let mut converted = Converted {
        files: vec![OutputFile {
            path: "metadata/data.json".to_string(),
            bytes: pretty,
        }],
        artifacts: vec![artifact("json", "metadata/data.json")],
        warnings: Vec::new(),
        summary: vec![json_summary(&value)],
    };

    if let Some(rows) = table_rows(&value) {
        let data_rows = rows.len() - 1;
        let columns = rows[0].len();
        let path = format!("tables/{}.csv", sanitize_stem(source_stem));
        converted.files.push(OutputFile {
            path: path.clone(),
            bytes: write_csv(&rows)?,
        });
        converted.artifacts.push(artifact("table", &path));
        converted
            .summary
            .push(format!("Table: {data_rows} rows, {columns} columns."));
    }

    Ok(converted)
}

fn json_summary(value: &Value) -> String {
    match value {
        Value::Object(_) => "JSON: object.".to_string(),
        Value::Array(items) => format!("JSON: array with {} items.", items.len()),
        Value::String(_) => "JSON: string.".to_string(),
        Value::Number(_) => "JSON: number.".to_string(),
        Value::Bool(_) => "JSON: boolean.".to_string(),
        Value::Null => "JSON: null.".to_string(),
    }
}

/// Return a header row plus data rows when the document is a flat table.
fn table_rows(value: &Value) -> Option<Vec<Vec<String>>> {
    let items = value.as_array()?;
    if items.is_empty() {
        return None;
    }

    let objects = items
        .iter()
        .map(Value::as_object)
        .collect::<Option<Vec<_>>>()?;

    let mut columns: Vec<String> = Vec::new();
    for object in &objects {
        for key in object.keys() {
            if !columns.iter().any(|column| column == key) {
                columns.push(key.clone());
            }
        }
    }
    if columns.is_empty() {
        return None;
    }

    if objects
        .iter()
        .any(|object| object.values().any(|value| matches!(value, Value::Array(_) | Value::Object(_))))
    {
        return None;
    }

    let mut rows = Vec::with_capacity(objects.len() + 1);
    rows.push(columns.clone());
    for object in objects {
        rows.push(
            columns
                .iter()
                .map(|column| object.get(column).map(scalar).unwrap_or_default())
                .collect(),
        );
    }
    Some(rows)
}

fn scalar(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(value) => value.to_string(),
        Value::Number(value) => value.to_string(),
        Value::String(value) => value.clone(),
        Value::Array(_) | Value::Object(_) => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn flat_array_becomes_a_table() {
        let rows = table_rows(&json!([
            {"id": "001", "umur": 30},
            {"id": "002", "kota": "Bandung"}
        ]))
        .unwrap();
        assert_eq!(rows[0], vec!["id", "umur", "kota"]);
        assert_eq!(rows[1], vec!["001", "30", ""]);
        assert_eq!(rows[2], vec!["002", "", "Bandung"]);
    }

    #[test]
    fn nested_values_are_not_forced_into_csv() {
        assert!(table_rows(&json!([{"user": {"id": 1}}])).is_none());
        assert!(table_rows(&json!({"user": {"id": 1}})).is_none());
        assert!(table_rows(&json!([1, 2, 3])).is_none());
    }
}
