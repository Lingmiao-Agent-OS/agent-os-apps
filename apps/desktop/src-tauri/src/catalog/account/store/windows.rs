//! Protect the file itself. No credential is registered with Credential Manager.
use super::STORAGE;
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    },
};
use zeroize::Zeroize;

pub(super) fn crypt(input: &[u8], seal: bool) -> Result<Vec<u8>, String> {
    let blob = |bytes: &[u8]| CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let data = blob(input);
    let context = blob(b"com.lingmiaoai.cloudcli.shell/employee/session-v1");
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: bounded inputs live through the synchronous calls. DPAPI treats
    // the two input blobs as read-only and allocates the output with LocalAlloc.
    // No machine-wide flag, UI, description, or user-supplied entropy.
    let ok = unsafe {
        if seal {
            CryptProtectData(
                &data,
                null(),
                &context,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &data,
                null_mut(),
                &context,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        }
    };
    if ok == 0 || out.pbData.is_null() {
        return Err(STORAGE.into());
    }
    // SAFETY: successful DPAPI output is valid for cbData bytes until LocalFree.
    unsafe {
        let buffer = std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize);
        let result = buffer.to_vec();
        buffer.zeroize();
        LocalFree(out.pbData.cast());
        Ok(result)
    }
}
