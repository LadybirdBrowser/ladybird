/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Writing the JSON files that the browser keeps in the profile.

use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Result, Write};
use std::path::{Path, PathBuf};

use crate::ffi_bytes::FfiBytes;
use crate::rust_panic::abort_on_panic;

/// Replaces the file at the path with the contents, whole, so that no reader ever sees it half written. The directories
/// above a missing file are made. A symbolic link stays, and what it points to is replaced. A file that the user may not
/// write to is left alone, and one that is replaced keeps its permissions and group.
pub fn write(path: &Path, contents: &[u8]) -> Result<()> {
    if let Some(directory) = path.parent().filter(|directory| !directory.as_os_str().is_empty()) {
        create_directories(directory)?;
    }

    let destination = destination(path)?;
    let replaced_file = match std::fs::metadata(&destination) {
        Ok(metadata) if !metadata.is_file() => return Err(ErrorKind::InvalidInput.into()),
        Ok(metadata) => {
            // NB: The file can be gone by now, which leaves nothing that could refuse the write.
            match OpenOptions::new().append(true).open(&destination) {
                Err(error) if error.kind() != ErrorKind::NotFound => return Err(error),
                _ => Some(metadata),
            }
        }
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };

    let mut random = [0; 8];
    getrandom::fill(&mut random).map_err(std::io::Error::other)?;
    let temporary_path = destination.with_file_name(format!(".{:016x}.tmp", u64::from_ne_bytes(random)));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, if replaced_file.is_some() { 0o600 } else { 0o644 });
    let mut file = options.open(&temporary_path)?;

    let result = file
        .write_all(contents)
        .and_then(|()| match &replaced_file {
            Some(replaced_file) => take_over_permissions(&file, replaced_file),
            None => Ok(()),
        })
        .and_then(|()| {
            // NB: Windows does not rename a file that is open.
            drop(file);
            std::fs::rename(&temporary_path, &destination)
        });
    if result.is_err() {
        // NB: The write failed whether or not the temporary file can be removed.
        std::fs::remove_file(&temporary_path).ok();
    }
    result
}

fn create_directories(directory: &Path) -> Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o755);
    builder.create(directory)
}

/// The file that the path leads to through symbolic links, which need not exist.
#[cfg(unix)]
fn destination(path: &Path) -> Result<PathBuf> {
    let mut path = path.to_owned();
    while path.is_symlink() {
        match std::fs::canonicalize(&path) {
            Err(error) if error.kind() == ErrorKind::NotFound => {
                // NB: Joining a target that is an absolute path gives the target.
                let target = std::fs::read_link(&path)?;
                path = path.with_file_name("").join(target);
            }
            result => return result,
        }
    }
    Ok(path)
}

/// Symbolic links are not followed on Windows, where the file takes the place of one.
#[cfg(not(unix))]
fn destination(path: &Path) -> Result<PathBuf> {
    Ok(path.to_owned())
}

#[cfg(unix)]
fn take_over_permissions(file: &File, replaced_file: &std::fs::Metadata) -> Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let mut permissions = replaced_file.mode() & 0o777;
    if file.metadata()?.gid() != replaced_file.gid()
        && std::os::unix::fs::fchown(file, None, Some(replaced_file.gid())).is_err()
    {
        // NB: The permissions were for a group that this file is not of.
        permissions &= !0o077;
    }
    file.set_permissions(std::fs::Permissions::from_mode(permissions))
}

#[cfg(not(unix))]
fn take_over_permissions(_file: &File, _replaced_file: &std::fs::Metadata) -> Result<()> {
    Ok(())
}

/// Writes the file as `write()` does. Returns zero, or the error code of the operating system if that failed.
///
/// # Safety
/// The arguments must lend their bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_write_json_file(path: FfiBytes, contents: FfiBytes) -> i32 {
    const INVALID_ARGUMENT: i32 = if cfg!(windows) { 87 } else { 22 };
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let (path, contents) = unsafe { (path.to_path(), contents.as_slice()) };
        match write(&path, contents) {
            Ok(()) => 0,
            Err(error) => error.raw_os_error().unwrap_or(INVALID_ARGUMENT),
        }
    })
}
