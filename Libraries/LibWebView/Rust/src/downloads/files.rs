/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The files that downloads make: a temporary one beside the destination, which takes its name in the end.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io::{Error, Result};
use std::path::{MAIN_SEPARATOR_STR, Path, PathBuf};
use std::time::{Duration, SystemTime};

use libwebcommon_rust::loader::download_filename::{
    MAXIMUM_FILENAME_LENGTH, numbered_download_filename, truncate_filename,
};

use super::DownloadId;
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
pub fn temporary_path(destination: &Path, download: DownloadId) -> Result<PathBuf> {
    let mut random = [0; 16];
    getrandom::fill(&mut random).map_err(Error::other)?;
    // NB: This is a version 4 UUID.
    let random = u128::from_be_bytes(random) & !(0xf << 76) & !(0b11 << 62) | 4 << 76 | 0b10 << 62;
    let hex = format!("{random:032x}");
    let suffix = format!(
        ".{}.{}-{}-{}-{}-{}.download",
        download.0,
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    );

    let mut name = truncate_filename(name_of(destination), MAXIMUM_FILENAME_LENGTH - suffix.len()).to_vec();
    name.extend_from_slice(suffix.as_bytes());
    Ok(path_in(directory_of(destination), path_from_bytes(&name).as_os_str()))
}

fn is_temporary_name(name: &[u8]) -> bool {
    let parts: Vec<_> = name
        .split(|&byte| byte == b'.')
        .filter(|part| !part.is_empty())
        .collect();
    matches!(parts[..], [_, .., id, uuid, b"download"] if uuid.len() == 36 && id.iter().all(u8::is_ascii_digit))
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

/// Gives the complete file its name. A file that appeared at the destination while the download ran is not the
/// download's to replace, unless the user chose so. It then takes the first free numbered name beside it. `move_file`
/// fails with `AlreadyExists` if there is a file that it may not replace.
pub fn move_to_destination(
    temporary_path: &Path,
    destination: &Path,
    move_file: impl Fn(&Path, &Path) -> Result<()>,
) -> Result<PathBuf> {
    let mut path = destination.to_owned();
    let mut index = 0;
    loop {
        match move_file(temporary_path, &path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                index += 1;
                path = numbered(directory_of(destination), name_of(destination), index);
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
        for name in ["a.txt", "..odd..name", &long_name] {
            let destination = Path::new("/d").join(name);
            let path = temporary_path(&destination, DownloadId(7)).unwrap();
            assert_eq!(path.parent(), Some(Path::new("/d")));
            assert_ne!(path, temporary_path(&destination, DownloadId(7)).unwrap());
            let name = name_of(&path);
            assert!(is_temporary_name(name));
            assert!(name.len() <= MAXIMUM_FILENAME_LENGTH);
            assert!(path.to_str().unwrap().contains(".7."));
        }
    }

    #[test]
    #[cfg(unix)]
    fn temporary_paths_keep_names_that_are_not_text() {
        let path = temporary_path(&path_from_bytes(b"/d/\xff.bin"), DownloadId(1)).unwrap();
        assert!(name_of(&path).starts_with(b"\xff.bin.1."));
    }

    #[test]
    fn only_names_of_partial_files_are_temporary() {
        const UUID: &str = "11111111-2222-4333-8444-555555555555";
        for (name, expected) in [
            (format!("a.7.{UUID}.download"), true),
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
