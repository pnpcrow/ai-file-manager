//! Authenticode check for a PE file that already has an embedded signature.
//!
//! The worker thread is the only caller. `WTD_UI_NONE` suppresses UI.
//! `WTD_REVOKE_NONE`, `WTD_REVOCATION_CHECK_NONE`, and
//! `WTD_CACHE_ONLY_URL_RETRIEVAL` keep the call off the network and skip
//! revocation. `WTD_DISABLE_MD2_MD4` keeps an MD2 or MD4 signature from
//! coming back as verified. `WTD_SAFER_FLAG` is not set. `WTD_UICONTEXT_EXECUTE` is the
//! default policy context and does not run the file. Catalog signatures are
//! not queried: the union choice is the file itself.

use super::read::Reader;
use super::trust;
use super::Verify;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{HANDLE, HWND};
use windows::Win32::Security::WinTrust::{
    WinVerifyTrust, WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_FILE_INFO,
    WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_FILE, WTD_DISABLE_MD2_MD4, WTD_REVOCATION_CHECK_NONE,
    WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UICONTEXT_EXECUTE,
    WTD_UI_NONE,
};

pub(crate) fn verdict(reader: &Reader, path: &Path) -> Verify {
    // The API itself has no deadline and no size cap. Skip it when the worker
    // has under a second left or the file is over the 16 MiB parse cap.
    if !reader.allows_trust_call() {
        return Verify::Unchecked;
    }
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    verify_handle(reader.raw_handle(), &wide)
}

fn verify_handle(handle: std::os::windows::io::RawHandle, wide_path: &[u16]) -> Verify {
    if wide_path.last().copied() != Some(0) || wide_path.len() < 2 {
        return Verify::Unchecked;
    }
    let mut file_info = WINTRUST_FILE_INFO {
        cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(wide_path.as_ptr()),
        hFile: HANDLE(handle),
        pgKnownSubject: std::ptr::null_mut(),
    };
    let mut data = WINTRUST_DATA {
        cbStruct: std::mem::size_of::<WINTRUST_DATA>() as u32,
        pPolicyCallbackData: std::ptr::null_mut(),
        pSIPClientData: std::ptr::null_mut(),
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: windows::Win32::Security::WinTrust::WINTRUST_DATA_0::default(),
        dwStateAction: WTD_STATEACTION_VERIFY,
        hWVTStateData: HANDLE::default(),
        pwszURLReference: PWSTR::null(),
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL | WTD_REVOCATION_CHECK_NONE | WTD_DISABLE_MD2_MD4,
        dwUIContext: WTD_UICONTEXT_EXECUTE,
        pSignatureSettings: std::ptr::null_mut(),
    };
    // `file_info` stays on this stack frame for both the verify call and the
    // close that follows it. The pointer is the file-choice member.
    data.Anonymous.pFile = &mut file_info;
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let mut close = TrustClose {
        data: &mut data,
        action: &mut action,
        armed: false,
    };
    close.armed = true;
    // SAFETY: `hwnd` is null because `WTD_UI_NONE` shows no window. `action`
    // is the generic verify GUID. `data` and `file_info` are live, and
    // `pcwszFilePath` points at the NUL-terminated path built above. The
    // handle belongs to the reader, which outlives this call. The close
    // guard releases provider state if this call unwinds.
    let status = unsafe {
        WinVerifyTrust(
            HWND(std::ptr::null_mut()),
            close.action,
            close.data as *mut WINTRUST_DATA as *mut std::ffi::c_void,
        )
    };
    trust::classify(status)
}

struct TrustClose<'a> {
    data: &'a mut WINTRUST_DATA,
    action: *mut windows::core::GUID,
    armed: bool,
}

impl Drop for TrustClose<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        self.data.dwStateAction = WTD_STATEACTION_CLOSE;
        // SAFETY: this is the same `WINTRUST_DATA` the verify call used.
        // `WTD_STATEACTION_CLOSE` frees the provider state stored in
        // `hWVTStateData`. The UI and revocation flags are unchanged.
        unsafe {
            WinVerifyTrust(
                HWND(std::ptr::null_mut()),
                self.action,
                self.data as *mut WINTRUST_DATA as *mut std::ffi::c_void,
            );
        }
    }
}
