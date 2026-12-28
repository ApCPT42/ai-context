use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::converters;
use crate::detector::{Format, detect_file};
use crate::error::ConvertError;
use crate::manifest::{
    Artifact, EngineInfo, Manifest, Mode, OcrLanguage, SCHEMA_VERSION, SourceInfo, Status, Warning,
    sha256_hex,
};
use crate::staging::PackageDraft;

/// Largest input file accepted by the converter.
pub const MAX_INPUT_BYTES: u64 = 64 * 1024 * 1024;

/// One conversion job.
#[derive(Debug, Clone)]
pub struct ConvertRequest {
    pub source: PathBuf,
    pub output_dir: PathBuf,
    pub task_id: String,
    pub mode: Mode,
    pub ocr_language: OcrLanguage,
}

impl ConvertRequest {
    pub fn new(
        source: impl Into<PathBuf>,
        output_dir: impl Into<PathBuf>,
        task_id: impl Into<String>,
    ) -> Self {
        Self {
            source: source.into(),
            output_dir: output_dir.into(),
            task_id: task_id.into(),
            mode: Mode::default(),
            ocr_language: OcrLanguage::default(),
        }
    }

    pub fn with_mode(mut self, mode: Mode) -> Self {
        self.mode = mode;
        self
    }

    pub fn with_ocr_language(mut self, language: OcrLanguage) -> Self {
        self.ocr_language = language;
        self
    }
}

#[derive(Debug, Clone)]
pub struct ConversionOutcome {
    pub package_dir: PathBuf,
    pub manifest: Manifest,
}

/// Convert one text file into a package without touching the source.
pub fn convert(request: &ConvertRequest) -> Result<ConversionOutcome, ConvertError> {
    let started = Instant::now();
    validate_task_id(&request.task_id)?;

    let detection = detect_file(&request.source)?;
    let metadata = fs::metadata(&request.source)
        .map_err(|error| ConvertError::io(&request.source, error))?;
    if metadata.len() > MAX_INPUT_BYTES {
        return Err(ConvertError::InputTooLarge {
            size: metadata.len(),
            limit: MAX_INPUT_BYTES,
        });
    }

    let output_metadata = fs::metadata(&request.output_dir).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            ConvertError::OutputNotDir {
                path: request.output_dir.display().to_string(),
            }
        } else {
            ConvertError::io(&request.output_dir, error)
        }
    })?;
    if !output_metadata.is_dir() {
        return Err(ConvertError::OutputNotDir {
            path: request.output_dir.display().to_string(),
        });
    }

    let bytes =
        fs::read(&request.source).map_err(|error| ConvertError::io(&request.source, error))?;
    if bytes.len() as u64 > MAX_INPUT_BYTES {
        return Err(ConvertError::InputTooLarge {
            size: bytes.len() as u64,
            limit: MAX_INPUT_BYTES,
        });
    }
    let source_sha256 = sha256_hex(&bytes);

    let source_name = request
        .source
        .file_name()
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_else(|| request.source.display().to_string());
    let source_stem = request
        .source
        .file_stem()
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());

    crate::office_password::check(detection.format, &bytes)?;

    let converted = match detection.format {
        Format::Xlsx => converters::xlsx::convert(&source_stem, &bytes)?,
        Format::Xls => converters::xls::convert(&source_stem, &bytes)?,
        Format::Doc => converters::doc::convert(&request.source, request.ocr_language)?,
        Format::Docx => converters::docx::convert(&bytes, request.ocr_language)?,
        Format::Pptx => converters::pptx::convert(&bytes, request.ocr_language)?,
        Format::Pdf => converters::pdf::convert(&bytes, request.ocr_language)?,
        Format::Rtf => converters::rtf::convert(&bytes, request.ocr_language)?,
        Format::Odt => converters::odt::convert(&bytes, request.ocr_language)?,
        Format::Png
        | Format::Jpg
        | Format::Gif
        | Format::Bmp
        | Format::Tiff
        | Format::Webp => {
            converters::image::convert(&bytes, &detection.extension, request.ocr_language)?
        }
        Format::Txt
        | Format::Md
        | Format::Sql
        | Format::Csv
        | Format::Json
        | Format::Xml
        | Format::Html => {
            let text = crate::text::decode(&bytes, &request.source)?;
            let source_dir = request.source.parent().unwrap_or_else(|| Path::new("."));
            let source_dir = if source_dir.as_os_str().is_empty() {
                Path::new(".")
            } else {
                source_dir
            };
            let mut converted = converters::convert(
                detection.format,
                &source_stem,
                &text,
                Some(source_dir),
            )?;
            if text.is_empty() && !matches!(detection.format, Format::Json | Format::Xml) {
                converted.warnings.push(Warning {
                    code: "EMPTY_INPUT".to_string(),
                    message: "Source file is empty; the package has no content.".to_string(),
                });
            }
            converted
        }
    };
    let warnings = converted.warnings;
    let status = if warnings.is_empty() {
        Status::Success
    } else {
        Status::Partial
    };

    let draft = PackageDraft::create(&request.output_dir, &source_stem, &request.task_id)?;
    for file in &converted.files {
        draft.write(&file.path, &file.bytes)?;
    }

    let readme = render_readme(
        &source_name,
        detection.format,
        request.mode,
        status,
        &source_sha256,
        &warnings,
        &converted.artifacts,
        &converted.summary,
    );
    draft.write("README.md", readme.as_bytes())?;

    let manifest = Manifest {
        schema_version: SCHEMA_VERSION,
        task_id: request.task_id.clone(),
        source: SourceInfo {
            name: source_name,
            format: detection.format.as_str().to_string(),
            sha256: source_sha256.clone(),
        },
        status,
        mode: request.mode,
        engines: vec![EngineInfo {
            name: "file-conversion-4llm".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
        }],
        artifacts: converted.artifacts,
        warnings,
        elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
    };

    let mut manifest_json =
        serde_json::to_vec_pretty(&manifest).map_err(|error| ConvertError::Manifest {
            message: error.to_string(),
        })?;
    manifest_json.push(b'\n');
    draft.write("manifest.json", &manifest_json)?;

    // FC-04: the source must be byte-identical before the package is published.
    let after =
        fs::read(&request.source).map_err(|error| ConvertError::io(&request.source, error))?;
    if sha256_hex(&after) != source_sha256 {
        return Err(ConvertError::SourceChanged {
            path: request.source.display().to_string(),
        });
    }

    let package_dir = draft.publish()?;

    Ok(ConversionOutcome {
        package_dir,
        manifest,
    })
}

fn validate_task_id(task_id: &str) -> Result<(), ConvertError> {
    let valid = !task_id.is_empty()
        && task_id.len() <= 64
        && task_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
    if valid {
        Ok(())
    } else {
        Err(ConvertError::InvalidTaskId)
    }
}

/// Percent-encode a relative path so spaces and other reserved characters do
/// not break the Markdown link.
fn link_target(path: &str) -> String {
    let mut target = String::with_capacity(path.len());
    for byte in path.bytes() {
        let plain = byte.is_ascii_alphanumeric()
            || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/');
        if plain {
            target.push(char::from(byte));
        } else {
            target.push_str(&format!("%{byte:02X}"));
        }
    }
    target
}

fn render_readme(
    source_name: &str,
    format: Format,
    mode: Mode,
    status: Status,
    sha256: &str,
    warnings: &[Warning],
    artifacts: &[Artifact],
    summary: &[String],
) -> String {
    let mut readme = String::new();
    readme.push_str("# ");
    readme.push_str(source_name);
    readme.push_str("\n\nConverted locally by AI Context (File Conversion 4LLM).\n\n");
    readme.push_str(&format!("- Source: `{source_name}`\n"));
    readme.push_str(&format!("- Format: `{}`\n", format.as_str()));
    readme.push_str(&format!("- Mode: `{}`\n", mode.as_str()));
    readme.push_str(&format!("- Status: `{}`\n", status.as_str()));
    readme.push_str("- Manifest: [manifest.json](manifest.json)\n");

    if !summary.is_empty() {
        readme.push_str("\nSummary:\n");
        for line in summary {
            readme.push_str(&format!("- {line}\n"));
        }
    }

    readme.push_str("\nArtifacts:\n");
    for artifact in artifacts {
        readme.push_str(&format!(
            "- `{}`: [{}]({})\n",
            artifact.kind,
            artifact.path,
            link_target(&artifact.path)
        ));
    }
    readme.push_str(&format!("\nSource SHA-256: `{sha256}`\n"));

    if !warnings.is_empty() {
        readme.push_str("\nWarnings:\n");
        for warning in warnings {
            readme.push_str(&format!("- `{}`: {}\n", warning.code, warning.message));
        }
    }
    readme
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_id_allows_safe_ascii() {
        assert!(validate_task_id("task-1_A").is_ok());
        assert!(validate_task_id("_").is_ok());
    }

    #[test]
    fn task_id_rejects_path_and_empty_values() {
        assert!(matches!(
            validate_task_id("../evil"),
            Err(ConvertError::InvalidTaskId)
        ));
        assert!(matches!(
            validate_task_id(""),
            Err(ConvertError::InvalidTaskId)
        ));
        assert!(matches!(
            validate_task_id("spasi satu"),
            Err(ConvertError::InvalidTaskId)
        ));
    }

    #[test]
    fn readme_has_no_absolute_path() {
        let readme = render_readme(
            "catatan.txt",
            Format::Txt,
            Mode::Smart,
            Status::Success,
            "abc",
            &[],
            &[Artifact {
                kind: "content".to_string(),
                path: "content.md".to_string(),
            }],
            &["Text: 1 lines.".to_string()],
        );
        assert!(readme.contains("# catatan.txt"));
        assert!(readme.contains("[content.md](content.md)"));
        assert!(!readme.contains("C:\\"));
    }

    #[test]
    fn readme_links_encode_spaces() {
        let readme = render_readme(
            "penjualan 2026.csv",
            Format::Csv,
            Mode::Smart,
            Status::Success,
            "abc",
            &[],
            &[Artifact {
                kind: "table".to_string(),
                path: "tables/penjualan 2026.csv".to_string(),
            }],
            &[],
        );
        assert!(
            readme.contains("[tables/penjualan 2026.csv](tables/penjualan%202026.csv)"),
            "{readme}"
        );
    }
}
