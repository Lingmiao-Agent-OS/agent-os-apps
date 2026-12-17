//! Local employee session for one OS user. The host lease and catalog mutex
//! serialize writers. Only a first upgrade can inspect the old credential.
use super::{Saved, MIGRATION, STORAGE};
use std::{
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

const DATA: &str = "employee.v1";
const HEADER: &[u8] = b"LM-EMP\x01";
const LIMIT: usize = 192 * 1024;
const MIGRATED: &str = "migration.v1";
const DONE: &[u8] = b"done";
const CHECK: &[u8] = b"check-legacy";
const SERVICE: &str = "com.lingmiaoai.cloudcli.shell.employee";
const ACCOUNT: &str = "catalog-v1";

#[derive(Default, Clone)]
pub(super) struct Store {
    dir: PathBuf,
    #[cfg(test)]
    fixture: Option<std::sync::Arc<tests::Fixture>>,
}

fn safe_path(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Reject reparse points (including junctions) even when not symlinks.
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid takes no arguments and does not transfer ownership.
        if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
            return false;
        }
        if meta.is_file() && meta.nlink() != 1 {
            return false;
        }
    }
    !meta.is_symlink()
}

fn regular(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() && safe_path(&m) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        _ => Err(STORAGE.into()),
    }
}

fn read_bytes(path: &Path, limit: usize) -> Result<Option<Vec<u8>>, String> {
    if !regular(path)? {
        return Ok(None);
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path).map_err(|_| STORAGE)?;
    let meta = file.metadata().map_err(|_| STORAGE)?;
    if !meta.is_file() || !safe_path(&meta) || meta.len() > limit as u64 {
        return Err(STORAGE.into());
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| STORAGE)?;
    if bytes.len() > limit {
        return Err(STORAGE.into());
    }
    Ok(Some(bytes))
}

impl Store {
    pub(super) fn new(local_data: &Path) -> Self {
        Self {
            dir: local_data.join("enterprise"),
            ..Self::default()
        }
    }

    fn prepare(&self) -> Result<(), String> {
        if !self.dir.is_absolute() {
            return Err(STORAGE.into());
        }
        let mut dir = fs::DirBuilder::new();
        dir.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            dir.mode(0o700);
        }
        dir.create(&self.dir).map_err(|_| STORAGE)?;
        let meta = fs::symlink_metadata(&self.dir).map_err(|_| STORAGE)?;
        if !meta.is_dir() || !safe_path(&meta) {
            return Err(STORAGE.into());
        }
        Ok(())
    }

    fn crypt(&self, raw: &[u8], seal: bool) -> Result<Vec<u8>, String> {
        if raw.is_empty() || raw.len() > LIMIT {
            return Err(STORAGE.into());
        }
        #[cfg(test)]
        if let Some(f) = &self.fixture {
            return f.crypt(raw, seal);
        }
        #[cfg(windows)]
        {
            windows::crypt(raw, seal)
        }
        #[cfg(target_os = "macos")]
        {
            macos::crypt(raw, seal)
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            let _ = seal;
            Err(STORAGE.into())
        }
    }

    fn sync_dir(&self) -> Result<(), String> {
        #[cfg(unix)]
        fs::File::open(&self.dir)
            .and_then(|d| d.sync_all())
            .map_err(|_| STORAGE)?;
        Ok(())
    }

    // Verify the temporary file before replacing the previous complete record.
    // A failed write never truncates the old file. There is no plaintext backup.
    fn replace(&self, name: &str, bytes: &[u8], expected: Option<&Saved>) -> Result<(), String> {
        self.prepare()?;
        let path = self.dir.join(name);
        regular(&path)?;
        let mut tmp = tempfile::NamedTempFile::new_in(&self.dir).map_err(|_| STORAGE)?;
        tmp.write_all(bytes).map_err(|_| STORAGE)?;
        tmp.as_file().sync_all().map_err(|_| STORAGE)?;
        if let Some(saved) = expected {
            if self.read_at(tmp.path())?.as_ref() != Some(saved) {
                return Err(STORAGE.into());
            }
        }
        tmp.persist(path).map_err(|_| STORAGE)?;
        self.sync_dir()
    }

    fn read_at(&self, path: &Path) -> Result<Option<Saved>, String> {
        let Some(bytes) = read_bytes(path, LIMIT)? else {
            return Ok(None);
        };
        let ciphertext = bytes.strip_prefix(HEADER).ok_or(STORAGE)?;
        let clear = Zeroizing::new(self.crypt(ciphertext, false)?);
        serde_json::from_slice(&clear)
            .map(Some)
            .map_err(|_| STORAGE.into())
    }

    pub(super) fn read(&self) -> Result<Option<Saved>, String> {
        self.prepare()?;
        self.read_at(&self.dir.join(DATA))
    }

    pub(super) fn write(&self, saved: &Saved) -> Result<(), String> {
        let clear = Zeroizing::new(serde_json::to_vec(saved).map_err(|_| STORAGE)?);
        let mut bytes = HEADER.to_vec();
        bytes.extend(self.crypt(&clear, true)?);
        if bytes.len() > LIMIT {
            return Err(STORAGE.into());
        }
        self.replace(DATA, &bytes, Some(saved))
    }

    fn marker(&self) -> Result<Option<Vec<u8>>, String> {
        self.prepare()?;
        let marker = read_bytes(&self.dir.join(MIGRATED), 32)?;
        if !matches!(marker.as_deref(), None | Some(DONE) | Some(CHECK)) {
            return Err(STORAGE.into());
        }
        Ok(marker)
    }

    pub(super) fn cleanup_needed(&self) -> bool {
        self.marker().ok().flatten().as_deref() == Some(CHECK)
    }

    pub(super) fn restore(&self) -> Result<Option<Saved>, String> {
        #[cfg(target_os = "macos")]
        {
            self.restore_with(|| {
                use security_framework::os::macos::keychain::{SecKeychain, SecPreferencesDomain};
                let chain = SecKeychain::default_for_domain(SecPreferencesDomain::User)
                    .map_err(|_| MIGRATION)?;
                macos::legacy(&chain)
            })
        }
        #[cfg(not(target_os = "macos"))]
        self.restore_with(|| {
            let entry = keyring::Entry::new(SERVICE, ACCOUNT).map_err(|_| MIGRATION)?;
            match entry.get_secret() {
                Ok(raw) => Ok(Some((Zeroizing::new(raw), move || {
                    matches!(
                        entry.delete_credential(),
                        Ok(()) | Err(keyring::Error::NoEntry)
                    )
                }))),
                Err(keyring::Error::NoEntry) => Ok(None),
                Err(_) => Err(MIGRATION.into()),
            }
        })
    }

    fn restore_with<F: FnOnce() -> bool>(
        &self,
        legacy: impl FnOnce() -> Result<Option<(Zeroizing<Vec<u8>>, F)>, String>,
    ) -> Result<Option<Saved>, String> {
        let current = self.read()?;
        if self.marker()?.is_some() {
            return Ok(current);
        }
        if current.is_some() {
            // Crash after publishing the file. Never read or delete an old
            // entry that may now belong to a different account.
            self.replace(MIGRATED, CHECK, None)?;
            return Ok(current);
        }
        let Some((raw, remove)) = legacy()? else {
            self.replace(MIGRATED, DONE, None)?;
            return Ok(None);
        };
        let saved: Saved = serde_json::from_slice(&raw).map_err(|_| MIGRATION)?;
        saved.validate().map_err(|_| MIGRATION)?;
        self.write(&saved)?;
        if self.read()?.as_ref() != Some(&saved) {
            return Err(STORAGE.into());
        }
        // Cut over before cleanup. Even if deletion is refused or the process
        // is killed, subsequent launches and sign-out cannot resurrect a grant.
        self.replace(MIGRATED, CHECK, None)?;
        if remove() {
            self.replace(MIGRATED, DONE, None)?;
        }
        Ok(Some(saved))
    }

    pub(super) fn clear(&self) -> Result<(), String> {
        // Explicit sign-out also works with unreadable ciphertext and is the
        // opt-out path when the user denies access to a legacy account.
        // An invalid marker is also recoverable by explicit reset. An unsafe
        // path (link/reparse point) is still rejected by replace().
        if !matches!(self.marker(), Ok(Some(_))) {
            self.replace(MIGRATED, CHECK, None)?;
        }
        let path = self.dir.join(DATA);
        if regular(&path)? {
            fs::remove_file(path).map_err(|_| STORAGE)?;
            self.sync_dir()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
