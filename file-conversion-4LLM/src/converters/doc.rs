use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::converters::{Converted, warning};
use crate::error::ConvertError;

/// LibreOffice is not safe to run more than once against one user profile.
static ENGINE_LOCK: Mutex<()> = Mutex::new(());

/// Convert one legacy DOC document by asking LibreOffice for a DOCX copy.
pub(crate) fn convert(source: &Path) -> Result<Converted, ConvertError> {
    let engine = find_engine().ok_or_else(|| ConvertError::DocEngineMissing {
        message: "LibreOffice was not found. Install LibreOffice, or save the file as .docx first."
            .to_string(),
    })?;
    let source = std::path::absolute(source).map_err(|error| ConvertError::io(source, error))?;
    if !source.is_file() {
        return Err(ConvertError::SourceNotFile {
            path: source.display().to_string(),
        });
    }

    let work = WorkDir::new()?;
    let output_dir = work.path.join("out");
    fs::create_dir(&output_dir).map_err(|error| ConvertError::io(&output_dir, error))?;

    let _guard = ENGINE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let output = Command::new(&engine)
        .args([
            "--headless",
            "--norestore",
            "--invisible",
            "--nolockcheck",
            "--nologo",
        ])
        .arg("--convert-to")
        .arg("docx")
        .arg("--outdir")
        .arg(&output_dir)
        .arg(&source)
        .current_dir(&work.path)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| ConvertError::DocEngineMissing {
            message: format!(
                "could not start LibreOffice at {}: {error}",
                engine.display()
            ),
        })?;

    if !output.status.success() {
        return Err(invalid(&format!(
            "LibreOffice failed with status {}: {}",
            output.status,
            messages(&output.stdout, &output.stderr)
        )));
    }

    let docx_path = find_docx(&output_dir).ok_or_else(|| {
        invalid(&format!(
            "LibreOffice did not write a DOCX file: {}",
            messages(&output.stdout, &output.stderr)
        ))
    })?;
    let bytes = fs::read(&docx_path).map_err(|error| ConvertError::io(&docx_path, error))?;
    let mut converted = super::docx::convert(&bytes)?;
    converted.summary.insert(
        0,
        "Converted from legacy DOC with LibreOffice.".to_string(),
    );
    converted.warnings.push(warning(
        "LEGACY_DOC_LIMITS",
        "Legacy DOC is converted with LibreOffice first. Macros, form fields, tracked changes, and some layout may not be kept.",
    ));
    Ok(converted)
}

fn find_docx(dir: &Path) -> Option<PathBuf> {
    let mut names: Vec<PathBuf> = fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension.to_string_lossy().eq_ignore_ascii_case("docx"))
        })
        .collect();
    names.sort();
    names.into_iter().next()
}

fn messages(stdout: &[u8], stderr: &[u8]) -> String {
    let mut text = String::new();
    for part in [stdout, stderr] {
        let part = String::from_utf8_lossy(part);
        let part = part.trim();
        if !part.is_empty() {
            if !text.is_empty() {
                text.push_str("; ");
            }
            text.push_str(part);
        }
    }
    if text.is_empty() {
        text.push_str("no message from LibreOffice");
    }
    text.chars().take(400).collect()
}

fn invalid(message: &str) -> ConvertError {
    ConvertError::InvalidDoc {
        message: message.to_string(),
    }
}

/// Find the LibreOffice command. `SOFFICE_PATH` overrides the search.
fn find_engine() -> Option<PathBuf> {
    if let Some(path) = env::var_os("SOFFICE_PATH") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }

    #[cfg(windows)]
    {
        for key in ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"] {
            let Some(base) = env::var_os(key) else {
                continue;
            };
            for name in ["soffice.com", "soffice.exe"] {
                let path = Path::new(&base)
                    .join("LibreOffice")
                    .join("program")
                    .join(name);
                if path.is_file() {
                    return Some(path);
                }
            }
        }
        for base in [r"C:\Program Files", r"C:\Program Files (x86)"] {
            for name in ["soffice.com", "soffice.exe"] {
                let path = Path::new(base)
                    .join("LibreOffice")
                    .join("program")
                    .join(name);
                if path.is_file() {
                    return Some(path);
                }
            }
        }
        None
    }
    #[cfg(not(windows))]
    {
        Some(PathBuf::from("soffice"))
    }
}

struct WorkDir {
    path: PathBuf,
}

impl WorkDir {
    fn new() -> Result<Self, ConvertError> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!(
            "fc4llm-doc-{}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&path).map_err(|error| ConvertError::io(&path, error))?;
        Ok(Self { path })
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}
