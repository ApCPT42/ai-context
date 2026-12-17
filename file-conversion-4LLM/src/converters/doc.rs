use std::env;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::converters::{Converted, warning};
use crate::error::ConvertError;
use crate::manifest::OcrLanguage;

/// LibreOffice is not safe to run more than once against one user profile.
static ENGINE_LOCK: Mutex<()> = Mutex::new(());
/// Stop a stuck LibreOffice process after this limit.
const ENGINE_TIMEOUT: Duration = Duration::from_secs(120);
/// Wait this long for the DOCX file after the launcher has exited.
const OUTPUT_GRACE: Duration = Duration::from_secs(10);
/// Require the DOCX size to stay the same for this long before reading it.
const OUTPUT_STABLE: Duration = Duration::from_millis(300);

/// Convert one legacy DOC document by asking LibreOffice for a DOCX copy.
pub(crate) fn convert(source: &Path, ocr_language: OcrLanguage) -> Result<Converted, ConvertError> {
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
    let profile = work.path.join("profile");
    seed_profile(&profile)?;
    let profile_url = profile_url(&profile);

    let stdout_path = work.path.join("stdout.txt");
    let stderr_path = work.path.join("stderr.txt");
    let stdout = File::create(&stdout_path).map_err(|error| ConvertError::io(&stdout_path, error))?;
    let stderr = File::create(&stderr_path).map_err(|error| ConvertError::io(&stderr_path, error))?;

    let _guard = ENGINE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut child = Command::new(&engine)
        .arg(format!("-env:UserInstallation={profile_url}"))
        .args([
            "--headless",
            "--norestore",
            "--invisible",
            "--nodefault",
            "--nofirststartwizard",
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

    // On Windows the soffice.com launcher can exit before the real engine
    // writes the file. Wait for a stable DOCX instead of trusting the exit
    // status alone, and keep a per-conversion profile so another LibreOffice
    // window or job cannot block this conversion.
    let deadline = Instant::now() + ENGINE_TIMEOUT;
    let mut launcher_exited = false;
    let mut output_deadline: Option<Instant> = None;
    let mut candidate: Option<(PathBuf, u64, Instant)> = None;
    let docx_path = loop {
        if !launcher_exited {
            match child.try_wait() {
                Ok(Some(status)) if !status.success() => {
                    return Err(invalid(&format!(
                        "LibreOffice failed with status {}: {}",
                        status,
                        read_messages(&stdout_path, &stderr_path)
                    )));
                }
                Ok(Some(_)) => {
                    launcher_exited = true;
                    output_deadline = Some(Instant::now() + OUTPUT_GRACE);
                }
                Ok(None) => {}
                Err(error) => {
                    return Err(invalid(&format!("could not wait for LibreOffice: {error}")));
                }
            }
        }

        if let Some(path) = find_docx(&output_dir) {
            let len = fs::metadata(&path).map(|value| value.len()).unwrap_or(0);
            if len > 0 {
                let stable = matches!(
                    &candidate,
                    Some((previous, previous_len, since))
                        if previous == &path
                            && *previous_len == len
                            && since.elapsed() >= OUTPUT_STABLE
                );
                if stable {
                    break path;
                }
                let unchanged = matches!(
                    &candidate,
                    Some((previous, previous_len, _))
                        if previous == &path && *previous_len == len
                );
                if !unchanged {
                    candidate = Some((path, len, Instant::now()));
                }
            } else {
                candidate = None;
            }
        } else {
            candidate = None;
        }

        if let Some(limit) = output_deadline
            && Instant::now() >= limit
        {
            return Err(invalid(&format!(
                "LibreOffice did not write a DOCX file: {}",
                read_messages(&stdout_path, &stderr_path)
            )));
        }
        if Instant::now() >= deadline {
            terminate(&mut child);
            let _ = child.wait();
            return Err(ConvertError::DocEngineTimeout {
                seconds: ENGINE_TIMEOUT.as_secs(),
            });
        }
        thread::sleep(Duration::from_millis(100));
    };

    // The output is complete. Stop a headless engine that keeps running
    // after the conversion instead of leaving it in the background.
    let graceful_until = Instant::now() + Duration::from_millis(500);
    while Instant::now() < graceful_until {
        match child.try_wait() {
            Ok(Some(_)) => {
                launcher_exited = true;
                break;
            }
            Ok(None) => thread::sleep(Duration::from_millis(50)),
            Err(_) => break,
        }
    }
    if !launcher_exited && matches!(child.try_wait(), Ok(None)) {
        terminate(&mut child);
        let _ = child.wait();
    }

    let bytes = fs::read(&docx_path).map_err(|error| ConvertError::io(&docx_path, error))?;
    let mut converted = super::docx::convert(&bytes, ocr_language)?;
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

/// Settings for a private profile. Without these, a fresh profile starts an
/// online update check that can hold a headless conversion for minutes.
const PROFILE_SETTINGS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<oor:items xmlns:oor="http://openoffice.org/2001/registry" xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
<item oor:path="/org.openoffice.Office.Jobs/Jobs/org.openoffice.Office.Jobs:Job['UpdateCheck']/Arguments">
<prop oor:name="AutoCheckEnabled" oor:op="fuse" oor:type="xs:boolean"><value>false</value></prop>
</item>
<item oor:path="/org.openoffice.Office.Jobs/Jobs/org.openoffice.Office.Jobs:Job['UpdateCheck']/Arguments">
<prop oor:name="AutoDownloadEnabled" oor:op="fuse" oor:type="xs:boolean"><value>false</value></prop>
</item>
<item oor:path="/org.openoffice.Office.Update/Update">
<prop oor:name="Enabled" oor:op="fuse" oor:type="xs:boolean"><value>false</value></prop>
</item>
</oor:items>
"#;

fn seed_profile(profile: &Path) -> Result<(), ConvertError> {
    let user = profile.join("user");
    fs::create_dir_all(&user).map_err(|error| ConvertError::io(&user, error))?;
    let settings = user.join("registrymodifications.xcu");
    fs::write(&settings, PROFILE_SETTINGS).map_err(|error| ConvertError::io(&settings, error))?;
    Ok(())
}

/// Build a `file:///` URL for the private LibreOffice profile.
fn profile_url(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let mut url = if text.starts_with('/') {
        "file://".to_string()
    } else {
        "file:///".to_string()
    };
    for character in text.chars() {
        if character.is_ascii_alphanumeric()
            || matches!(character, '-' | '_' | '.' | '~' | '/' | ':')
        {
            url.push(character);
        } else {
            let mut buffer = [0u8; 4];
            for byte in character.encode_utf8(&mut buffer).as_bytes() {
                url.push_str(&format!("%{byte:02X}"));
            }
        }
    }
    url
}

#[cfg(test)]
#[allow(dead_code)]
enum WaitOutcome {
    Finished(std::process::ExitStatus),
    TimedOut,
}

#[cfg(test)]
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

    #[test]
    fn profile_url_encodes_spaces() {
        let path = if cfg!(windows) {
            Path::new(r"C:\Temp\AI Context\profile")
        } else {
            Path::new("/tmp/AI Context/profile")
        };
        let url = profile_url(path);
        assert!(url.starts_with("file:///"), "{url}");
        assert!(url.ends_with("/AI%20Context/profile"), "{url}");
    }
}
