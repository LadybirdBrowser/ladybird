/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The files of an extension, in an unpacked directory or in a packed one, which is a ZIP archive such as an .xpi file.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::messages::{LocalizedMessages, MESSAGE_PREFIX};
use super::resource_path::{self, ResourcePathError};
use super::zip_archive::{self, ArchiveError, ZipArchive};

#[derive(Debug)]
pub enum ExtensionFiles {
    /// The canonical path of an unpacked extension's directory.
    Directory(PathBuf),
    Archive(Arc<ZipArchive>),
}

/// Why the files of an extension cannot be opened.
#[derive(Debug)]
pub enum OpenError {
    /// There is neither a directory nor a regular file at the path.
    NotFound,
    InvalidArchive(ArchiveError),
}

/// What reads a file of an extension. It can be sent to another thread, so that reading the file blocks no event loop.
#[derive(Debug)]
pub enum FileReader {
    /// The real path of a file in an unpacked directory.
    File(PathBuf),
    ArchiveEntry {
        archive: Arc<ZipArchive>,
        name: String,
    },
    /// A style sheet, which is read with each "__MSG_name__" in it replaced by the message with that name.
    LocalizedStyleSheet {
        reader: Box<FileReader>,
        messages: Arc<LocalizedMessages>,
    },
}

impl FileReader {
    /// The length of the file, as far as it can be known before it is read.
    pub fn length(&self) -> u64 {
        match self {
            Self::File(path) => std::fs::metadata(path).map_or(0, |metadata| metadata.len()),
            Self::ArchiveEntry { archive, name } => archive.file_length(name).unwrap_or(0),
            Self::LocalizedStyleSheet { reader, .. } => reader.length(),
        }
    }

    /// Whether there is a file to read, and not a directory.
    pub fn is_file(&self) -> bool {
        match self {
            Self::File(path) => path.is_file(),
            Self::ArchiveEntry { .. } => true,
            Self::LocalizedStyleSheet { reader, .. } => reader.is_file(),
        }
    }

    /// Reads the file, if what is read is no longer than the length.
    pub fn read_at_most(&self, max_length: u64) -> Result<Vec<u8>, ResourcePathError> {
        match self {
            Self::File(path) => resource_path::read_at_most(path, max_length),
            Self::ArchiveEntry { archive, name } => {
                if archive.file_length(name).ok_or(ResourcePathError::NotFound)? > max_length {
                    return Err(ResourcePathError::TooLarge);
                }
                match archive.read(name) {
                    Some(Ok(contents)) => Ok(contents),
                    Some(Err(_)) => Err(ResourcePathError::Corrupt),
                    None => Err(ResourcePathError::NotFound),
                }
            }
            Self::LocalizedStyleSheet { reader, messages } => {
                let contents = reader.read_at_most(max_length)?;
                if !contents
                    .windows(MESSAGE_PREFIX.len())
                    .any(|window| window == MESSAGE_PREFIX.as_bytes())
                {
                    return Ok(contents);
                }
                // The bytes that are not UTF-8 stay as they are, which keeps a style sheet in the encoding that it has.
                // The name of a message is ASCII, so no such byte is within one.
                let max_length = usize::try_from(max_length).unwrap_or(usize::MAX);
                let mut localized = Vec::with_capacity(contents.len());
                for chunk in contents.utf8_chunks() {
                    let text = messages
                        .localize_within(chunk.valid(), max_length.saturating_sub(localized.len()))
                        .ok_or(ResourcePathError::TooLarge)?;
                    localized.extend_from_slice(text.as_bytes());
                    localized.extend_from_slice(chunk.invalid());
                }
                if localized.len() > max_length {
                    return Err(ResourcePathError::TooLarge);
                }
                Ok(localized)
            }
        }
    }
}

/// A file of an extension that resolve() found, and its path relative to the extension's root with "/" between its
/// segments. For an unpacked directory on a file system that ignores case, that path has the case of the file's name on
/// disk, which can differ from the case that the URL asked for.
#[derive(Debug)]
pub struct ResolvedFile {
    pub reader: FileReader,
    pub relative_path: String,
}

impl ResolvedFile {
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/Internationalization#locale-dependent_css
    /// Has a style sheet read with the messages of the extension in it, which is how it names another file of its
    /// extension, as "url(moz-extension://__MSG_@@extension_id__/icon.svg)". As in Firefox, a style sheet is a file
    /// with a name that ends in ".css".
    pub fn localized(mut self, messages: &Arc<LocalizedMessages>) -> Self {
        let is_style_sheet = Path::new(&self.relative_path)
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("css"));
        if is_style_sheet {
            self.reader = FileReader::LocalizedStyleSheet {
                reader: Box::new(self.reader),
                messages: messages.clone(),
            };
        }
        self
    }
}

impl ExtensionFiles {
    /// Opens the files of the extension at the canonical path, which is a directory or a packed extension.
    pub fn open(root: &Path) -> Result<Self, OpenError> {
        let metadata = std::fs::metadata(root).map_err(|_| OpenError::NotFound)?;
        if metadata.is_dir() {
            return Ok(Self::Directory(root.to_path_buf()));
        }
        let bytes =
            resource_path::read_at_most(root, zip_archive::MAX_ARCHIVE_LENGTH).map_err(|error| match error {
                ResourcePathError::TooLarge => {
                    OpenError::InvalidArchive(ArchiveError::TooLarge("the archive is longer than the browser reads"))
                }
                _ => OpenError::NotFound,
            })?;
        let archive = ZipArchive::new(bytes).map_err(OpenError::InvalidArchive)?;
        Ok(Self::Archive(Arc::new(archive)))
    }

    /// Finds what the path of an extension URL names. The path is checked as resource_path::decode_url_path() checks
    /// it, and nothing is found outside of the extension's root. In an unpacked directory, what is found can be a
    /// directory, which FileReader::read_at_most() then refuses, as it reads regular files only.
    pub fn resolve(&self, url_path: &str) -> Result<ResolvedFile, ResourcePathError> {
        match self {
            Self::Directory(root) => {
                let resource = resource_path::resolve(root, url_path)?;
                Ok(ResolvedFile {
                    reader: FileReader::File(resource.path),
                    relative_path: resource.relative_path,
                })
            }
            Self::Archive(archive) => {
                let name = resource_path::decode_url_path(url_path)?.join("/");
                if archive.file_length(&name).is_none() {
                    return Err(ResourcePathError::NotFound);
                }
                Ok(ResolvedFile {
                    reader: FileReader::ArchiveEntry {
                        archive: archive.clone(),
                        name: name.clone(),
                    },
                    relative_path: name,
                })
            }
        }
    }

    /// Whether there is a directory with the path, which is relative to the extension's root.
    pub fn has_directory(&self, relative_path: &str) -> bool {
        match self {
            Self::Directory(root) => root.join(relative_path).is_dir(),
            Self::Archive(archive) => archive.has_directory(relative_path),
        }
    }

    /// The names of the entries in the directory with the path, which is relative to the extension's root. For a
    /// packed extension, these are its subdirectories only.
    pub fn directory_entries(&self, relative_path: &str) -> Vec<String> {
        match self {
            Self::Directory(root) => std::fs::read_dir(root.join(relative_path))
                .map(|entries| {
                    entries
                        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
                        .collect()
                })
                .unwrap_or_default(),
            Self::Archive(archive) => archive.subdirectories(relative_path),
        }
    }
}
