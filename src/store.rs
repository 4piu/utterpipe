//! A small cross-process store used by the deterministic fake provider.
//!
//! It demonstrates the v1 mutation-lock, atomic activation, and runtime-lease
//! requirements without prescribing a provider's metadata schema.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use fs2::{FileExt, lock_contended_error};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("shared provider resource is busy")]
    Busy,
    #[error("no active artifact version is installed")]
    Missing,
    #[error("invalid artifact version")]
    InvalidVersion,
    #[error("store I/O failed: {0}")]
    Io(#[from] io::Error),
}

#[derive(Clone, Debug)]
pub struct FakeStore {
    root: PathBuf,
}

pub struct MutationGuard {
    _file: File,
}

pub struct ArtifactLease {
    pub version: String,
    _file: File,
}

impl FakeStore {
    /// Opens a management view, creating the store metadata directories.
    pub fn management(root: impl Into<PathBuf>) -> Result<Self, StoreError> {
        let store = Self { root: root.into() };
        fs::create_dir_all(store.root.join("versions"))?;
        fs::create_dir_all(store.root.join("tmp"))?;
        store.open_lock_file("runtime.lock", true)?;
        Ok(store)
    }

    /// Opens a runtime view without creating or mutating anything.
    pub fn runtime(root: impl Into<PathBuf>) -> Result<Self, StoreError> {
        let store = Self { root: root.into() };
        if !store.root.join("versions").is_dir() {
            return Err(StoreError::Missing);
        }
        Ok(store)
    }

    pub fn try_mutation(&self) -> Result<MutationGuard, StoreError> {
        let file = self.open_mutation_lock(true)?;
        file.try_lock_exclusive().map_err(lock_error)?;
        Ok(MutationGuard { _file: file })
    }

    pub fn install_and_activate(&self, version: &str, payload: &[u8]) -> Result<(), StoreError> {
        validate_version(version)?;
        let _guard = self.try_mutation()?;
        let destination = self.root.join("versions").join(version);
        if !destination.exists() {
            let temporary = self
                .root
                .join("tmp")
                .join(format!("install-{}-{version}", std::process::id()));
            if temporary.exists() {
                fs::remove_dir_all(&temporary)?;
            }
            fs::create_dir(&temporary)?;
            write_synced(&temporary.join("artifact.bin"), payload)?;
            write_synced(&temporary.join("lease.lock"), b"lease\n")?;
            fs::rename(&temporary, &destination)?;
        }
        let _runtime_guard = self.lock_runtime_view_exclusive()?;
        self.publish_active(version)
    }

    pub fn active_version(&self) -> Result<String, StoreError> {
        let _guard = self.lock_runtime_view()?;
        self.active_version_unlocked()
    }

    fn active_version_unlocked(&self) -> Result<String, StoreError> {
        let version = fs::read_to_string(self.root.join("active"))?;
        let version = version.trim().to_owned();
        validate_version(&version)?;
        if !self.root.join("versions").join(&version).is_dir() {
            return Err(StoreError::Missing);
        }
        Ok(version)
    }

    pub fn lease_active(&self) -> Result<ArtifactLease, StoreError> {
        let _guard = self.lock_runtime_view()?;
        let version = self.active_version_unlocked()?;
        let file = OpenOptions::new()
            .read(true)
            .write(false)
            .open(self.root.join("versions").join(&version).join("lease.lock"))?;
        FileExt::try_lock_shared(&file).map_err(lock_error)?;
        Ok(ArtifactLease {
            version,
            _file: file,
        })
    }

    pub fn remove_active(&self) -> Result<String, StoreError> {
        let _guard = self.try_mutation()?;
        let _runtime_guard = self.lock_runtime_view_exclusive()?;
        let version = self.active_version_unlocked()?;
        let directory = self.root.join("versions").join(&version);
        let lease = OpenOptions::new()
            .read(true)
            .write(true)
            .open(directory.join("lease.lock"))?;
        lease.try_lock_exclusive().map_err(lock_error)?;

        // Remove the active pointer first. A crash after this atomic unlink may
        // leave an unreferenced immutable version, but never a live pointer to a
        // missing/partial directory. A later install can safely reactivate it.
        match fs::remove_file(self.root.join("active")) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let retired = self
            .root
            .join("tmp")
            .join(format!("retired-{}-{version}", std::process::id()));
        // Windows will not rename a directory containing a byte-range-locked
        // file. The runtime-view guard still excludes new leases here.
        drop(lease);
        fs::rename(&directory, &retired)?;
        fs::remove_dir_all(retired)?;
        Ok(version)
    }

    fn open_mutation_lock(&self, create: bool) -> Result<File, StoreError> {
        self.open_lock_file("mutation.lock", create)
    }

    fn open_lock_file(&self, name: &str, create: bool) -> Result<File, StoreError> {
        let result = OpenOptions::new()
            .create(create)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.root.join(name));
        match result {
            Ok(file) => Ok(file),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Err(StoreError::Missing),
            Err(error) => Err(error.into()),
        }
    }

    fn lock_runtime_view(&self) -> Result<MutationGuard, StoreError> {
        let file = self.open_lock_file("runtime.lock", false)?;
        FileExt::lock_shared(&file)?;
        Ok(MutationGuard { _file: file })
    }

    fn lock_runtime_view_exclusive(&self) -> Result<MutationGuard, StoreError> {
        let file = self.open_lock_file("runtime.lock", false)?;
        FileExt::lock_exclusive(&file)?;
        Ok(MutationGuard { _file: file })
    }

    fn publish_active(&self, version: &str) -> Result<(), StoreError> {
        let mut temporary = tempfile::NamedTempFile::new_in(self.root.join("tmp"))?;
        temporary.write_all(format!("{version}\n").as_bytes())?;
        temporary.as_file().sync_all()?;
        temporary
            .persist(self.root.join("active"))
            .map_err(|error| error.error)?;
        Ok(())
    }
}

fn lock_error(error: io::Error) -> StoreError {
    if error.raw_os_error() == lock_contended_error().raw_os_error()
        || matches!(
            error.kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::PermissionDenied
        )
    {
        StoreError::Busy
    } else {
        StoreError::Io(error)
    }
}

fn validate_version(version: &str) -> Result<(), StoreError> {
    if version.is_empty()
        || version.len() > 64
        || !version
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
    {
        return Err(StoreError::InvalidVersion);
    }
    Ok(())
}

fn write_synced(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    let mut file = File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::TryRecvError;

    use super::*;

    #[test]
    fn multiple_runtimes_share_and_block_removal() {
        let temporary = tempfile::tempdir().unwrap();
        let store = FakeStore::management(temporary.path()).unwrap();
        store.install_and_activate("v1", b"one").unwrap();
        let first = FakeStore::runtime(temporary.path())
            .unwrap()
            .lease_active()
            .unwrap();
        let second = FakeStore::runtime(temporary.path())
            .unwrap()
            .lease_active()
            .unwrap();
        assert_eq!(first.version, "v1");
        assert_eq!(second.version, "v1");
        let removal = store.remove_active();
        assert!(
            matches!(removal, Err(StoreError::Busy)),
            "unexpected removal result: {removal:?}"
        );
        drop((first, second));
        assert_eq!(store.remove_active().unwrap(), "v1");
    }

    #[test]
    fn activation_has_old_or_new_visibility() {
        let temporary = tempfile::tempdir().unwrap();
        let store = FakeStore::management(temporary.path()).unwrap();
        store.install_and_activate("v1", b"one").unwrap();
        assert_eq!(store.active_version().unwrap(), "v1");
        store.install_and_activate("v2", b"two").unwrap();
        assert_eq!(store.active_version().unwrap(), "v2");
    }

    #[test]
    fn concurrent_reads_never_observe_missing_or_partial_activation() {
        let temporary = tempfile::tempdir().unwrap();
        let store = FakeStore::management(temporary.path()).unwrap();
        store.install_and_activate("v1", b"one").unwrap();
        store.install_and_activate("v2", b"two").unwrap();
        store.install_and_activate("v1", b"one").unwrap();
        let (finished_tx, finished_rx) = std::sync::mpsc::channel();
        let writer_store = store.clone();
        let writer = std::thread::spawn(move || {
            let result = (0..200).try_for_each(|index| {
                let version = if index % 2 == 0 { "v2" } else { "v1" };
                writer_store.install_and_activate(version, version.as_bytes())
            });
            finished_tx.send(result).unwrap();
        });
        loop {
            match finished_rx.try_recv() {
                Ok(result) => {
                    result.unwrap();
                    break;
                }
                Err(TryRecvError::Empty) => assert!(matches!(
                    store.active_version().unwrap().as_str(),
                    "v1" | "v2"
                )),
                Err(TryRecvError::Disconnected) => panic!("activation writer disconnected"),
            }
        }
        writer.join().unwrap();
    }

    #[test]
    fn competing_mutations_fail_promptly() {
        let temporary = tempfile::tempdir().unwrap();
        let store = FakeStore::management(temporary.path()).unwrap();
        let _guard = store.try_mutation().unwrap();
        assert!(matches!(store.try_mutation(), Err(StoreError::Busy)));
    }

    #[test]
    fn roots_are_independent() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let a = FakeStore::management(first.path()).unwrap();
        let b = FakeStore::management(second.path()).unwrap();
        a.install_and_activate("a", b"a").unwrap();
        b.install_and_activate("b", b"b").unwrap();
        assert_eq!(a.active_version().unwrap(), "a");
        assert_eq!(b.active_version().unwrap(), "b");
    }
}
