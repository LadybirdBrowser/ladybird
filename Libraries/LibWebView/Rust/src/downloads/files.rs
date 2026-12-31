/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Downloads write to temporary files, then move them to their destinations when complete.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io::{Error, Result};
use std::path::{MAIN_SEPARATOR_STR, Path, PathBuf};
use std::time::{Duration, SystemTime};

use libwebcommon_rust::loader::download_filename::{
    MAXIMUM_FILENAME_LENGTH, is_reserved_device_name, numbered_download_filename, truncate_filename,
};

use super::DownloadId;
use super::record::Format;
use crate::ffi_bytes::path_from_bytes;

/// Another browser may well be downloading right now, and its partial files look exactly like ours. Only files that are
/// old enough that nothing could plausibly still be writing to them are taken for orphans.
const MINIMUM_ORPHAN_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// Whether a file that is opened to read and write must be a new one.
#[derive(Clone, Copy, Eq, PartialEq)]
pub enum MustBeNew {
    No,
    Yes,
}

/// Opens the file, and makes it if there is none.
pub fn open(path: &Path, must_be_new: MustBeNew) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    match must_be_new {
        MustBeNew::Yes => options.create_new(true),
        MustBeNew::No => options.create(true).truncate(false),
    };
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o644);
    options.open(path)
}

pub fn directory_of(path: &Path) -> &Path {
    path.parent().unwrap_or(path)
}

fn name_of(path: &Path) -> &[u8] {
    path.file_name().unwrap_or_default().as_encoded_bytes()
}

/// The path of a file with the name right in the directory.
///
/// NB: `Path::join()` leaves the directory if the name looks like an absolute path, or like one on a drive.
fn path_in(directory: &Path, name: &OsStr) -> PathBuf {
    let mut path = directory.as_os_str().to_owned();
    if !path.is_empty() && !path.as_encoded_bytes().ends_with(MAIN_SEPARATOR_STR.as_bytes()) {
        path.push(MAIN_SEPARATOR_STR);
    }
    path.push(name);
    path.into()
}

fn numbered(directory: &Path, name: &[u8], index: u64) -> PathBuf {
    path_in(
        directory,
        path_from_bytes(&numbered_download_filename(name, index)).as_os_str(),
    )
}

/// A path in the directory that is free for a file with the name: that name, or the first free one with a number.
pub fn free_path_in(directory: &Path, name: &Path, is_free: impl Fn(&Path) -> bool) -> PathBuf {
    let path = path_in(directory, name.as_os_str());
    if is_free(&path) {
        return path;
    }
    let name = name.as_os_str().as_encoded_bytes();
    (1..)
        .map(|index| numbered(directory, name, index))
        .find(|path| is_free(path))
        .expect("some number should be free")
}

/// The path that a file is written to until it is complete. It has a random part, so no server can foresee it.
pub fn temporary_path(directory: &Path, destination: &Path, download: DownloadId, format: Format) -> PathBuf {
    let mut random = [0; 16];
    ak::fill_with_random(&mut random);
    // NB: This is a version 4 UUID.
    let random = u128::from_be_bytes(random) & !(0xf << 76) & !(0b11 << 62) | 4 << 76 | 0b10 << 62;
    let hex = format!("{random:032x}");
    // Older browsers only recognize hyphenated UUIDs. Don't let their orphan cleanup
    // remove files whose records they can't read.
    let uuid = match format {
        Format::Original => format!(
            "{}-{}-{}-{}-{}",
            &hex[..8],
            &hex[8..12],
            &hex[12..16],
            &hex[16..20],
            &hex[20..]
        ),
        Format::WithPolicy(_) => hex,
    };
    let suffix = format!(".{}.{uuid}.download", download.0);

    let prefix = "_";
    let room = MAXIMUM_FILENAME_LENGTH - prefix.len() - suffix.len();
    let mut name = truncate_filename(name_of(destination), room).to_vec();
    name.extend_from_slice(suffix.as_bytes());
    // NB: Shortening can turn a name into a device's, since the spaces before its first dot don't count.
    if is_reserved_device_name(&String::from_utf8_lossy(&name)) {
        name.splice(0..0, prefix.bytes());
    }
    path_in(directory, path_from_bytes(&name).as_os_str())
}

fn is_temporary_name(name: &[u8]) -> bool {
    let parts: Vec<_> = name
        .split(|&byte| byte == b'.')
        .filter(|part| !part.is_empty())
        .collect();
    matches!(parts[..], [_, .., id, uuid, b"download"] if id.iter().all(u8::is_ascii_digit)
        && (uuid.len() == 36 || (uuid.len() == 32 && uuid.iter().all(u8::is_ascii_hexdigit))))
}

/// Removes what earlier runs of the browser left in the directories.
pub fn remove_orphans(directories: &HashSet<PathBuf>, paths_in_use: &HashSet<PathBuf>) {
    let now = SystemTime::now();
    let is_old = |path: &Path| {
        std::fs::metadata(path)
            .and_then(|metadata| metadata.modified())
            .is_ok_and(|modified| now.duration_since(modified).is_ok_and(|age| age >= MINIMUM_ORPHAN_AGE))
    };
    for entry in directories.iter().filter_map(|path| path.read_dir().ok()).flatten() {
        let Ok(entry) = entry else { break };
        let path = entry.path();
        if is_temporary_name(name_of(&path)) && !paths_in_use.contains(&path) && is_old(&path) {
            // NB: What cannot be removed stays for the next time.
            std::fs::remove_file(&path).ok();
        }
    }
}

// A download chosen by an extension may name subdirectories of the downloads directory.
// Keep partial files directly in the downloads directory throughout transfers, retries and
// restarts. Only the final move needs to visit the directories named by the extension.
fn subdirectories<'a>(root: &Path, destination: &'a Path) -> Result<impl Iterator<Item = Result<&'a OsStr>>> {
    use std::path::Component;

    let relative = directory_of(destination)
        .strip_prefix(root)
        .map_err(|_| Error::other("Invalid download directory"))?;
    Ok(relative.components().map(|component| match component {
        Component::Normal(name) => Ok(name),
        _ => Err(Error::other("Invalid download directory")),
    }))
}

#[cfg(unix)]
fn open_subdirectory(root: &Path, destination: &Path) -> Result<std::os::fd::OwnedFd> {
    use rustix::fs::{Mode, OFlags, mkdirat, open, openat};
    use rustix::io::Errno;

    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY;
    let mut directory = open(root, flags, Mode::empty())?;
    for name in subdirectories(root, destination)? {
        let name = name?;
        match mkdirat(&directory, name, Mode::from_raw_mode(0o755)) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(error) => return Err(error.into()),
        }
        directory = openat(&directory, name, flags | OFlags::NOFOLLOW, Mode::empty())?;
    }
    Ok(directory)
}

// Publish the completed file relative to the open directory without replacing an existing file.
#[cfg(unix)]
fn move_into_subdirectory(directory: &std::os::fd::OwnedFd, from: &Path, to: &Path) -> Result<()> {
    use rustix::fs::{AtFlags, CWD, linkat};

    let name = to
        .file_name()
        .ok_or_else(|| Error::other("Invalid download filename"))?;
    #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
    {
        use rustix::fs::{RenameFlags, renameat_with};
        use rustix::io::Errno;

        match renameat_with(CWD, from, directory, name, RenameFlags::NOREPLACE) {
            Ok(()) => return Ok(()),
            Err(Errno::INVAL | Errno::NOSYS | Errno::OPNOTSUPP) => {}
            Err(error) => return Err(error.into()),
        }
    }
    linkat(CWD, from, directory, name, AtFlags::empty())?;
    // The destination is complete. A partial file left behind can be cleaned up as an orphan.
    std::fs::remove_file(from).ok();
    Ok(())
}

// Keep each directory open without sharing delete access until the move is complete.
#[cfg(windows)]
fn open_subdirectory(root: &Path, destination: &Path) -> Result<Vec<File>> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    let mut handles = Vec::new();
    let mut path = root.to_owned();
    for name in subdirectories(root, destination)? {
        path.push(name?);
        if let Err(error) = std::fs::create_dir(&path)
            && error.kind() != std::io::ErrorKind::AlreadyExists
        {
            return Err(error);
        }
        let directory = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES.0)
            .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE).0)
            .custom_flags((FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS).0)
            .open(&path)?;
        let metadata = directory.metadata()?;
        if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            return Err(Error::other("Invalid download directory"));
        }
        handles.push(directory);
    }
    Ok(handles)
}

/// Gives the complete file its name. A file that appeared at the destination while the download ran is not the
/// download's to replace, unless the user chose so. It then takes the first free numbered name beside it. `move_file`
/// fails with `AlreadyExists` if there is a file that it may not replace.
pub fn move_to_destination(
    temporary_path: &Path,
    destination: &Path,
    move_file: impl Fn(&Path, &Path) -> Result<()>,
) -> Result<PathBuf> {
    let root = directory_of(temporary_path);
    let directory = (root != directory_of(destination))
        .then(|| open_subdirectory(root, destination))
        .transpose()?;
    let move_to = |path: &Path| {
        #[cfg(unix)]
        if let Some(directory) = &directory {
            return move_into_subdirectory(directory, temporary_path, path);
        }
        #[cfg(windows)]
        let _keep_open = &directory;
        move_file(temporary_path, path)
    };

    let mut path = destination.to_owned();
    let mut index = 0;
    loop {
        match move_to(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                index += 1;
                path = numbered(directory_of(destination), name_of(destination), index);
            }
            Err(error) if error.kind() == std::io::ErrorKind::CrossesDevices && directory.is_some() => {
                return Err(Error::new(
                    error.kind(),
                    "The destination folder must be on the same filesystem as the downloads folder",
                ));
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_never_leaves_the_directory() {
        let directory = Path::new("/downloads");
        assert_eq!(path_in(directory, OsStr::new("a")), Path::new("/downloads/a"));
        assert_eq!(path_in(Path::new("/"), OsStr::new("a")), Path::new("/a"));
        assert_eq!(path_in(Path::new(""), OsStr::new("a")), Path::new("a"));
        assert!(path_in(directory, OsStr::new("/etc/passwd")).starts_with(directory));
    }

    #[test]
    fn a_taken_name_gets_the_first_free_number() {
        let taken = ["/d/a.txt", "/d/a (1).txt", "/d/a (3).txt"].map(PathBuf::from);
        let is_free = |path: &Path| !taken.iter().any(|taken| taken == path);
        let free = |name| free_path_in(Path::new("/d"), Path::new(name), is_free);
        assert_eq!(free("a.txt"), Path::new("/d/a (2).txt"));
        assert_eq!(free("b.txt"), Path::new("/d/b.txt"));
    }

    #[test]
    fn temporary_paths_are_beside_the_destination_and_known_again() {
        let long_name = "é".repeat(200);
        let device_once_shortened = format!("CON{}x", " ".repeat(250));
        for name in ["a.txt", "..odd..name", &long_name, &device_once_shortened] {
            let destination = Path::new("/d").join(name);
            let path = temporary_path(Path::new("/d"), &destination, DownloadId(7), Format::Original);
            assert_eq!(path.parent(), Some(Path::new("/d")));
            assert_ne!(
                path,
                temporary_path(Path::new("/d"), &destination, DownloadId(7), Format::Original)
            );
            let name = name_of(&path);
            assert!(is_temporary_name(name));
            assert!(name.len() <= MAXIMUM_FILENAME_LENGTH);
            assert!(!is_reserved_device_name(std::str::from_utf8(name).unwrap()));
            assert!(path.to_str().unwrap().contains(".7."));
        }
    }

    #[test]
    #[cfg(unix)]
    fn temporary_paths_keep_names_that_are_not_text() {
        let path = temporary_path(
            Path::new("/d"),
            &path_from_bytes(b"/d/\xff.bin"),
            DownloadId(1),
            Format::Original,
        );
        assert!(name_of(&path).starts_with(b"\xff.bin.1."));
    }

    #[test]
    fn only_names_of_partial_files_are_temporary() {
        const UUID: &str = "11111111-2222-4333-8444-555555555555";
        for (name, expected) in [
            (format!("a.7.{UUID}.download"), true),
            (format!("a.7.{}.download", UUID.replace('-', "")), true),
            (format!("a.b.7.{UUID}.download"), true),
            (format!(".7.{UUID}.download"), false),
            (format!("a.x.{UUID}.download"), false),
            (format!("a.7.{UUID}.part"), false),
            ("a.7.short.download".to_owned(), false),
            ("download".to_owned(), false),
            (String::new(), false),
        ] {
            assert_eq!(is_temporary_name(name.as_bytes()), expected, "{name}");
        }
    }

    #[test]
    fn a_file_moves_beside_those_that_it_may_not_replace() {
        let moved = move_to_destination(Path::new("/d/t"), Path::new("/d/a.txt"), |_, to| {
            if to == Path::new("/d/a (2).txt") {
                Ok(())
            } else {
                Err(std::io::ErrorKind::AlreadyExists.into())
            }
        });
        assert_eq!(moved.unwrap(), Path::new("/d/a (2).txt"));
        let failure = move_to_destination(Path::new("/d/t"), Path::new("/d/a.txt"), |_, _| {
            Err(std::io::ErrorKind::PermissionDenied.into())
        });
        assert_eq!(failure.unwrap_err().kind(), std::io::ErrorKind::PermissionDenied);
    }
}
