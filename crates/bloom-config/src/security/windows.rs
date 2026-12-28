//! Windows Credential Manager, with the target names the Qt app used.

use super::SecretStore;
use crate::logging::category;
use bloom_models::Secret;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, GetLastError};
use windows_sys::Win32::Security::Credentials::{
    CRED_ENUMERATE_ALL_CREDENTIALS, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredEnumerateW, CredFree, CredReadW, CredWriteW,
};

pub struct CredentialManager;

impl SecretStore for CredentialManager {
    fn set(&self, service: &str, account: &str, secret: &Secret) -> Result<(), String> {
        let mut target = wide(&target(service, account));
        let mut user = wide(account);
        let mut comment = wide("Bloom HTPC Client Credentials");
        let blob = secret.expose().as_bytes();
        // SAFETY: every field of the struct is valid when zeroed.
        let mut credential: CREDENTIALW = unsafe { std::mem::zeroed() };
        credential.Type = CRED_TYPE_GENERIC;
        credential.TargetName = target.as_mut_ptr();
        credential.UserName = user.as_mut_ptr();
        credential.Comment = comment.as_mut_ptr();
        credential.Persist = CRED_PERSIST_LOCAL_MACHINE;
        credential.CredentialBlobSize = blob.len() as u32;
        // Windows only reads the blob.
        credential.CredentialBlob = blob.as_ptr().cast_mut();
        // SAFETY: the pointers in `credential` outlive the call.
        if unsafe { CredWriteW(&credential, 0) } == 0 { return Err(failure("store credential")); }
        Ok(())
    }

    fn get(&self, service: &str, account: &str) -> Result<Option<Secret>, String> {
        let target = wide(&target(service, account));
        let mut credential: *mut CREDENTIALW = null_mut();
        // SAFETY: `target` ends in a zero and `credential` receives a pointer that is freed below.
        if unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut credential) } == 0 {
            return if last_error() == ERROR_NOT_FOUND { Ok(None) } else { Err(failure("retrieve credential")) };
        }
        // SAFETY: Windows filled the struct in, and it is copied from before it is freed.
        let bytes = unsafe {
            let bytes = match (*credential).CredentialBlobSize as usize {
                0 => Vec::new(),
                size => std::slice::from_raw_parts((*credential).CredentialBlob, size).to_vec(),
            };
            CredFree(credential.cast());
            bytes
        };
        String::from_utf8(bytes).map(|text| Some(Secret::new(text))).map_err(|_| "Failed to retrieve credential: it is not text".into())
    }

    fn delete(&self, service: &str, account: &str) -> Result<(), String> {
        let target = wide(&target(service, account));
        // SAFETY: `target` ends in a zero.
        if unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) } == 0 && last_error() != ERROR_NOT_FOUND {
            return Err(failure("delete credential"));
        }
        Ok(())
    }

    fn accounts(&self, service: &str) -> Result<Vec<String>, String> {
        let prefix = target(service, "");
        let mut count = 0;
        let mut credentials: *mut *mut CREDENTIALW = null_mut();
        // SAFETY: the array Windows returns is freed below. The flag asks for no filter.
        if unsafe { CredEnumerateW(null(), CRED_ENUMERATE_ALL_CREDENTIALS, &mut count, &mut credentials) } == 0 {
            return if last_error() == ERROR_NOT_FOUND { Ok(Vec::new()) } else { Err(failure("enumerate credentials")) };
        }
        // SAFETY: `credentials` holds `count` valid pointers until it is freed.
        let accounts = unsafe {
            let accounts = std::slice::from_raw_parts(credentials, count as usize).iter()
                .filter(|credential| (***credential).Type == CRED_TYPE_GENERIC)
                .filter_map(|credential| text((**credential).TargetName).strip_prefix(&prefix).map(str::to_owned))
                .collect();
            CredFree(credentials.cast());
            accounts
        };
        Ok(accounts)
    }
}

fn target(service: &str, account: &str) -> String { format!("Bloom:{service}:{account}") }

fn wide(text: &str) -> Vec<u16> { text.encode_utf16().chain([0]).collect() }

/// # Safety
/// `text` is null or ends in a zero.
unsafe fn text(text: *const u16) -> String {
    if text.is_null() { return String::new(); }
    // SAFETY: as promised by the caller.
    unsafe {
        let length = (0..).take_while(|&index| *text.add(index) != 0).count();
        String::from_utf16_lossy(std::slice::from_raw_parts(text, length))
    }
}

fn last_error() -> u32 {
    // SAFETY: reads this thread's error code.
    unsafe { GetLastError() }
}

fn failure(what: &str) -> String {
    let error = format!("Failed to {what} (error {})", last_error());
    log::warn!(target: category::AUTH, "Credential Manager: {error}");
    error
}
