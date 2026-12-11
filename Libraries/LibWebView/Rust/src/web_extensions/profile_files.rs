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

/// How often, and how far apart, a lock is tried before giving up on it: for two seconds in all.
const LOCK_ATTEMPTS: u32 = 200;
const LOCK_RETRY_INTERVAL: std::time::Duration = std::time::Duration::from_millis(10);

/// Takes the lock of the file at the path, which is a file of its own, and is released when the returned file closes.
/// Another process holds the lock only while it changes a file, so one that holds it for longer is stuck, and this
/// gives up rather than wait on it for good.
pub fn lock(lock_path: &Path) -> Result<File, String> {
    let lock_error = |error: std::io::Error| format!("Could not lock {}: {error}", lock_path.display());
    if let Some(parent) = lock_path.parent() {
        std::fs::create_dir_all(parent).map_err(lock_error)?;
    }
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(lock_path)
        .map_err(lock_error)?;
    let mut attempts = 0;
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(lock),
            Err(std::fs::TryLockError::WouldBlock) if attempts < LOCK_ATTEMPTS => {
                attempts += 1;
                std::thread::sleep(LOCK_RETRY_INTERVAL);
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(format!(
                    "Could not lock {}: another process holds it",
                    lock_path.display()
                ));
            }
            // NB: A profile on a file system without locks still works, if without the lock.
            Err(std::fs::TryLockError::Error(error)) if error.kind() == std::io::ErrorKind::Unsupported => {
                return Ok(lock);
            }
            Err(std::fs::TryLockError::Error(error)) => return Err(lock_error(error)),
        }
    }
}

/// Replaces the file at the path with the contents, through a temporary file of a name that no other write uses, which
/// is flushed to the disk before it takes the file's place, so that the file has either what it had or the contents,
/// even if the system goes down meanwhile.
pub fn replace(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    static TEMPORARY_FILES: AtomicU64 = AtomicU64::new(0);
    let Some(parent) = path.parent() else {
        return Err(std::io::ErrorKind::InvalidInput.into());
    };
    std::fs::create_dir_all(parent)?;
    let mut temporary_name = path.file_name().unwrap_or_default().to_os_string();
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
    #[cfg(unix)]
    File::open(parent).and_then(|directory| directory.sync_all()).ok();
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
        replace(&path, b"{}").unwrap();
        replace(&path, b"{\"a\":1}").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"{\"a\":1}");
        assert_eq!(std::fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn a_lock_is_held_until_its_file_closes() {
        let directory = TemporaryDirectory::new("profile-files");
        let lock_path = directory.path.join("local.json.lock");
        let held = lock(&lock_path).unwrap();
        let other = File::options().write(true).open(&lock_path).unwrap();
        assert!(matches!(other.try_lock(), Err(std::fs::TryLockError::WouldBlock)));
        drop(held);
        assert!(other.try_lock().is_ok());
    }
}
