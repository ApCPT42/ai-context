use crate::detector::Format;

/// Render decoded text as `content.md`.
///
/// Stage 1 is a passthrough for both formats. Later stages add structure for
/// tables, headings, and metadata without changing this entry point.
pub(crate) fn render(_format: Format, text: &str) -> String {
    text.to_owned()
}
