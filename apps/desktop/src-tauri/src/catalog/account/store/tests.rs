use super::*;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use std::{cell::Cell, sync::Arc};

// Isolated CI files use a temporary, in-memory key. Never inspect the user's
// real credential manager, even when the test binary runs on a developer Mac.
pub(super) struct Fixture {
    _root: tempfile::TempDir,
    key: LessSafeKey,
    fail_seal: std::sync::atomic::AtomicBool,
}

impl Fixture {
    pub(super) fn crypt(&self, input: &[u8], seal: bool) -> Result<Vec<u8>, String> {
        if seal {
            if self.fail_seal.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(STORAGE.into());
            }
            let mut nonce = [0; 12];
            getrandom::fill(&mut nonce).unwrap();
            let mut bytes = input.to_vec();
            self.key
                .seal_in_place_append_tag(
                    Nonce::assume_unique_for_key(nonce),
                    Aad::from(HEADER),
                    &mut bytes,
                )
                .unwrap();
            Ok([nonce.as_slice(), &bytes].concat())
        } else {
            let (nonce, ciphertext) = input.split_at_checked(12).ok_or(STORAGE)?;
            let mut bytes = ciphertext.to_vec();
            self.key
                .open_in_place(
                    Nonce::try_assume_unique_for_key(nonce).unwrap(),
                    Aad::from(HEADER),
                    &mut bytes,
                )
                .map(|v| v.to_vec())
                .map_err(|_| STORAGE.into())
        }
    }
}

impl Store {
    pub(in crate::catalog::account) fn fixture() -> Self {
        let root = tempfile::tempdir().unwrap();
        let mut store = Self::new(root.path());
        let mut key = [0; 32];
        getrandom::fill(&mut key).unwrap();
        store.fixture = Some(Arc::new(Fixture {
            _root: root,
            key: LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &key).unwrap()),
            fail_seal: false.into(),
        }));
        store
    }
}

fn sample() -> Saved {
    Saved {
        issuer: "https://iam.test/realms/agent-os".into(),
        console: "https://console.test/".into(),
        username: "employee-fixture".into(),
        refresh: "private-refresh-fixture".into(),
        refresh_pending: false,
    }
}

fn no_legacy() -> Result<Option<(Zeroizing<Vec<u8>>, fn() -> bool)>, String> {
    panic!("must never query the old store again");
}

fn exercise_file(store: &Store) {
    let mut saved = sample();
    store.write(&saved).unwrap();
    let path = store.dir.join(DATA);
    let first = fs::read(&path).unwrap();
    for value in [
        &saved.username,
        &saved.issuer,
        &saved.refresh,
        &saved.console,
    ] {
        assert!(!first.windows(value.len()).any(|w| w == value.as_bytes()));
    }
    assert!(store.read().unwrap().as_ref() == Some(&saved));
    store.write(&saved).unwrap();
    assert_ne!(first, fs::read(&path).unwrap());
    saved.refresh_pending = true;
    store.write(&saved).unwrap();
    assert!(store.read().unwrap().unwrap().refresh_pending);
    let mut changed = fs::read(&path).unwrap();
    let pos = changed.len() / 2;
    changed[pos] ^= 128;
    fs::write(&path, &changed).unwrap();
    assert!(store.restore_with(no_legacy).is_err());
    assert_eq!(fs::read(&path).unwrap(), changed);
    fs::write(&path, HEADER).unwrap();
    assert!(store.restore_with(no_legacy).is_err());
    fs::write(&path, vec![0; LIMIT + 1]).unwrap();
    assert!(store.read().is_err());
    store.clear().unwrap();
    assert!(store.restore_with(no_legacy).unwrap().is_none());
}

#[test]
fn ciphertext_roundtrip_corruption_and_explicit_reset() {
    exercise_file(&Store::fixture());
}

#[cfg(any(windows, target_os = "macos"))]
#[test]
fn native_protection_survives_store_reopen() {
    #[cfg(target_os = "macos")]
    if !macos::available() {
        // Virtualized macOS can lack Secure Enclave. Never use software protection in production.
        let root = tempfile::tempdir().unwrap();
        let store = Store::new(root.path());
        assert!(store.write(&sample()).is_err());
        assert!(!store.dir.join(DATA).exists());
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let store = Store::new(root.path());
    store.write(&sample()).unwrap();
    let reopened = Store::new(root.path());
    assert!(reopened.read().unwrap().as_ref() == Some(&sample()));
    exercise_file(&reopened);
}

#[test]
fn migration_reads_back_before_cleanup_and_never_resurrects_the_old_account() {
    let store = Store::fixture();
    let removed = Cell::new(false);
    let raw = Zeroizing::new(serde_json::to_vec(&sample()).unwrap());
    let loaded = store
        .restore_with(|| {
            Ok(Some((raw, || {
                assert!(store.read().unwrap().as_ref() == Some(&sample()));
                assert!(store.marker().unwrap().is_some());
                removed.set(true);
                true
            })))
        })
        .unwrap();
    assert!(removed.get());
    assert!(loaded.as_ref() == Some(&sample()));
    assert!(!store.cleanup_needed());
    assert!(store.restore_with(no_legacy).unwrap().as_ref() == Some(&sample()));
    store.clear().unwrap();
    assert!(!store.dir.join(DATA).exists());
    assert!(store.restore_with(no_legacy).unwrap().is_none());
    let mut replacement = sample();
    replacement.username = "other-staff".into();
    store.write(&replacement).unwrap();
    assert!(store.restore_with(no_legacy).unwrap().as_ref() == Some(&replacement));
}

#[test]
fn denied_legacy_read_is_retryable_and_does_not_create_a_blank_session() {
    let store = Store::fixture();
    assert!(store
        .restore_with::<fn() -> bool>(|| Err(MIGRATION.into()))
        .is_err());
    assert!(store.marker().unwrap().is_none());
    assert!(store.read().unwrap().is_none());
    assert!(store
        .restore_with::<fn() -> bool>(|| Ok(None))
        .unwrap()
        .is_none());
    assert!(store.restore_with(no_legacy).unwrap().is_none());
    assert!(!store.cleanup_needed());
}

#[test]
fn invalid_legacy_record_or_encryption_failure_keeps_source_and_last_good_file() {
    let store = Store::fixture();
    let mut bad = sample();
    bad.issuer = "http://iam.test/realms/agent-os".into();
    let dont_remove = || -> bool {
        panic!("source must survive");
    };
    assert!(store
        .restore_with(|| Ok(Some((
            Zeroizing::new(serde_json::to_vec(&bad).unwrap()),
            dont_remove
        ))))
        .is_err());
    assert!(store.marker().unwrap().is_none());
    let fail = &store.fixture.as_ref().unwrap().fail_seal;
    fail.store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(store
        .restore_with(|| Ok(Some((
            Zeroizing::new(serde_json::to_vec(&sample()).unwrap()),
            dont_remove
        ))))
        .is_err());
    assert!(store.marker().unwrap().is_none());
    assert!(store.read().unwrap().is_none());
    fail.store(false, std::sync::atomic::Ordering::SeqCst);
    store.write(&sample()).unwrap();
    assert!(store.replace(DATA, b"not ciphertext", Some(&bad)).is_err());
    assert!(store.read().unwrap().as_ref() == Some(&sample()));
    assert!(store.restore_with(no_legacy).unwrap().as_ref() == Some(&sample()));
    assert!(store.cleanup_needed());
}

#[test]
fn interrupted_grant_survives_migration_even_when_cleanup_fails() {
    let store = Store::fixture();
    let mut pending = sample();
    pending.refresh_pending = true;
    let raw = Zeroizing::new(serde_json::to_vec(&pending).unwrap());
    assert!(
        store
            .restore_with(|| Ok(Some((raw, || false))))
            .unwrap()
            .unwrap()
            .refresh_pending
    );
    assert!(store.cleanup_needed());
    assert!(
        store
            .restore_with(no_legacy)
            .unwrap()
            .unwrap()
            .refresh_pending
    );
    store.clear().unwrap();
    assert!(store.restore_with(no_legacy).unwrap().is_none());
}

#[cfg(unix)]
#[test]
fn restricted_files_reject_links_and_broadened_permissions() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let store = Store::fixture();
    store.write(&sample()).unwrap();
    let path = store.dir.join(DATA);
    assert_eq!(
        fs::metadata(&store.dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(store.read().is_err());
    fs::remove_file(&path).unwrap();
    let other = store.dir.join("unrelated");
    fs::write(&other, b"untouched").unwrap();
    symlink(&other, &path).unwrap();
    assert!(store.read().is_err());
    assert!(store.write(&sample()).is_err());
    assert!(store.clear().is_err());
    assert_eq!(fs::read(other).unwrap(), b"untouched");
}
