//! Per-OS-user process lease. The file is never deleted/replaced; its OS lock
//! is released on process death. A second launch can only request activation.
use std::{fs::{self, File, OpenOptions, TryLockError}, io, path::{Path, PathBuf}};

pub enum Launch {
    Primary(InstanceGuard),
    Secondary,
}
pub struct InstanceGuard {
    _lease: File,
    activate: PathBuf,
}
impl InstanceGuard {
    pub fn acquire(data: &Path) -> io::Result<Launch> {
        fs::create_dir_all(data)?;
        let file = OpenOptions::new().create(true).truncate(false).read(true).write(true)
            .open(data.join("desktop-session.lock"))?;
        let activate = data.join("desktop-activate.request");
        match file.try_lock() {
            Ok(()) => Ok(Launch::Primary(Self { _lease: file, activate })),
            Err(TryLockError::WouldBlock) => {
                // Empty signal only; no credentials, arguments, or remote IPC.
                OpenOptions::new().create(true).truncate(false).write(true).open(&activate)?;
                Ok(Launch::Secondary)
            }
            Err(TryLockError::Error(error)) => Err(error),
        }
    }
    pub fn take_activation(&self) -> bool {
        fs::remove_file(&self.activate).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn child_lease_probe() {
        let Some(path) = std::env::var_os("LINGMIAO_TEST_CHILD_LEASE") else { return; };
        assert!(matches!(InstanceGuard::acquire(Path::new(&path)).unwrap(), Launch::Secondary));
    }

    #[test]
    fn lease_excludes_a_separate_process() {
        let dir=tempfile::tempdir().unwrap();
        let Launch::Primary(first)=InstanceGuard::acquire(dir.path()).unwrap() else {panic!("primary")};
        let result=std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact","single_instance::tests::child_lease_probe","--nocapture"])
            .env("LINGMIAO_TEST_CHILD_LEASE",dir.path()).output().unwrap();
        assert!(result.status.success(),"child lock probe failed");
        assert!(first.take_activation(),"secondary process must request activation");
    }

    #[test]
    fn lease_excludes_other_handles_and_recovers_after_drop() {
        let dir = tempfile::tempdir().unwrap();
        let Launch::Primary(first) = InstanceGuard::acquire(dir.path()).unwrap() else { panic!("primary") };
        assert!(matches!(InstanceGuard::acquire(dir.path()).unwrap(), Launch::Secondary));
        assert!(first.take_activation());
        assert!(!first.take_activation());
        drop(first);
        assert!(matches!(InstanceGuard::acquire(dir.path()).unwrap(), Launch::Primary(_)));
    }
}
