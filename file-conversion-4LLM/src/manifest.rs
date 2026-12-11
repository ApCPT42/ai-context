use serde::{Deserialize, Serialize};

/// Version of the manifest schema written by this crate.
pub const SCHEMA_VERSION: u32 = 1;

/// Conversion mode selected by the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Fast,
    #[default]
    Smart,
    Complete,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fast => "fast",
            Self::Smart => "smart",
            Self::Complete => "complete",
        }
    }
}

/// Language of the installed Windows OCR pack used for scanned PDF pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum OcrLanguage {
    #[default]
    Id,
    En,
}

impl OcrLanguage {
    /// Both languages that the app can use.
    pub const ALL: [Self; 2] = [Self::Id, Self::En];

    /// English name used in package warnings.
    pub fn label(self) -> &'static str {
        match self {
            Self::Id => "Indonesian",
            Self::En => "English",
        }
    }

    /// Accept a language code or a full tag such as `id-ID` or `en-US`.
    pub fn from_code(value: &str) -> Option<Self> {
        let prefix = value.trim().split(['-', '_']).next()?.to_ascii_lowercase();
        match prefix.as_str() {
            "id" => Some(Self::Id),
            "en" => Some(Self::En),
            _ => None,
        }
    }

    /// Windows OCR language tags for this language, in preferred order.
    pub fn tags(self) -> &'static [&'static str] {
        match self {
            Self::Id => &["id-ID"],
            Self::En => &[
                "en-US", "en-GB", "en-AU", "en-CA", "en-IN", "en-NZ", "en-ZA",
            ],
        }
    }
}

/// One Windows OCR language pack found on this machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcrPack {
    pub language: OcrLanguage,
    /// Installed Windows language tag, such as `en-US`.
    pub tag: String,
}

/// Final state of one package.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Success,
    Partial,
    Failed,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Partial => "partial",
            Self::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceInfo {
    pub name: String,
    pub format: String,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineInfo {
    pub name: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artifact {
    pub kind: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Warning {
    pub code: String,
    pub message: String,
}

/// `manifest.json` for one output package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub schema_version: u32,
    pub task_id: String,
    pub source: SourceInfo,
    pub status: Status,
    pub mode: Mode,
    pub engines: Vec<EngineInfo>,
    pub artifacts: Vec<Artifact>,
    pub warnings: Vec<Warning>,
    pub elapsed_ms: u64,
}

/// Lowercase SHA-256 hex digest.
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};

    let digest = Sha256::digest(bytes);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_matches_known_value() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn enum_names_are_lowercase_in_json() {
        assert_eq!(serde_json::to_string(&Mode::Smart).unwrap(), "\"smart\"");
        assert_eq!(serde_json::to_string(&OcrLanguage::En).unwrap(), "\"en\"");
        assert_eq!(
            serde_json::to_string(&Status::Partial).unwrap(),
            "\"partial\""
        );
    }

    #[test]
    fn ocr_language_codes_are_parsed() {
        assert_eq!(OcrLanguage::from_code("id-ID"), Some(OcrLanguage::Id));
        assert_eq!(OcrLanguage::from_code("en-GB"), Some(OcrLanguage::En));
        assert_eq!(OcrLanguage::from_code("fr-FR"), None);
        assert_eq!(OcrLanguage::default(), OcrLanguage::Id);
        assert_eq!(OcrLanguage::ALL, [OcrLanguage::Id, OcrLanguage::En]);
    }
}
