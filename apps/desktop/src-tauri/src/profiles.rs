//! Nonsecret Oracle connection profiles and their on-disk store.
//!
//! The profile file holds only connection details. The password lives in the
//! Windows Credential Manager under the profile ID, never in this file.

use std::{
    fs,
    path::PathBuf,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

use crate::{credentials, types::IpcError};

const FILE_VERSION: u32 = 1;
const MAX_PASSWORD_CHARS: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionProfile {
    pub id: String,
    pub name: String,
    pub driver: String,
    pub host: String,
    pub port: u16,
    /// `service_name` or `sid`.
    pub connect_type: String,
    pub service_name: String,
    pub sid: String,
    pub username: String,
    pub oracle_client_dir: String,
    /// True only after a successful connection test.
    #[serde(default)]
    pub verified: bool,
    /// Unix time in milliseconds of the last successful test.
    #[serde(default)]
    pub last_tested_at: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProfileInput {
    #[serde(default)]
    pub id: String,
    pub name: String,
    #[serde(default = "default_driver")]
    pub driver: String,
    pub host: String,
    pub port: u16,
    #[serde(default = "default_connect_type")]
    pub connect_type: String,
    #[serde(default)]
    pub service_name: String,
    #[serde(default)]
    pub sid: String,
    pub username: String,
    #[serde(default)]
    pub oracle_client_dir: String,
}

#[derive(Debug, Serialize)]
pub struct ConnectionTestResult {
    pub elapsed_ms: u64,
    pub message: String,
}

fn default_driver() -> String {
    "oracle".to_string()
}

fn default_connect_type() -> String {
    "service_name".to_string()
}

impl ProfileInput {
    pub fn validate(&self) -> Result<(), IpcError> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err(IpcError::new(
                "profile_name_missing",
                "Isi nama profil dulu.",
            ));
        }
        if name.chars().count() > 80 {
            return Err(IpcError::new(
                "profile_name_too_long",
                "Nama profil maksimal 80 karakter.",
            ));
        }
        if self.driver.trim().to_ascii_lowercase() != "oracle" {
            return Err(IpcError::new(
                "profile_driver_invalid",
                "Profil ini hanya mendukung driver Oracle.",
            ));
        }

        let host = self.host.trim();
        if host.is_empty() {
            return Err(IpcError::new(
                "profile_host_missing",
                "Isi host Oracle dulu.",
            ));
        }
        if host.chars().count() > 255 {
            return Err(IpcError::new(
                "profile_host_too_long",
                "Host Oracle maksimal 255 karakter.",
            ));
        }
        if self.port == 0 {
            return Err(IpcError::new(
                "profile_port_invalid",
                "Port Oracle harus antara 1 dan 65535.",
            ));
        }

        match self.connect_type.trim().to_ascii_lowercase().as_str() {
            "service_name" => {
                if self.service_name.trim().is_empty() {
                    return Err(IpcError::new(
                        "profile_service_name_missing",
                        "Isi service name Oracle dulu.",
                    ));
                }
            }
            "sid" => {
                if self.sid.trim().is_empty() {
                    return Err(IpcError::new(
                        "profile_sid_missing",
                        "Isi SID Oracle dulu.",
                    ));
                }
            }
            _ => {
                return Err(IpcError::new(
                    "profile_connect_type_invalid",
                    "Tipe koneksi harus service name atau SID.",
                ));
            }
        }

        if self.username.trim().is_empty() {
            return Err(IpcError::new(
                "profile_username_missing",
                "Isi username Oracle dulu.",
            ));
        }
        if self.username.trim().chars().count() > 128 {
            return Err(IpcError::new(
                "profile_username_too_long",
                "Username Oracle maksimal 128 karakter.",
            ));
        }

        let client_dir = self.oracle_client_dir.trim();
        if !client_dir.is_empty() {
            let path = PathBuf::from(client_dir);
            if !path.is_absolute() {
                return Err(IpcError::new(
                    "profile_client_dir_not_absolute",
                    "Folder Oracle Instant Client harus path absolut.",
                ));
            }
            if !path.is_dir() {
                return Err(IpcError::new(
                    "profile_client_dir_not_found",
                    "Folder Oracle Instant Client tidak ditemukan.",
                ));
            }
        }

        Ok(())
    }

    pub fn into_profile(self, id: String) -> ConnectionProfile {
        ConnectionProfile {
            id,
            name: self.name.trim().to_string(),
            driver: "oracle".to_string(),
            host: self.host.trim().to_string(),
            port: self.port,
            connect_type: self.connect_type.trim().to_ascii_lowercase(),
            service_name: self.service_name.trim().to_string(),
            sid: self.sid.trim().to_string(),
            username: self.username.trim().to_string(),
            oracle_client_dir: self.oracle_client_dir.trim().to_string(),
            verified: false,
            last_tested_at: None,
        }
    }
}

/// IPC view of a profile. The password itself never leaves the credential store.
#[derive(Serialize)]
pub struct ProfileView {
    #[serde(flatten)]
    pub profile: ConnectionProfile,
    pub has_password: bool,
}

impl ProfileView {
    fn from_profile(profile: ConnectionProfile) -> Self {
        let has_password = credentials::has_password(&profile.id);
        Self {
            profile,
            has_password,
        }
    }
}

impl ConnectionProfile {
    /// Fields that decide whether the saved connection test still applies.
    fn same_connection(&self, other: &Self) -> bool {
        self.driver == other.driver
            && self.host == other.host
            && self.port == other.port
            && self.connect_type == other.connect_type
            && self.service_name == other.service_name
            && self.sid == other.sid
            && self.username == other.username
            && self.oracle_client_dir == other.oracle_client_dir
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct ProfileFile {
    #[serde(default = "file_version")]
    version: u32,
    #[serde(default)]
    profiles: Vec<ConnectionProfile>,
}

fn file_version() -> u32 {
    FILE_VERSION
}

pub struct ProfileStore {
    path: PathBuf,
    profiles: Mutex<Vec<ConnectionProfile>>,
}

impl ProfileStore {
    pub fn load(path: PathBuf) -> Result<Self, IpcError> {
        let profiles = match fs::read_to_string(&path) {
            Ok(text) => {
                let file: ProfileFile = serde_json::from_str(&text).map_err(|_| {
                    IpcError::new(
                        "profiles_corrupt",
                        "File profil koneksi tidak dapat dibaca. Perbaiki atau hapus file tersebut.",
                    )
                })?;
                if file.version != FILE_VERSION {
                    return Err(IpcError::new(
                        "profiles_version_unsupported",
                        "Versi file profil koneksi tidak didukung.",
                    ));
                }
                file.profiles
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => {
                return Err(IpcError::new(
                    "profiles_unreadable",
                    format!("Gagal membaca file profil koneksi: {error}"),
                ));
            }
        };

        Ok(Self {
            path,
            profiles: Mutex::new(profiles),
        })
    }

    pub fn list(&self) -> Vec<ProfileView> {
        self.profiles
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
            .into_iter()
            .map(ProfileView::from_profile)
            .collect()
    }

    pub fn get(&self, id: &str) -> Option<ConnectionProfile> {
        self.profiles
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .iter()
            .find(|profile| profile.id == id)
            .cloned()
    }

    fn upsert(&self, profile: ConnectionProfile) -> Result<(), IpcError> {
        let mut profiles = self
            .profiles
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Some(existing) = profiles.iter_mut().find(|item| item.id == profile.id) {
            *existing = profile;
        } else {
            profiles.push(profile);
        }
        self.persist(&profiles)
    }

    fn remove(&self, id: &str) -> Result<(), IpcError> {
        let mut profiles = self
            .profiles
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let before = profiles.len();
        profiles.retain(|profile| profile.id != id);
        if profiles.len() == before {
            return Err(IpcError::new(
                "profile_not_found",
                "Profil koneksi tidak ditemukan.",
            ));
        }
        self.persist(&profiles)
    }

    pub fn mark_tested(
        &self,
        id: &str,
        verified: bool,
    ) -> Result<Option<ConnectionProfile>, IpcError> {
        let mut profiles = self
            .profiles
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let Some(profile) = profiles.iter_mut().find(|profile| profile.id == id) else {
            return Ok(None);
        };
        profile.verified = verified;
        profile.last_tested_at = verified.then(now_ms);
        let updated = profile.clone();
        self.persist(&profiles)?;
        Ok(Some(updated))
    }

    fn persist(&self, profiles: &[ConnectionProfile]) -> Result<(), IpcError> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|error| {
                IpcError::new(
                    "profiles_write_failed",
                    format!("Gagal membuat folder profil: {error}"),
                )
            })?;
        }

        let file = ProfileFile {
            version: FILE_VERSION,
            profiles: profiles.to_vec(),
        };
        let text = serde_json::to_string_pretty(&file).map_err(|error| {
            IpcError::new(
                "profiles_write_failed",
                format!("Gagal menyusun file profil: {error}"),
            )
        })?;
        let temporary = self.path.with_extension("json.tmp");
        fs::write(&temporary, text).map_err(|error| {
            IpcError::new(
                "profiles_write_failed",
                format!("Gagal menulis file profil: {error}"),
            )
        })?;

        fs::rename(&temporary, &self.path).map_err(|error| {
            IpcError::new(
                "profiles_write_failed",
                format!("Gagal menyimpan file profil: {error}"),
            )
        })?;

        Ok(())
    }
}

pub fn save_profile(
    store: &ProfileStore,
    input: ProfileInput,
    password: Option<String>,
) -> Result<ProfileView, IpcError> {
    input.validate()?;

    let requested_id = input.id.trim().to_string();
    let existing = if requested_id.is_empty() {
        None
    } else {
        Some(store.get(&requested_id).ok_or_else(|| {
            IpcError::new("profile_not_found", "Profil koneksi tidak ditemukan.")
        })?)
    };

    let id = existing
        .as_ref()
        .map(|profile| profile.id.clone())
        .unwrap_or_else(next_profile_id);
    let mut profile = input.into_profile(id);

    let password = password.unwrap_or_default();
    if !password.is_empty() {
        if password.chars().count() > MAX_PASSWORD_CHARS {
            return Err(IpcError::new(
                "password_too_long",
                "Password Oracle terlalu panjang.",
            ));
        }
        credentials::store_password(&profile.id, &password)?;
    }

    let connection_changed = existing
        .as_ref()
        .map_or(true, |old| !old.same_connection(&profile));
    let password_changed = !password.is_empty();
    if connection_changed || password_changed || existing.is_none() {
        profile.verified = false;
        profile.last_tested_at = None;
    } else if let Some(old) = existing {
        profile.verified = old.verified;
        profile.last_tested_at = old.last_tested_at;
    }
    store.upsert(profile.clone())?;
    Ok(ProfileView::from_profile(profile))
}

pub fn delete_profile(store: &ProfileStore, id: &str) -> Result<(), IpcError> {
    let id = id.trim();
    if id.is_empty() {
        return Err(IpcError::new(
            "profile_not_found",
            "Profil koneksi tidak ditemukan.",
        ));
    }
    store
        .get(id)
        .ok_or_else(|| IpcError::new("profile_not_found", "Profil koneksi tidak ditemukan."))?;
    credentials::delete_password(id)?;
    store.remove(id)
}

/// JSON sent to the worker. The password travels on stdin only.
pub fn worker_database(profile: &ConnectionProfile, password: &str) -> serde_json::Value {
    serde_json::json!({
        "driver": "oracle",
        "host": profile.host,
        "port": profile.port,
        "connect_type": profile.connect_type,
        "service_name": profile.service_name,
        "sid": profile.sid,
        "username": profile.username,
        "password": password,
        "client_dir": profile.oracle_client_dir,
    })
}

fn next_profile_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("profile-{nanos}-{counter}")
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store(label: &str) -> ProfileStore {
        let path = std::env::temp_dir().join(format!(
            "ai-context-profiles-{label}-{}-{}",
            std::process::id(),
            now_ms()
        ));
        ProfileStore::load(path.join("profiles.json")).expect("store dibuat")
    }

    fn cleanup(store: &ProfileStore) {
        if let Some(parent) = store.path.parent() {
            let _ = fs::remove_dir_all(parent);
        }
    }

    fn input(name: &str) -> ProfileInput {
        ProfileInput {
            id: String::new(),
            name: name.to_string(),
            driver: "oracle".to_string(),
            host: "127.0.0.1".to_string(),
            port: 1521,
            connect_type: "service_name".to_string(),
            service_name: "XE".to_string(),
            sid: String::new(),
            username: "demo".to_string(),
            oracle_client_dir: String::new(),
        }
    }

    #[test]
    fn profile_file_keeps_test_status_and_has_no_password() {
        let store = temp_store("roundtrip");
        let saved = save_profile(&store, input("Demo"), None).expect("profil disimpan");
        assert!(!saved.profile.verified);
        assert!(!saved.has_password);

        let tested = store
            .mark_tested(&saved.profile.id, true)
            .expect("status ditulis")
            .expect("profil ada");
        assert!(tested.verified);
        assert!(tested.last_tested_at.is_some());

        let text = fs::read_to_string(&store.path).expect("file profil ada");
        assert!(!text.contains("\"password\""));
        assert!(!text.contains("\"has_password\""));
        assert!(text.contains("\"verified\": true"));

        let reloaded = ProfileStore::load(store.path.clone()).expect("file dibaca ulang");
        let again = reloaded.get(&saved.profile.id).expect("profil ada");
        assert!(again.verified);
        assert_eq!(again.name, "Demo");

        cleanup(&store);
    }

    #[test]
    fn saved_profile_json_has_no_secret_fields() {
        let _guard = crate::credentials::test_lock();
        let store = temp_store("json");
        let saved = save_profile(&store, input("Demo JSON"), Some("rahasia-json".to_string()))
            .expect("profil disimpan");

        let text = fs::read_to_string(&store.path).expect("file profil ada");
        let value: serde_json::Value = serde_json::from_str(&text).expect("JSON valid");
        let profile = &value["profiles"][0];
        assert_eq!(profile["name"], "Demo JSON");
        assert_eq!(profile["host"], "127.0.0.1");
        assert_eq!(profile["port"], 1521);
        assert_eq!(profile["verified"], false);
        assert!(profile.get("password").is_none());
        assert!(profile.get("has_password").is_none());
        assert!(!text.contains("rahasia-json"));

        credentials::delete_password(&saved.profile.id).expect("password uji dihapus");
        cleanup(&store);
    }

    #[test]
    fn connection_change_resets_verified_but_name_change_keeps_it() {
        let store = temp_store("reset");
        let saved = save_profile(&store, input("Demo"), None).expect("profil disimpan");
        store
            .mark_tested(&saved.profile.id, true)
            .expect("status ditulis");
        let id = saved.profile.id.clone();

        let mut renamed = input("Demo baru");
        renamed.id = id.clone();
        let saved = save_profile(&store, renamed, None).expect("nama diubah");
        assert!(saved.profile.verified, "nama tidak mengubah koneksi");

        let mut moved = input("Demo baru");
        moved.id = id;
        moved.host = "127.0.0.2".to_string();
        let saved = save_profile(&store, moved, None).expect("host diubah");
        assert!(!saved.profile.verified, "host baru harus diuji ulang");
        assert!(saved.profile.last_tested_at.is_none());

        cleanup(&store);
    }

    #[test]
    fn failed_test_clears_verified_status() {
        let store = temp_store("failed");
        let saved = save_profile(&store, input("Demo"), None).expect("profil disimpan");
        store
            .mark_tested(&saved.profile.id, true)
            .expect("status ditulis");

        let cleared = store
            .mark_tested(&saved.profile.id, false)
            .expect("status ditulis")
            .expect("profil ada");
        assert!(!cleared.verified);
        assert!(cleared.last_tested_at.is_none());
        assert!(store
            .mark_tested("profil-hilang", true)
            .expect("status aman")
            .is_none());

        cleanup(&store);
    }

    #[test]
    fn new_password_resets_verified_status() {
        let _guard = crate::credentials::test_lock();
        let store = temp_store("password");
        let saved = save_profile(&store, input("Demo"), Some("rahasia-lama".to_string()))
            .expect("profil disimpan");
        assert!(saved.has_password);
        store
            .mark_tested(&saved.profile.id, true)
            .expect("status ditulis");

        let mut updated = input("Demo");
        updated.id = saved.profile.id.clone();
        let saved = save_profile(&store, updated, Some("rahasia-baru".to_string()))
            .expect("password diubah");
        assert!(!saved.profile.verified);
        assert!(saved.profile.last_tested_at.is_none());
        assert!(saved.has_password);

        credentials::delete_password(&saved.profile.id).expect("password uji dihapus");
        cleanup(&store);
    }

    #[test]
    fn profile_validation_rejects_missing_service_and_relative_client_dir() {
        let mut value = input("Demo");
        value.service_name.clear();
        assert_eq!(
            value.validate().expect_err("service wajib").code,
            "profile_service_name_missing"
        );

        let mut value = input("Demo");
        value.oracle_client_dir = "instantclient".to_string();
        assert_eq!(
            value.validate().expect_err("path harus absolut").code,
            "profile_client_dir_not_absolute"
        );

        let mut value = input("Demo");
        value.connect_type = "sid".to_string();
        value.sid = "XE".to_string();
        value.service_name.clear();
        assert!(value.validate().is_ok());
    }

    #[test]
    fn delete_removes_profile_and_password() {
        let _guard = crate::credentials::test_lock();
        let store = temp_store("delete");
        let saved = save_profile(&store, input("Demo"), Some("rahasia-hapus".to_string()))
            .expect("profil disimpan");
        let id = saved.profile.id.clone();

        delete_profile(&store, &id).expect("profil dihapus");
        assert!(store.get(&id).is_none());
        assert!(!credentials::has_password(&id));
        assert_eq!(
            delete_profile(&store, &id)
                .expect_err("profil sudah hilang")
                .code,
            "profile_not_found"
        );

        cleanup(&store);
    }
}
