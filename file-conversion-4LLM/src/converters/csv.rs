use crate::converters::{Converted, OutputFile, artifact, warning, write_csv};
use crate::error::ConvertError;
use crate::staging::sanitize_stem;

/// Validate CSV rows and write them back as normalized UTF-8 CSV.
///
/// Values are kept as text, so leading zeros, quotes, and embedded newlines
/// survive. Header rows are treated like any other row.
pub(crate) fn convert(source_stem: &str, text: &str) -> Result<Converted, ConvertError> {
    let mut reader = ::csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .from_reader(text.as_bytes());

    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut ragged = false;
    for record in reader.records() {
        let record = record.map_err(|error| ConvertError::InvalidCsv {
            message: error.to_string(),
        })?;
        if let Some(first) = rows.first()
            && record.len() != first.len()
        {
            ragged = true;
        }
        rows.push(record.iter().map(ToOwned::to_owned).collect());
    }

    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    let path = format!("tables/{}.csv", sanitize_stem(source_stem));
    let mut converted = Converted {
        files: vec![OutputFile {
            path: path.clone(),
            bytes: write_csv(&rows)?,
        }],
        artifacts: vec![artifact("table", &path)],
        warnings: Vec::new(),
        summary: vec![format!(
            "Table: {} rows, {} columns.",
            rows.len(),
            columns
        )],
    };

    if ragged {
        converted.warnings.push(warning(
            "RAGGED_ROWS",
            "CSV rows have different column counts; every row is kept as written.",
        ));
    }

    Ok(converted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_name_is_safe_for_windows_device_names() {
        let converted = convert("CON", "a\n1\n").unwrap();
        assert_eq!(converted.artifacts[0].path, "tables/_CON.csv");
    }

    #[test]
    fn table_name_keeps_spaces() {
        let converted = convert("laporan 2026", "a\n1\n").unwrap();
        assert_eq!(converted.artifacts[0].path, "tables/laporan 2026.csv");
    }
}
