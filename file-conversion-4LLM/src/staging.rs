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

/// Replace Windows-reserved characters and trim dots/spaces at both ends.
fn sanitize_stem(stem: &str) -> String {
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
        "file".to_string()
    } else {
        trimmed.to_string()
    }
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
}
