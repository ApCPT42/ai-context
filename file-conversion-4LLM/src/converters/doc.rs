use std::env;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::converters::{Converted, warning};
use crate::error::ConvertError;

/// LibreOffice is not safe to run more than once against one user profile.
static ENGINE_LOCK: Mutex<()> = Mutex::new(());
/// Stop a stuck LibreOffice process after this limit.
const ENGINE_TIMEOUT: Duration = Duration::from_secs(120);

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

    let stdout_path = work.path.join("stdout.txt");
    let stderr_path = work.path.join("stderr.txt");
    let stdout = File::create(&stdout_path).map_err(|error| ConvertError::io(&stdout_path, error))?;
    let stderr = File::create(&stderr_path).map_err(|error| ConvertError::io(&stderr_path, error))?;

    let _guard = ENGINE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut child = Command::new(&engine)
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
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr))
        .spawn()
        .map_err(|error| ConvertError::DocEngineMissing {
            message: format!(
                "could not start LibreOffice at {}: {error}",
                engine.display()
            ),
        })?;

    match wait_with_timeout(&mut child, ENGINE_TIMEOUT)
        .map_err(|error| invalid(&format!("could not wait for LibreOffice: {error}")))?
    {
        WaitOutcome::Finished(status) if status.success() => {}
        WaitOutcome::Finished(status) => {
            return Err(invalid(&format!(
                "LibreOffice failed with status {}: {}",
                status,
                read_messages(&stdout_path, &stderr_path)
            )));
        }
        WaitOutcome::TimedOut => {
            return Err(ConvertError::DocEngineTimeout {
                seconds: ENGINE_TIMEOUT.as_secs(),
            });
        }
    }

    let docx_path = find_docx(&output_dir).ok_or_else(|| {
        invalid(&format!(
            "LibreOffice did not write a DOCX file: {}",
            read_messages(&stdout_path, &stderr_path)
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

/// Check whether the LibreOffice engine is available on this machine.
pub(crate) fn engine_available() -> bool {
    find_engine().is_some()
}

enum WaitOutcome {
    Finished(ExitStatus),
    TimedOut,
}

fn wait_with_timeout(child: &mut Child, timeout: Duration) -> std::io::Result<WaitOutcome> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(WaitOutcome::Finished(status));
        }
        if Instant::now() >= deadline {
            terminate(child);
            let _ = child.wait();
            return Ok(WaitOutcome::TimedOut);
        }
        thread::sleep(Duration::from_millis(100));
    }
}

fn terminate(child: &mut Child) {
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .arg("/PID")
            .arg(child.id().to_string())
            .arg("/T")
            .arg("/F")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
}

fn read_messages(stdout: &Path, stderr: &Path) -> String {
    messages(
        &fs::read(stdout).unwrap_or_default(),
        &fs::read(stderr).unwrap_or_default(),
    )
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stops_a_hanging_engine() {
        let mut command = if cfg!(windows) {
            let mut command = Command::new("cmd");
            command.args(["/C", "ping -n 30 127.0.0.1 > nul"]);
            command
        } else {
            let mut command = Command::new("sh");
            command.args(["-c", "sleep 30"]);
            command
        };
        let mut child = command
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();

        let started = Instant::now();
        let outcome = wait_with_timeout(&mut child, Duration::from_millis(300)).unwrap();
        assert!(matches!(outcome, WaitOutcome::TimedOut));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn timeout_error_has_a_clear_message() {
        let error = ConvertError::DocEngineTimeout { seconds: 120 };
        assert_eq!(error.code(), "doc_engine_timeout");
        assert!(error.to_string().contains("120 seconds"), "{error}");
    }
}
