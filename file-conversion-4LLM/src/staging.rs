use std::fs;
use std::path::{Path, PathBuf};

use crate::error::ConvertError;

const MAX_NAME_ATTEMPTS: usize = 999;
const MAX_STAGING_ATTEMPTS: usize = 100;

/// Write one package in a hidden staging folder, then publish it with a
/// rename. Drop removes the staging folder unless `publish` succeeded.
pub(crate) struct PackageDraft {
    staging: PathBuf,
    destination: PathBuf,
    published: bool,
}

impl PackageDraft {
    pub(crate) fn create(
        output_dir: &Path,
        source_stem: &str,
        task_id: &str,
    ) -> Result<Self, ConvertError> {
        let destination = unique_destination(output_dir, source_stem, task_id);

        let mut staging = None;
        for attempt in 0..MAX_STAGING_ATTEMPTS {
            let candidate = output_dir.join(format!(
                ".ai-context-tmp-{task_id}-{}-{attempt}",
                std::process::id()
            ));
            match fs::create_dir(&candidate) {
                Ok(()) => {
                    staging = Some(candidate);
                    break;
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(ConvertError::io(&candidate, error)),
            }
        }

        let staging = staging.ok_or(ConvertError::OutputBusy)?;
        Ok(Self {
            staging,
            destination,
            published: false,
        })
    }

    pub(crate) fn write(&self, relative: &str, bytes: &[u8]) -> Result<(), ConvertError> {
        let path = self.staging.join(relative);
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|error| ConvertError::io(parent, error))?;
        }
        fs::write(&path, bytes).map_err(|error| ConvertError::io(&path, error))
    }

    pub(crate) fn publish(mut self) -> Result<PathBuf, ConvertError> {
        match fs::rename(&self.staging, &self.destination) {
            Ok(()) => {
                self.published = true;
                Ok(self.destination.clone())
            }
            Err(error) => {
                if self.destination.exists() {
                    Err(ConvertError::OutputExists {
                        path: self.destination.display().to_string(),
                    })
                } else {
                    Err(ConvertError::io(&self.staging, error))
                }
            }
        }
    }
}

impl Drop for PackageDraft {
    fn drop(&mut self) {
        if !self.published {
            let _ = fs::remove_dir_all(&self.staging);
        }
    }
}

fn unique_destination(output_dir: &Path, source_stem: &str, task_id: &str) -> PathBuf {
    let base = format!("{}__{task_id}", sanitize_stem(source_stem));
    let first = output_dir.join(&base);
    if !first.exists() {
        return first;
    }
    for attempt in 2..=MAX_NAME_ATTEMPTS {
        let candidate = output_dir.join(format!("{base}-{attempt}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    output_dir.join(format!(
        "{base}-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or_default()
    ))
}

/// Names Windows reserves for devices. They cannot be used as a file or
/// folder name, even when an extension follows.
const WINDOWS_RESERVED_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "COM1", "COM2", "COM3", "COM4",
    "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5",
    "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Replace Windows-reserved characters, trim dots/spaces at both ends, and
/// prefix device names such as `CON` or `LPT1`.
pub(crate) fn sanitize_stem(stem: &str) -> String {
    let mut cleaned = String::with_capacity(stem.len());
    for character in stem.chars() {
        if character.is_control() || matches!(character, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
            cleaned.push('_');
        } else {
            cleaned.push(character);
        }
    }
    let trimmed = cleaned.trim_matches(|character: char| character == '.' || character == ' ');
    if trimmed.is_empty() {
        return "file".to_string();
    }
    if is_windows_reserved(trimmed) {
        return format!("_{trimmed}");
    }
    trimmed.to_string()
}

/// Check the part before the first dot, because `CON.txt` is reserved too.
fn is_windows_reserved(name: &str) -> bool {
    let base = name.split('.').next().unwrap_or(name);
    let upper = base.to_ascii_uppercase();
    WINDOWS_RESERVED_NAMES.contains(&upper.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_reserved_characters() {
        assert_eq!(sanitize_stem("a:b*c?"), "a_b_c_");
        assert_eq!(sanitize_stem("..."), "file");
        assert_eq!(sanitize_stem(" laporan "), "laporan");
        assert_eq!(sanitize_stem("数据 2026"), "数据 2026");
    }

    #[test]
    fn prefixes_windows_device_names() {
        assert_eq!(sanitize_stem("CON"), "_CON");
        assert_eq!(sanitize_stem("nul.csv"), "_nul.csv");
        assert_eq!(sanitize_stem("lpt9"), "_lpt9");
        assert_eq!(sanitize_stem("Com1"), "_Com1");
        assert_eq!(sanitize_stem("console"), "console");
        assert_eq!(sanitize_stem("COM10"), "COM10");
    }
}
