/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Finds the file that the path of an extension URL names, without leaving the extension's directory.
//!
//! The path comes from a URL that a web page may have made up, so it is taken apart and checked before it comes near
//! the file system: each segment is percent-decoded, and one that decodes to nothing, to "." or "..", or to something
//! with a separator or a NUL in it is refused. The file found is then resolved to its real path, symbolic links and
//! all, which must still be inside the extension's directory, and must be a regular file.

use std::fs::File;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use liburl_rust::url::percent_decode_bytes;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResourcePathError {
    /// The path does not start with "/".
    NotAbsolute,
    /// A segment of the path is empty, as in "a//b" or "dir/", or is "." or "..".
    InvalidSegment,
    /// A segment decodes to something with "/", "\" or NUL in it, or to something that is not UTF-8.
    InvalidCharacter,
    /// There is no such file, or it is not a regular file.
    NotFound,
    /// The file is outside of the extension's directory, which a symbolic link can lead to.
    OutsideOfRoot,
    /// The file is longer than the browser reads.
    TooLarge,
    /// The file is in a packed extension, which has corrupt data for it.
    Corrupt,
}

/// The longest file of an extension that the browser reads.
pub const MAX_RESOURCE_LENGTH: u64 = 64 * 1024 * 1024;

/// Only the path of a page URL identifies its file. Keep any query and fragment for navigation.
pub(super) fn split_page_path(url: &str) -> (&str, &str) {
    url.split_at(url.find(['?', '#']).unwrap_or(url.len()))
}

/// The decoded segments of the path of an extension URL, such as ["js", "main.js"] for "/js/main.js".
pub fn decode_url_path(url_path: &str) -> Result<Vec<String>, ResourcePathError> {
    let Some(relative_path) = url_path.strip_prefix('/') else {
        return Err(ResourcePathError::NotAbsolute);
    };
    relative_path
        .split('/')
        .map(|segment| {
            let decoded = percent_decode_bytes(segment.as_bytes());
            if decoded.iter().any(|byte| matches!(byte, b'/' | b'\\' | 0)) {
                return Err(ResourcePathError::InvalidCharacter);
            }
            let decoded = String::from_utf8(decoded).map_err(|_| ResourcePathError::InvalidCharacter)?;
            if decoded.is_empty() || decoded == "." || decoded == ".." {
                return Err(ResourcePathError::InvalidSegment);
            }
            Ok(decoded)
        })
        .collect()
}

/// A file of an extension: its real path, and that path relative to the extension's directory with "/" between its
/// segments. On a file system that ignores case, the relative path has the case of the file's name on disk, which can
/// differ from the case that the URL asked for.
#[derive(Debug)]
pub struct ResolvedResource {
    pub path: PathBuf,
    pub relative_path: String,
}

/// Finds the regular file that the path of an extension URL names inside the root, which is the canonical path of the
/// extension's directory.
pub fn resolve(root: &Path, url_path: &str) -> Result<ResolvedResource, ResourcePathError> {
    let segments = decode_url_path(url_path)?;
    let mut path = root.to_path_buf();
    for segment in &segments {
        // NB: Each segment is a plain name now. Joining one that the platform takes for a root or a prefix, as with a
        //     drive letter, would replace the whole path, so the components are checked as well.
        let mut components = Path::new(segment).components();
        if !matches!(
            (components.next(), components.next()),
            (Some(Component::Normal(_)), None)
        ) {
            return Err(ResourcePathError::InvalidSegment);
        }
        path.push(segment);
    }

    let canonical_path = std::fs::canonicalize(&path).map_err(|_| ResourcePathError::NotFound)?;
    let Ok(relative) = canonical_path.strip_prefix(root) else {
        return Err(ResourcePathError::OutsideOfRoot);
    };
    let relative_path = relative
        .components()
        .map(|component| match component {
            Component::Normal(name) => name.to_str().ok_or(ResourcePathError::InvalidCharacter),
            _ => Err(ResourcePathError::OutsideOfRoot),
        })
        .collect::<Result<Vec<_>, _>>()?
        .join("/");
    if relative_path.is_empty() {
        return Err(ResourcePathError::NotFound);
    }
    Ok(ResolvedResource {
        path: canonical_path,
        relative_path,
    })
}

// Check the type before opening (a FIFO can block), and check the open file again.
fn open_regular_file(path: &Path, max_length: u64) -> Result<(File, u64), ResourcePathError> {
    let check = |metadata: std::fs::Metadata| {
        if !metadata.is_file() {
            return Err(ResourcePathError::NotFound);
        }
        if metadata.len() > max_length {
            return Err(ResourcePathError::TooLarge);
        }
        Ok(metadata.len())
    };
    check(std::fs::symlink_metadata(path).map_err(|_| ResourcePathError::NotFound)?)?;
    let file = File::open(path).map_err(|_| ResourcePathError::NotFound)?;
    let length = check(file.metadata().map_err(|_| ResourcePathError::NotFound)?)?;
    Ok((file, length))
}

/// Compare a legacy package with an incoming one without buffering a second archive.
pub(super) fn matches_contents(path: &Path, contents: &[u8]) -> bool {
    let Ok((mut file, length)) = open_regular_file(path, contents.len() as u64) else {
        return false;
    };
    if length != contents.len() as u64 {
        return false;
    }
    let mut buffer = [0; 8192];
    for chunk in contents.chunks(buffer.len()) {
        let bytes = &mut buffer[..chunk.len()];
        if file.read_exact(bytes).is_err() || bytes != chunk {
            return false;
        }
    }
    matches!(file.read(&mut buffer[..1]), Ok(0))
}

/// Reads the file at the path, which resolve() found, if it is a regular file of at most the length. Its type and
/// length are checked before it is opened, since opening a FIFO waits for a writer, and again once it is open.
pub fn read_at_most(path: &Path, max_length: u64) -> Result<Vec<u8>, ResourcePathError> {
    let (file, length) = open_regular_file(path, max_length)?;
    let mut contents = Vec::with_capacity(usize::try_from(length).unwrap_or(0));
    // NB: The file can grow while it is read.
    file.take(max_length.saturating_add(1))
        .read_to_end(&mut contents)
        .map_err(|_| ResourcePathError::NotFound)?;
    if contents.len() as u64 > max_length {
        return Err(ResourcePathError::TooLarge);
    }
    Ok(contents)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A directory under the system's temporary directory that is removed when this is dropped.
    pub(crate) struct TemporaryDirectory {
        pub path: PathBuf,
    }

    impl TemporaryDirectory {
        pub(crate) fn new(name: &str) -> Self {
            let mut random = [0u8; 8];
            getrandom::fill(&mut random).unwrap();
            let suffix: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
            let path = std::env::temp_dir().join(format!("ladybird-{name}-{suffix}"));
            std::fs::create_dir_all(&path).unwrap();
            Self {
                path: std::fs::canonicalize(&path).unwrap(),
            }
        }

        pub(crate) fn write(&self, relative_path: &str, contents: &str) {
            let path = self.path.join(relative_path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        }
    }

    impl Drop for TemporaryDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn fixture() -> (TemporaryDirectory, PathBuf) {
        let directory = TemporaryDirectory::new("resource-path");
        directory.write("extension/manifest.json", "{}");
        directory.write("extension/js/main.js", "main");
        directory.write("extension/name with space.js", "space");
        directory.write("secret.txt", "secret");
        let root = directory.path.join("extension");
        (directory, root)
    }

    #[test]
    fn comparing_contents_checks_the_last_partial_chunk_and_length() {
        let directory = TemporaryDirectory::new("compare");
        let path = directory.path.join("file");
        let mut bytes = vec![1; 8193];
        std::fs::write(&path, &bytes).unwrap();
        assert!(matches_contents(&path, &bytes));
        assert!(!matches_contents(&path, &bytes[..8192]));
        bytes[8192] = 2;
        assert!(!matches_contents(&path, &bytes));
        assert!(!matches_contents(&directory.path, &[]));
    }

    #[test]
    fn files_inside_the_root_are_found() {
        let (_directory, root) = fixture();
        let resource = resolve(&root, "/js/main.js").unwrap();
        assert_eq!(resource.relative_path, "js/main.js");
        assert_eq!(read_at_most(&resource.path, MAX_RESOURCE_LENGTH).unwrap(), b"main");
        assert_eq!(
            resolve(&root, "/name%20with%20space.js").unwrap().relative_path,
            "name with space.js"
        );
        assert_eq!(resolve(&root, "/js/%6Dain.js").unwrap().relative_path, "js/main.js");
    }

    #[test]
    fn missing_files_and_directories_are_not_found() {
        let (_directory, root) = fixture();
        assert_eq!(resolve(&root, "/missing.js").unwrap_err(), ResourcePathError::NotFound);
        assert_eq!(resolve(&root, "/js/").unwrap_err(), ResourcePathError::InvalidSegment);
        let directory = resolve(&root, "/js").unwrap();
        assert_eq!(
            read_at_most(&directory.path, MAX_RESOURCE_LENGTH).unwrap_err(),
            ResourcePathError::NotFound
        );
        assert_eq!(resolve(&root, "/").unwrap_err(), ResourcePathError::InvalidSegment);
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_is_refused_without_opening_it() {
        let (directory, root) = fixture();
        let status = std::process::Command::new("mkfifo")
            .arg(directory.path.join("extension/icon.png"))
            .status()
            .unwrap();
        assert!(status.success());
        // NB: Opening a FIFO for reading blocks until something opens it for writing, so this would never return.
        let resource = resolve(&root, "/icon.png").unwrap();
        assert_eq!(
            read_at_most(&resource.path, MAX_RESOURCE_LENGTH).unwrap_err(),
            ResourcePathError::NotFound
        );
    }

    #[test]
    fn a_file_past_the_limit_is_refused() {
        let (directory, root) = fixture();
        let file = File::create(directory.path.join("extension/large.bin")).unwrap();
        // NB: The file is sparse, so it takes no room on disk.
        file.set_len(MAX_RESOURCE_LENGTH + 1).unwrap();
        let resource = resolve(&root, "/large.bin").unwrap();
        assert_eq!(
            read_at_most(&resource.path, MAX_RESOURCE_LENGTH).unwrap_err(),
            ResourcePathError::TooLarge
        );
        file.set_len(MAX_RESOURCE_LENGTH).unwrap();
        assert_eq!(
            read_at_most(&resource.path, MAX_RESOURCE_LENGTH).unwrap().len() as u64,
            MAX_RESOURCE_LENGTH
        );
        assert_eq!(
            read_at_most(&resource.path, 4).unwrap_err(),
            ResourcePathError::TooLarge
        );
        assert_eq!(read_at_most(&root.join("js/main.js"), 4).unwrap(), b"main");
    }

    #[test]
    fn dot_segments_are_refused_encoded_or_not() {
        let (_directory, root) = fixture();
        for path in [
            "/../secret.txt",
            "/js/../../secret.txt",
            "/%2e%2e/secret.txt",
            "/%2E%2E/secret.txt",
            "/.%2e/secret.txt",
            "/./manifest.json",
            "/%2e/manifest.json",
        ] {
            assert_eq!(
                resolve(&root, path).unwrap_err(),
                ResourcePathError::InvalidSegment,
                "{path}"
            );
        }
    }

    #[test]
    fn separators_and_nul_are_refused_encoded() {
        let (_directory, root) = fixture();
        for path in [
            "/..%2fsecret.txt",
            "/js%2f..%2f..%2fsecret.txt",
            "/..%5csecret.txt",
            "/manifest.json%00.png",
            "/%00",
            "/%ff.js",
        ] {
            assert_eq!(
                resolve(&root, path).unwrap_err(),
                ResourcePathError::InvalidCharacter,
                "{path}"
            );
        }
        assert_eq!(
            resolve(&root, "/js\\main.js").unwrap_err(),
            ResourcePathError::InvalidCharacter
        );
    }

    #[test]
    fn absolute_and_empty_segments_are_refused() {
        let (directory, root) = fixture();
        let absolute = format!("/{}", directory.path.join("secret.txt").display());
        assert_eq!(
            resolve(&root, &absolute).unwrap_err(),
            ResourcePathError::InvalidSegment
        );
        assert_eq!(
            resolve(&root, "//etc/passwd").unwrap_err(),
            ResourcePathError::InvalidSegment
        );
        assert_eq!(
            resolve(&root, "js/main.js").unwrap_err(),
            ResourcePathError::NotAbsolute
        );
        assert_eq!(resolve(&root, "").unwrap_err(), ResourcePathError::NotAbsolute);
    }

    #[cfg(unix)]
    #[test]
    fn symbolic_links_may_not_leave_the_root() {
        let (directory, root) = fixture();
        std::os::unix::fs::symlink(directory.path.join("secret.txt"), root.join("link-out.txt")).unwrap();
        std::os::unix::fs::symlink(&directory.path, root.join("dir-out")).unwrap();
        std::os::unix::fs::symlink(root.join("js/main.js"), root.join("link-in.js")).unwrap();
        assert_eq!(
            resolve(&root, "/link-out.txt").unwrap_err(),
            ResourcePathError::OutsideOfRoot
        );
        assert_eq!(
            resolve(&root, "/dir-out/secret.txt").unwrap_err(),
            ResourcePathError::OutsideOfRoot
        );
        assert_eq!(resolve(&root, "/link-in.js").unwrap().relative_path, "js/main.js");
    }

    #[test]
    fn the_relative_path_has_the_case_of_the_file_on_disk() {
        let (_directory, root) = fixture();
        // On a file system that tells case apart, there is no such file. Otherwise, the file found has its own case.
        match resolve(&root, "/JS/Main.js") {
            Err(error) => assert_eq!(error, ResourcePathError::NotFound),
            Ok(resource) => assert_eq!(resource.relative_path, "js/main.js"),
        }
    }
}
