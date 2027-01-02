//! The registered install, the installer's signature, and its elevated launch.

use std::ffi::OsStr;
use std::fs::OpenOptions;
use std::io;
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_SUCCESS, HWND, TRUST_E_NOSIGNATURE, TRUST_E_PROVIDER_UNKNOWN, TRUST_E_SUBJECT_FORM_UNKNOWN,
};
use windows_sys::Win32::Security::Cryptography::{
    CERT_FIND_SUBJECT_CERT, CERT_INFO, CERT_NAME_SIMPLE_DISPLAY_TYPE, CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED,
    CERT_QUERY_FORMAT_FLAG_BINARY, CERT_QUERY_OBJECT_FILE, CMSG_SIGNER_INFO, CMSG_SIGNER_INFO_PARAM, CertCloseStore,
    CertFindCertificateInStore, CertFreeCertificateContext, CertGetNameStringW, CryptMsgClose, CryptMsgGetParam, CryptQueryObject,
};
use windows_sys::Win32::Security::WinTrust::{
    WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_FILE_INFO, WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_FILE,
    WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE, WinVerifyTrust,
};
use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6432KEY, RRF_SUBKEY_WOW6464KEY, RegGetValueW,
};
use windows_sys::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::UpdateError;
use crate::build::AUTHENTICODE_PUBLISHER;

const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Bloom";

/// What the NSIS installer wrote to the registry.
pub struct RegisteredInstall { location: String }

/// Installers before 0.8 registered in the 32-bit view, so both are read.
pub fn registered_install() -> Option<RegisteredInstall> {
    [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER].into_iter()
        .flat_map(|root| [RRF_SUBKEY_WOW6464KEY, RRF_SUBKEY_WOW6432KEY].map(|view| (root, view)))
        .find_map(|(root, view)| {
            let value = |name: &str| registry_text(root, view, name).map(|text| text.trim().to_owned()).filter(|text| !text.is_empty());
            value("DisplayName").filter(|name| name.eq_ignore_ascii_case("Bloom"))?;
            value("UninstallString")?;
            Some(RegisteredInstall { location: value("InstallLocation")? })
        })
}

impl RegisteredInstall {
    /// Whether this process runs from it, and it can still be uninstalled.
    pub fn is_running(&self) -> bool {
        let running = std::env::current_exe().ok().and_then(|path| Some(normalized(path.parent()?.to_str()?)));
        running == Some(normalized(&self.location)) && Path::new(&self.location).join("Uninstall.exe").exists()
    }
}

fn normalized(path: &str) -> String {
    let parts: Vec<&str> = path.split(['/', '\\']).filter(|part| !matches!(*part, "" | ".")).collect();
    parts.join("/").to_lowercase()
}

fn registry_text(root: HKEY, view: u32, name: &str) -> Option<String> {
    let (key, name, flags) = (wide(UNINSTALL_KEY), wide(name), RRF_RT_REG_SZ | view);
    let mut bytes = 0;
    // SAFETY: the names end in NUL and `bytes` describes the buffer that is passed.
    unsafe {
        if RegGetValueW(root, key.as_ptr(), name.as_ptr(), flags, null_mut(), null_mut(), &mut bytes) != ERROR_SUCCESS { return None; }
        let mut text = vec![0u16; (bytes as usize).div_ceil(2)];
        if RegGetValueW(root, key.as_ptr(), name.as_ptr(), flags, null_mut(), text.as_mut_ptr().cast(), &mut bytes) != ERROR_SUCCESS { return None; }
        let end = text.iter().position(|unit| *unit == 0).unwrap_or(text.len());
        Some(String::from_utf16_lossy(&text[..end]))
    }
}

/// Checks the signature and that Bloom may still be replaced, then runs the installer elevated.
pub fn launch(installer: &Path) -> Result<(), UpdateError> {
    // Denies writing and deleting until the elevated process exists, so that the file which was
    // verified is the file that runs.
    let _locked = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(installer)
        .map_err(|error| format!("Downloaded installer could not be locked for verified launch: {error}"))?;

    let path = wide(installer);
    let expected = AUTHENTICODE_PUBLISHER.trim();
    let signature = signature(&path);
    if signature == Signature::Invalid && expected.is_empty() { return Err("Downloaded installer has an invalid Authenticode signature.".into()); }
    if !expected.is_empty() && !matches!(&signature, Signature::Valid(publisher) if publisher.to_lowercase() == expected.to_lowercase()) {
        return Err("Downloaded installer is not signed by the expected publisher.".into());
    }
    let install = registered_install().filter(RegisteredInstall::is_running)
        .ok_or("Bloom downloaded the update, but this build is no longer eligible for automatic install.")?;
    run_elevated(&path, &install.location)
        .map_err(|error| format!("Bloom downloaded the update but could not launch the elevated installer: {error}").into())
}

fn run_elevated(installer: &[u16], location: &str) -> io::Result<()> {
    // The installer waits for this process to exit before it copies files, and `/RELAUNCH` starts
    // Bloom again unelevated. NSIS wants `/D` last and without quotes.
    let parameters = wide(format!("/S /RELAUNCH /D={}", location.replace('/', "\\")));
    let verb = wide("runas");
    // SAFETY: the structure is plain data whose pointers outlive the call. The shell may use COM,
    // which this worker thread has not set up.
    unsafe {
        let com = CoInitializeEx(null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32);
        let mut info: SHELLEXECUTEINFOW = zeroed();
        info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS;
        info.lpVerb = verb.as_ptr();
        info.lpFile = installer.as_ptr();
        info.lpParameters = parameters.as_ptr();
        info.nShow = SW_SHOWNORMAL;
        let launched = if ShellExecuteExW(&mut info) != 0 { Ok(()) } else { Err(io::Error::last_os_error()) };
        if !info.hProcess.is_null() { CloseHandle(info.hProcess); }
        if com >= 0 { CoUninitialize(); }
        launched
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Signature { Unsigned, Valid(String), Invalid }

fn signature(path: &[u16]) -> Signature {
    // SAFETY: both structures are plain data, and the file info and path outlive the calls. The
    // second call releases what the first one keeps.
    let result = unsafe {
        let mut file: WINTRUST_FILE_INFO = zeroed();
        file.cbStruct = size_of::<WINTRUST_FILE_INFO>() as u32;
        file.pcwszFilePath = path.as_ptr();
        let mut data: WINTRUST_DATA = zeroed();
        data.cbStruct = size_of::<WINTRUST_DATA>() as u32;
        data.dwUIChoice = WTD_UI_NONE;
        data.fdwRevocationChecks = WTD_REVOKE_NONE;
        data.dwUnionChoice = WTD_CHOICE_FILE;
        data.Anonymous.pFile = &mut file;
        data.dwStateAction = WTD_STATEACTION_VERIFY;
        data.dwProvFlags = WTD_CACHE_ONLY_URL_RETRIEVAL;
        let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
        let result = WinVerifyTrust(null_mut::<core::ffi::c_void>() as HWND, &mut action, (&raw mut data).cast());
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(null_mut::<core::ffi::c_void>() as HWND, &mut action, (&raw mut data).cast());
        result
    };
    match result {
        0 => Signature::Valid(publisher(path).unwrap_or_default()),
        TRUST_E_NOSIGNATURE | TRUST_E_SUBJECT_FORM_UNKNOWN | TRUST_E_PROVIDER_UNKNOWN => Signature::Unsigned,
        _ => Signature::Invalid,
    }
}

/// The display name of the certificate that signed the file.
fn publisher(path: &[u16]) -> Option<String> {
    let (mut store, mut message, mut encoding) = (null_mut(), null_mut(), 0);
    // SAFETY: every out pointer is a live local of the type the call wants.
    let read = unsafe {
        CryptQueryObject(
            CERT_QUERY_OBJECT_FILE, path.as_ptr().cast(), CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED, CERT_QUERY_FORMAT_FLAG_BINARY,
            0, &mut encoding, null_mut(), null_mut(), &mut store, &mut message, null_mut(),
        )
    };
    if read == 0 { return None; }
    let name = || {
        let mut size = 0;
        // SAFETY: the first call reports the size of the buffer the second one fills. `u64`s align
        // it for the structure at its start, whose pointers lead into the same buffer.
        unsafe {
            if CryptMsgGetParam(message, CMSG_SIGNER_INFO_PARAM, 0, null_mut(), &mut size) == 0 { return None; }
            let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
            if (size as usize) < size_of::<CMSG_SIGNER_INFO>()
                || CryptMsgGetParam(message, CMSG_SIGNER_INFO_PARAM, 0, buffer.as_mut_ptr().cast(), &mut size) == 0 { return None; }
            let signer = &*buffer.as_ptr().cast::<CMSG_SIGNER_INFO>();
            let mut wanted: CERT_INFO = zeroed();
            wanted.Issuer = signer.Issuer;
            wanted.SerialNumber = signer.SerialNumber;
            let certificate = CertFindCertificateInStore(store, encoding, 0, CERT_FIND_SUBJECT_CERT, (&raw const wanted).cast(), null());
            if certificate.is_null() { return None; }
            let mut text = vec![0u16; CertGetNameStringW(certificate, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, null(), null_mut(), 0) as usize];
            let length = CertGetNameStringW(certificate, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, null(), text.as_mut_ptr(), text.len() as u32);
            CertFreeCertificateContext(certificate);
            // The length counts the NUL.
            Some(String::from_utf16_lossy(&text[..(length as usize).saturating_sub(1)]))
        }
    };
    let name = name();
    // SAFETY: both were opened above and are not used again.
    unsafe {
        if !message.is_null() { CryptMsgClose(message); }
        if !store.is_null() { CertCloseStore(store, 0); }
    }
    name
}

fn wide(text: impl AsRef<OsStr>) -> Vec<u16> { text.as_ref().encode_wide().chain([0]).collect() }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_paths_compare_without_case_and_slashes() {
        assert_eq!(normalized(r"C:\Program Files\Bloom\"), normalized("c:/program files//bloom"));
        assert_ne!(normalized(r"C:\Bloom"), normalized(r"C:\Bloom2"));
    }

    #[test]
    fn signatures_are_told_apart() {
        let check = |path: &Path| signature(&wide(path));
        assert_eq!(check(&std::env::current_exe().unwrap()), Signature::Unsigned);

        let root = tempfile::tempdir().unwrap();
        let text = root.path().join("text.exe");
        std::fs::write(&text, "not a program").unwrap();
        assert!(!matches!(check(&text), Signature::Valid(_)));

        // Windows signs its shell inside the file. Wine does not.
        let system = Path::new(&std::env::var_os("SystemRoot").unwrap()).join("explorer.exe");
        let signed = check(&system);
        if signed == Signature::Unsigned { return; }
        assert_eq!(signed, Signature::Valid("Microsoft Windows".into()));
        let mut bytes = std::fs::read(&system).unwrap();
        let middle = bytes.len() / 2;
        bytes[middle] ^= 1;
        let changed = root.path().join("changed.exe");
        std::fs::write(&changed, bytes).unwrap();
        assert_eq!(check(&changed), Signature::Invalid);
    }
}
