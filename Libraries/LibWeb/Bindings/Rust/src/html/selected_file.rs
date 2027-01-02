/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A file that the user picked, as processes hand it to each other.

use libipc_rust::wire::{Decode, Encode, File, Utf16String};

#[derive(Encode, Decode)]
pub(crate) enum FileOrContents {
    File(File),
    Contents(Vec<u8>),
}

#[derive(Encode, Decode)]
pub(crate) struct SelectedFile {
    pub(crate) name: Utf16String,
    pub(crate) file_or_contents: FileOrContents,
    /// In milliseconds since the epoch.
    pub(crate) last_modified: Option<i64>,
}

impl FileOrContents {
    pub(crate) fn read(self) -> std::io::Result<Vec<u8>> {
        match self {
            Self::File(file) => file.read_to_end(),
            Self::Contents(contents) => Ok(contents),
        }
    }
}
