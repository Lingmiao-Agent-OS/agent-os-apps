use super::{LIMIT, STORAGE};

extern "C" {
    fn lm_employee_crypt(
        seal: i32,
        src: *const u8,
        len: usize,
        dest: *mut u8,
        capacity: usize,
    ) -> usize;
    #[cfg(test)]
    fn lm_employee_enclave_available() -> i32;
}

pub(super) fn crypt(input: &[u8], seal: bool) -> Result<Vec<u8>, String> {
    let mut out = vec![0u8; LIMIT];
    // SAFETY: Swift copies both buffers synchronously and checks the output capacity.
    let written = unsafe {
        lm_employee_crypt(
            i32::from(seal),
            input.as_ptr(),
            input.len(),
            out.as_mut_ptr(),
            out.len(),
        )
    };
    if written == 0 || written > out.len() {
        return Err(STORAGE.into());
    }
    out.truncate(written);
    Ok(out)
}

#[cfg(test)]
pub(super) fn available() -> bool {
    // SAFETY: no arguments or pointers cross this availability check.
    unsafe { lm_employee_enclave_available() != 0 }
}

// Preserve the original item handle. The generic delete helper re-reads
// the secret and doesn't report a denied deletion.
pub(super) fn legacy(
    chain: &security_framework::os::macos::keychain::SecKeychain,
) -> Result<Option<(zeroize::Zeroizing<Vec<u8>>, impl FnOnce() -> bool)>, String> {
    use core_foundation::base::TCFType;
    use security_framework_sys::keychain_item::SecKeychainItemDelete;
    match chain.find_generic_password(super::SERVICE, super::ACCOUNT) {
        Ok((bytes, item)) => {
            let raw = zeroize::Zeroizing::new(bytes.as_ref().to_vec());
            Ok(Some((raw, move || {
                // SAFETY: the closure owns the exact item until the call returns.
                let status = unsafe { SecKeychainItemDelete(item.as_concrete_TypeRef()) };
                status == 0 || status == -25300
            })))
        }
        Err(e) if e.code() == -25300 => Ok(None),
        Err(_) => Err(super::MIGRATION.into()),
    }
}

#[test]
fn migration_deletes_only_the_exact_item_from_a_disposable_keychain() {
    use security_framework::os::macos::keychain::CreateOptions;
    let temp = tempfile::tempdir().unwrap();
    let chain = CreateOptions::new()
        .password("temporary-test-only")
        .create(temp.path().join("fixture.keychain"))
        .unwrap();
    let store = super::Store::fixture();
    let raw = br#"{"issuer":"https://iam.test/realms/agent-os","console":"https://console.test/","username":"staff","refresh":"fixture"}"#;
    chain
        .add_generic_password(super::SERVICE, super::ACCOUNT, raw)
        .unwrap();
    chain
        .add_generic_password(super::SERVICE, "other-account", b"untouched")
        .unwrap();
    assert!(store.restore_with(|| legacy(&chain)).unwrap().is_some());
    assert!(legacy(&chain).unwrap().is_none());
    assert!(chain
        .find_generic_password(super::SERVICE, "other-account")
        .is_ok());
}
