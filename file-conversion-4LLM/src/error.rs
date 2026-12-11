use std::path::Path;

/// Errors that stop one conversion.
#[derive(Debug, thiserror::Error)]
pub enum ConvertError {
    #[error("source file does not exist: {path}")]
    SourceNotFound { path: String },

    #[error("source path is not a file: {path}")]
    SourceNotFile { path: String },

    #[error("unsupported file type '.{extension}': stage 1 supports .txt, .md, and .markdown")]
    UnsupportedFormat { extension: String },

    #[error("input looks like {kind}, not text: {path}")]
    BinaryInput { path: String, kind: String },

    #[error("text encoding is not supported (expected UTF-8 or UTF-16 with a byte-order mark): {path}")]
    TextEncoding { path: String },

    #[error("CSV could not be parsed: {message}")]
    InvalidCsv { message: String },

    #[error("JSON could not be parsed: {message}")]
    InvalidJson { message: String },

    #[error("XML could not be parsed: {message}")]
    InvalidXml { message: String },

    #[error("XML DOCTYPE is not allowed: {message}")]
    UnsafeXml { message: String },

    #[error("input is too large ({size} bytes); the limit is {limit} bytes")]
    InputTooLarge { size: u64, limit: u64 },

    #[error("output folder is not a directory: {path}")]
    OutputNotDir { path: String },

    #[error("output package already exists: {path}")]
    OutputExists { path: String },

    #[error("could not create a temporary folder in the output folder")]
    OutputBusy,

    #[error("task id is not valid; use 1-64 ASCII letters, digits, '-' or '_'")]
    InvalidTaskId,

    #[error("source file changed during conversion: {path}")]
    SourceChanged { path: String },

    #[error("could not build the manifest: {message}")]
    Manifest { message: String },

    #[error("I/O error at {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
}

impl ConvertError {
    pub(crate) fn io(path: &Path, source: std::io::Error) -> Self {
        Self::Io {
            path: path.display().to_string(),
            source,
        }
    }
}
