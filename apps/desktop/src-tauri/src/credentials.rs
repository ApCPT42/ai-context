//! Password storage for SQL profiles.
//!
//! Windows Credential Manager keeps the secret. Profile metadata and logs
//! never contain the password.

use crate::types::IpcError;

const SERVICE: &str = "ai-context/sql-profiles";
const ERROR_NOT_FOUND: i32 = 1168;
const MAX_BLOB_BYTES: usize = 5 * 512;

fn target_name(profile_id: &str) -> String {
    format!("{SERVICE}/{profile_id}")
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
pub fn store_password(profile_id: &str, password: &str) -> Result<(), IpcError> {
    use windows_sys::Win32::Security::Credentials::{
        CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredWriteW,
    };

    if profile_id.trim().is_empty() {
        return Err(IpcError::new(
            "profile_not_found",
            "Profil koneksi tidak ditemukan.",
        ));
    }
    if password.is_empty() {
        return Err(IpcError::new(
            "password_missing",
            "Password Oracle tidak boleh kosong.",
        ));
    }

    let mut target = wide(&target_name(profile_id));
    let mut username = wide("ai-context");
    let mut blob: Vec<u8> = password
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    if blob.len() > MAX_BLOB_BYTES {
        return Err(IpcError::new(
            "password_too_long",
            "Password Oracle terlalu panjang untuk Windows Credential Manager.",
        ));
    }

    let mut credential: CREDENTIALW = unsafe { std::mem::zeroed() };
    credential.Type = CRED_TYPE_GENERIC;
    credential.TargetName = target.as_mut_ptr();
    credential.CredentialBlobSize = blob.len() as u32;
    credential.CredentialBlob = blob.as_mut_ptr();
    credential.Persist = CRED_PERSIST_LOCAL_MACHINE;
    credential.UserName = username.as_mut_ptr();

    let written = unsafe { CredWriteW(&credential, 0) };
    if written == 0 {
        return Err(IpcError::new(
            "credential_write_failed",
            format!(
                "Gagal menyimpan password di Windows Credential Manager: {}",
                std::io::Error::last_os_error()
            ),
        ));
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn store_password(_profile_id: &str, _password: &str) -> Result<(), IpcError> {
    Err(IpcError::new(
        "credential_store_unsupported",
        "Penyimpanan password hanya didukung di Windows.",
    ))
}

#[cfg(windows)]
pub fn read_password(profile_id: &str) -> Result<String, IpcError> {
    use windows_sys::Win32::Security::Credentials::{
        CRED_TYPE_GENERIC, CREDENTIALW, CredFree, CredReadW,
    };

    if profile_id.trim().is_empty() {
        return Err(IpcError::new(
            "password_missing",
            "Password Oracle belum tersimpan.",
        ));
    }

    let target = wide(&target_name(profile_id));
    let mut credential: *mut CREDENTIALW = std::ptr::null_mut();
    let read = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut credential) };
    if read == 0 {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_NOT_FOUND) {
            return Err(IpcError::new(
                "password_missing",
                "Password Oracle belum tersimpan untuk profil ini.",
            ));
        }
        return Err(IpcError::new(
            "credential_read_failed",
            format!("Gagal membaca password dari Windows Credential Manager: {error}"),
        ));
    }
    if credential.is_null() {
        return Err(IpcError::new(
            "credential_read_failed",
            "Windows Credential Manager mengembalikan data kosong.",
        ));
    }

    let decoded = {
        let credential = unsafe { &*credential };
        if credential.CredentialBlob.is_null() || credential.CredentialBlobSize == 0 {
            Err(IpcError::new(
                "credential_read_failed",
                "Password tersimpan kosong atau rusak.",
            ))
        } else {
            let bytes = unsafe {
                std::slice::from_raw_parts(
                    credential.CredentialBlob,
                    credential.CredentialBlobSize as usize,
                )
            };
            decode_blob(bytes)
        }
    };
    unsafe { CredFree(credential.cast()) };
    decoded
}

#[cfg(not(windows))]
pub fn read_password(_profile_id: &str) -> Result<String, IpcError> {
    Err(IpcError::new(
        "credential_store_unsupported",
        "Penyimpanan password hanya didukung di Windows.",
    ))
}

#[cfg(windows)]
fn decode_blob(bytes: &[u8]) -> Result<String, IpcError> {
    if bytes.len() % 2 != 0 {
        return Err(IpcError::new(
            "credential_read_failed",
            "Data password tersimpan tidak valid.",
        ));
    }
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    String::from_utf16(&units).map_err(|_| {
        IpcError::new(
            "credential_read_failed",
            "Data password tersimpan tidak valid.",
        )
    })
}

#[cfg(windows)]
pub fn delete_password(profile_id: &str) -> Result<(), IpcError> {
    use windows_sys::Win32::Security::Credentials::{CRED_TYPE_GENERIC, CredDeleteW};

    if profile_id.trim().is_empty() {
        return Ok(());
    }

    let target = wide(&target_name(profile_id));
    let deleted = unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) };
    if deleted == 0 {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_NOT_FOUND) {
            return Ok(());
        }
        return Err(IpcError::new(
            "credential_delete_failed",
            format!("Gagal menghapus password dari Windows Credential Manager: {error}"),
        ));
    }

    // The vault can still answer a read from a cache right after a delete.
    // Confirm the removal before the app reports success.
    for _ in 0..10 {
        if credential_gone(profile_id) {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    Err(IpcError::new(
        "credential_delete_failed",
        "Password masih ada setelah dihapus. Coba hapus profil sekali lagi.",
    ))
}

#[cfg(windows)]
fn credential_gone(profile_id: &str) -> bool {
    match read_password(profile_id) {
        Ok(_) => false,
        Err(error) => error.code == "password_missing",
    }
}

#[cfg(not(windows))]
pub fn delete_password(_profile_id: &str) -> Result<(), IpcError> {
    Ok(())
}

pub fn has_password(profile_id: &str) -> bool {
    read_password(profile_id).is_ok()
}

/// Tests share one Windows credential store. Run them one at a time so a
/// delete in one test cannot be seen by a read in another test.
#[cfg(test)]
pub(crate) fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|poison| poison.into_inner())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_id() -> String {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        format!("profile-test-{}-{nanos}", std::process::id())
    }

    #[test]
    fn credential_round_trip_and_delete() {
        let _guard = test_lock();
        let id = test_id();
        let password = "rahasia-uji-123";
        let _ = delete_password(&id);

        store_password(&id, password).expect("password disimpan");
        assert_eq!(read_password(&id).expect("password dibaca"), password);
        assert!(has_password(&id));

        delete_password(&id).expect("password dihapus");
        assert!(!has_password(&id));
        assert_eq!(
            read_password(&id).expect_err("password sudah hilang").code,
            "password_missing"
        );
    }
}
