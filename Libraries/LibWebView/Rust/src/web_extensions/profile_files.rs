/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Writing the files that the browser keeps for extensions in the profile. More than one process can run on a profile,
//! as a browser and a headless one, so a file is changed under a lock that they all take, and replaced whole, so that
//! no reader ever sees it half written.

use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

/// Whether the directory of a file is made if it is missing, or the file's lock or write fails then, as for the storage
/// of an extension that was forgotten meanwhile.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MissingDirectory {
    Create,
    Fail,
}

/// Flushes the names of the files in the directory to the disk, where the platform has a way to do that, so that a file
/// that was made, renamed or removed in it stays so.
pub fn sync_directory(directory: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    File::open(directory)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = directory;
    Ok(())
}

/// Makes the directory and those above it that are missing. Each that it makes is flushed to the disk in the directory
/// above it, where the platform has a way to do that, so that it is there for the files that go into it.
pub fn create_directories(directory: &Path) -> std::io::Result<()> {
    if directory.is_dir() {
        return Ok(());
    }
    if let Some(parent) = directory.parent() {
        create_directories(parent)?;
    }
    match std::fs::create_dir(directory) {
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => return Ok(()),
        result => result?,
    }
    if let Some(parent) = directory.parent() {
        // NB: The directory is made either way, so this fails nothing.
        sync_directory(parent).ok();
    }
    Ok(())
}

/// How often, and how far apart, a lock is tried before giving up on it: for two seconds in all.
const LOCK_ATTEMPTS: u32 = 200;
const LOCK_RETRY_INTERVAL: std::time::Duration = std::time::Duration::from_millis(10);

#[derive(Debug)]
pub struct FileLock {
    file: File,
}

impl Drop for FileLock {
    fn drop(&mut self) {
        // A child can keep a copy of the descriptor until exec, so closing ours alone might not release the lock.
        self.file.unlock().ok();
    }
}

/// Takes the lock until the returned guard is dropped.
/// Another process holds the lock only while it changes a file, so one that holds it for longer is stuck, and this
/// gives up rather than wait on it for good.
pub fn lock(lock_path: &Path, missing_directory: MissingDirectory) -> Result<FileLock, String> {
    take_lock(open_lock(lock_path, missing_directory)?, lock_path)
}

/// The message of an error with a lock. Extensions can get it, and their content scripts, so the path, which can have
/// the name of the user, only goes to the log of the browser.
fn lock_error(lock_path: &Path, error: std::io::Error) -> String {
    // NB: eprintln!() panics if it cannot write.
    writeln!(std::io::stderr(), "Could not lock {}: {error}", lock_path.display()).ok();
    format!("Could not lock a file of the profile: {error}")
}

fn open_lock(lock_path: &Path, missing_directory: MissingDirectory) -> Result<File, String> {
    if missing_directory == MissingDirectory::Create
        && let Some(parent) = lock_path.parent()
    {
        create_directories(parent).map_err(|error| lock_error(lock_path, error))?;
    }
    File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(lock_path)
        .map_err(|error| lock_error(lock_path, error))
}

fn take_lock(lock: File, lock_path: &Path) -> Result<FileLock, String> {
    let mut attempts = 0;
    loop {
        match lock.try_lock() {
            Ok(()) => break,
            Err(std::fs::TryLockError::WouldBlock) if attempts < LOCK_ATTEMPTS => {
                attempts += 1;
                std::thread::sleep(LOCK_RETRY_INTERVAL);
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(lock_error(lock_path, std::io::Error::other("another process holds it")));
            }
            // NB: A profile on a file system without locks still works, if without the lock.
            Err(std::fs::TryLockError::Error(error)) if error.kind() == std::io::ErrorKind::Unsupported => break,
            Err(std::fs::TryLockError::Error(error)) => return Err(lock_error(lock_path, error)),
        }
    }
    // NB: Another process may have deleted the directory of the lock while this waited for it, as when the storage of
    //     an extension is forgotten. The lock of a deleted file guards nothing, so this fails as a lock opened after the
    //     deletion does.
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let locked = lock.metadata().map_err(|error| lock_error(lock_path, error))?;
        let current = std::fs::metadata(lock_path).map_err(|error| lock_error(lock_path, error))?;
        if (locked.dev(), locked.ino()) != (current.dev(), current.ino()) {
            return Err(lock_error(lock_path, std::io::ErrorKind::NotFound.into()));
        }
    }
    Ok(FileLock { file: lock })
}

/// Replaces the file at the path with the contents, through a temporary file of a name that no other write uses, which
/// is flushed to the disk before it takes the file's place, so that the file has either what it had or the contents,
/// even if the system goes down meanwhile.
pub fn replace(path: &Path, contents: &[u8], missing_directory: MissingDirectory) -> std::io::Result<()> {
    replace_with_temporary_prefix(path, contents, missing_directory, "")
}

// Package writes share the staging prefix so that the owner can discard
// interrupted writes along with unanswered install prompts at startup.
pub(super) fn replace_with_temporary_prefix(
    path: &Path,
    contents: &[u8],
    missing_directory: MissingDirectory,
    prefix: &str,
) -> std::io::Result<()> {
    static TEMPORARY_FILES: AtomicU64 = AtomicU64::new(0);
    let Some(parent) = path.parent() else {
        return Err(std::io::ErrorKind::InvalidInput.into());
    };
    if missing_directory == MissingDirectory::Create {
        create_directories(parent)?;
    }
    let mut temporary_name = std::ffi::OsString::from(prefix);
    temporary_name.push(path.file_name().unwrap_or_default());
    temporary_name.push(format!(
        ".tmp-{}-{}",
        std::process::id(),
        TEMPORARY_FILES.fetch_add(1, Ordering::Relaxed)
    ));
    let temporary_path = parent.join(temporary_name);
    let write = || -> std::io::Result<()> {
        let mut file = File::create_new(&temporary_path)?;
        file.write_all(contents)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temporary_path, path)
    };
    if let Err(error) = write() {
        // NB: The temporary file may not exist, or not be removable, and either way the write failed.
        std::fs::remove_file(&temporary_path).ok();
        return Err(error);
    }
    // NB: The new name of the file is only durable once its directory is, where the platform has a way to make it so.
    //     The file has been replaced by then, so this fails nothing.
    sync_directory(parent).ok();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::resource_path::tests::TemporaryDirectory;
    use super::*;

    #[test]
    fn a_file_is_replaced_whole_and_leaves_no_temporary_file() {
        let directory = TemporaryDirectory::new("profile-files");
        let path = directory.path.join("area").join("local.json");
        assert!(replace(&path, b"{}", MissingDirectory::Fail).is_err());
        assert!(!path.parent().unwrap().exists());
        replace(&path, b"{}", MissingDirectory::Create).unwrap();
        replace(&path, b"{\"a\":1}", MissingDirectory::Fail).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"{\"a\":1}");
        assert_eq!(std::fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn a_lock_is_held_until_its_guard_is_dropped() {
        let directory = TemporaryDirectory::new("profile-files");
        let lock_path = directory.path.join("local.json.lock");
        assert!(
            lock(
                &directory.path.join("missing").join("local.json.lock"),
                MissingDirectory::Fail
            )
            .is_err()
        );
        let held = lock(&lock_path, MissingDirectory::Fail).unwrap();
        #[cfg(unix)]
        let _inherited_by_child = held.file.try_clone().unwrap();
        let other = File::options().write(true).open(&lock_path).unwrap();
        assert!(matches!(other.try_lock(), Err(std::fs::TryLockError::WouldBlock)));
        drop(held);
        assert!(other.try_lock().is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn a_lock_whose_file_was_deleted_meanwhile_fails() {
        let directory = TemporaryDirectory::new("profile-files");
        let area = directory.path.join("area");
        let lock_path = area.join("local.json.lock");

        // The directory is deleted between the open and the lock, as another process does when it forgets the storage.
        let opened = open_lock(&lock_path, MissingDirectory::Create).unwrap();
        std::fs::remove_dir_all(&area).unwrap();
        let error = take_lock(opened, &lock_path).unwrap_err();
        assert_eq!(error, lock(&lock_path, MissingDirectory::Fail).unwrap_err());

        // The lock file is another one than the opened one.
        let opened = open_lock(&lock_path, MissingDirectory::Create).unwrap();
        std::fs::remove_file(&lock_path).unwrap();
        let replacement = lock(&lock_path, MissingDirectory::Fail).unwrap();
        drop(replacement);
        assert!(take_lock(opened, &lock_path).is_err());
        assert!(lock(&lock_path, MissingDirectory::Fail).is_ok());
    }

    #[test]
    fn lock_errors_do_not_tell_where_the_profile_is() {
        let directory = TemporaryDirectory::new("profile-files-lock-errors");
        let path = directory.path.join("missing").join("file.json.lock");
        let error = lock(&path, MissingDirectory::Fail).err().expect("nothing is locked");
        assert!(error.starts_with("Could not lock a file of the profile: "), "{error}");
        assert!(!error.contains("profile-files-lock-errors"), "{error}");
    }
}
