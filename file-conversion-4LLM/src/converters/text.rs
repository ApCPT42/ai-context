use crate::converters::{Converted, OutputFile, artifact};
use crate::detector::Format;
use crate::error::ConvertError;

/// Render decoded text as `content.md`.
///
/// TXT and Markdown are passthrough in stage 2. Later stages add structure for
/// tables, headings, and metadata without changing this entry point.
pub(crate) fn convert(_format: Format, text: &str) -> Result<Converted, ConvertError> {
    Ok(Converted {
        files: vec![OutputFile {
            path: "content.md".to_string(),
            bytes: text.as_bytes().to_vec(),
        }],
        artifacts: vec![artifact("content", "content.md")],
        warnings: Vec::new(),
        summary: vec![format!("Text: {} lines.", text.lines().count())],
    })
}
