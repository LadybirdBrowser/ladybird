/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! FileSystemEntry, https://wicg.github.io/entries-api/#api-entry

use core::ops::Deref;

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, ThrowCompletionOr, Trace, Value};

use super::file_system_file_entry::FileSystemFileEntry;
use crate::bindings::conversions::ToJs;
use crate::bindings::interface::{Inherits, Ref, Wrappable, wrap};
use crate::bindings::{CallContext, WebIdlResult};

/// Whether an entry is a file entry or a directory entry.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum EntryType {
    File,
    #[cfg_attr(web_idl_bindings, expect(dead_code, reason = "nothing makes directory entries yet"))]
    Directory,
}

// https://wicg.github.io/entries-api/#filesystementry
#[derive(Trace)]
pub(crate) struct FileSystemEntry {
    realm: Gc<Realm>,
    #[gc(untraced = "an enum holds no cells")]
    entry_type: EntryType,
    // https://wicg.github.io/entries-api/#file-system-entry-name
    #[gc(untraced)]
    name: Utf16String,
}

impl Wrappable for FileSystemEntry {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        Some(self.realm)
    }
}

impl FileSystemEntry {
    /// What a new entry of the type is as a FileSystemEntry.
    pub(super) fn new(realm: Gc<Realm>, entry_type: EntryType, name: Utf16String) -> Self {
        Self {
            realm,
            entry_type,
            name,
        }
    }

    // https://wicg.github.io/entries-api/#dom-filesystementry-isfile
    pub(crate) fn is_file(&self, _: &mut CallContext) -> WebIdlResult<bool> {
        // The isFile getter steps are to return true if this is a file entry and false otherwise.
        Ok(self.entry_type == EntryType::File)
    }

    // https://wicg.github.io/entries-api/#dom-filesystementry-isdirectory
    pub(crate) fn is_directory(&self, _: &mut CallContext) -> WebIdlResult<bool> {
        // The isDirectory getter steps are to return true if this is a directory entry and false otherwise.
        Ok(self.entry_type == EntryType::Directory)
    }

    // https://wicg.github.io/entries-api/#dom-filesystementry-name
    pub(crate) fn name(&self, _: &mut CallContext) -> WebIdlResult<Utf16String> {
        // The name getter steps are to return this's name.
        Ok(self.name.clone())
    }
}

/// An object of an interface that inherits from FileSystemEntry, which has no objects of its own.
#[derive(Clone, Trace)]
#[allow(clippy::enum_variant_names, reason = "the variants have the interfaces’ names")]
pub(crate) enum AnyFileSystemEntry {
    FileSystemFileEntry(Ref<FileSystemFileEntry>),
}

impl Deref for AnyFileSystemEntry {
    type Target = FileSystemEntry;

    fn deref(&self) -> &FileSystemEntry {
        match self {
            Self::FileSystemFileEntry(entry) => {
                let entry: &FileSystemFileEntry = entry;
                entry.parent()
            }
        }
    }
}

impl ToJs for AnyFileSystemEntry {
    fn to_js(self, cx: &CallContext) -> ThrowCompletionOr<Value> {
        let wrapper = match self {
            Self::FileSystemFileEntry(entry) => wrap(cx, entry),
        };
        Ok(Value::from_object(wrapper))
    }
}
