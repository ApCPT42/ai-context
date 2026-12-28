use std::path::Path;

/// Errors that stop one conversion.
#[derive(Debug, thiserror::Error)]
pub enum ConvertError {
    #[error("source file does not exist: {path}")]
    SourceNotFound { path: String },

    #[error("source path is not a file: {path}")]
    SourceNotFile { path: String },

    #[error(
        "unsupported file type '.{extension}': supported types are .txt, .md, .markdown, .sql, .csv, .json, .xml, .html, .htm, .pdf, .doc, .docx, .pptx, .xlsx, .xls, .rtf, .odt, .png, .jpg, .gif, .bmp, .tif, .tiff, and .webp"
    )]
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

    #[error("XLSX could not be read: {message}")]
    InvalidXlsx { message: String },

    #[error("XLS could not be read: {message}")]
    InvalidXls { message: String },

    #[error("DOCX could not be read: {message}")]
    InvalidDocx { message: String },

    #[error("DOC could not be read: {message}")]
    InvalidDoc { message: String },

    #[error("legacy DOC engine is not available: {message}")]
    DocEngineMissing { message: String },

    #[error("legacy DOC conversion timed out after {seconds} seconds; the file was not converted")]
    DocEngineTimeout { seconds: u64 },

    #[error("PPTX could not be read: {message}")]
    InvalidPptx { message: String },

    #[error("PDF could not be read: {message}")]
    InvalidPdf { message: String },

    #[error("PDF engine is not available: {message}")]
    PdfEngineMissing { message: String },

    #[error("image could not be read: {message}")]
    InvalidImage { message: String },

    #[error(
        "image is too large ({width}x{height}); the limit is {limit} pixels and {max_side} pixels per side"
    )]
    ImageTooLarge {
        width: u32,
        height: u32,
        limit: u64,
        max_side: u32,
    },

    #[error(
        "{format} file is protected by a password and cannot be converted; open the file in its app, remove the password, save it again, and retry"
    )]
    PasswordProtected { format: String },

    #[error("RTF could not be read: {message}")]
    InvalidRtf { message: String },

    #[error("ODT could not be read: {message}")]
    InvalidOdt { message: String },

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
    /// Stable code for the IPC layer. It does not change when a message does.
    pub fn code(&self) -> &'static str {
        match self {
            Self::SourceNotFound { .. } => "source_not_found",
            Self::SourceNotFile { .. } => "source_not_file",
            Self::UnsupportedFormat { .. } => "unsupported_format",
            Self::BinaryInput { .. } => "binary_input",
            Self::TextEncoding { .. } => "text_encoding",
            Self::InvalidCsv { .. } => "invalid_csv",
            Self::InvalidJson { .. } => "invalid_json",
            Self::InvalidXml { .. } => "invalid_xml",
            Self::UnsafeXml { .. } => "unsafe_xml",
            Self::InvalidXlsx { .. } => "invalid_xlsx",
            Self::InvalidXls { .. } => "invalid_xls",
            Self::InvalidDocx { .. } => "invalid_docx",
            Self::InvalidDoc { .. } => "invalid_doc",
            Self::DocEngineMissing { .. } => "doc_engine_missing",
            Self::DocEngineTimeout { .. } => "doc_engine_timeout",
            Self::InvalidPptx { .. } => "invalid_pptx",
            Self::InvalidPdf { .. } => "invalid_pdf",
            Self::PdfEngineMissing { .. } => "pdf_engine_missing",
            Self::InvalidImage { .. } => "invalid_image",
            Self::ImageTooLarge { .. } => "image_too_large",
            Self::PasswordProtected { .. } => "password_protected",
            Self::InvalidRtf { .. } => "invalid_rtf",
            Self::InvalidOdt { .. } => "invalid_odt",
            Self::InputTooLarge { .. } => "input_too_large",
            Self::OutputNotDir { .. } => "output_not_dir",
            Self::OutputExists { .. } => "output_exists",
            Self::OutputBusy => "output_busy",
            Self::InvalidTaskId => "invalid_task_id",
            Self::SourceChanged { .. } => "source_changed",
            Self::Manifest { .. } => "manifest_error",
            Self::Io { .. } => "io_error",
        }
    }

    pub(crate) fn io(path: &Path, source: std::io::Error) -> Self {
        Self::Io {
            path: path.display().to_string(),
            source,
        }
    }
}
