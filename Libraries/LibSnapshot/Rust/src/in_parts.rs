/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::{OnceCell, RefCell};
use std::collections::HashMap;

use crate::Writer;

/// A type with more state than one record has, such as the core of a node, some of whose fields several records have,
/// and most of them none. `#[derive(SnapshotInParts)]` implements this, where each field says what becomes of it.
#[diagnostic::on_unimplemented(
    message = "nothing says what becomes of the fields of a `{Self}` when a page is saved",
    label = "this field holds one",
    note = "derive SnapshotInParts for the type"
)]
pub trait SnapshotInParts {
    /// Refuses the page for each field that is set although no page can be saved with it. NB: What writes the record of
    /// the object has to call this, or these fields are lost without a word.
    fn refuse_what_files_lack(&self, writer: &mut Writer<'_>);
}

/// A struct whose fields files have. `#[derive(Snapshot)]` implements this, with those that it writes.
#[diagnostic::on_unimplemented(
    message = "no file has the fields of a `{Self}`",
    label = "this is not what takes the field to the file",
    note = "say a field of a struct that derives Snapshot"
)]
pub trait FieldsInFiles {
    const OFFSETS: &'static [usize];
}

/// For a field that is in part of another struct.
pub const fn assert_that_files_have<Record: FieldsInFiles>(offset: usize) {
    let mut index = 0;
    while index < Record::OFFSETS.len() {
        if Record::OFFSETS[index] == offset {
            return;
        }
        index += 1;
    }
    panic!("files do not have that field of the struct, so it can't take this one there");
}

impl<T: SnapshotInParts> SnapshotInParts for OnceCell<T> {
    fn refuse_what_files_lack(&self, writer: &mut Writer<'_>) {
        if let Some(value) = self.get() {
            value.refuse_what_files_lack(writer);
        }
    }
}

impl<T: SnapshotInParts> SnapshotInParts for RefCell<T> {
    fn refuse_what_files_lack(&self, writer: &mut Writer<'_>) {
        self.borrow().refuse_what_files_lack(writer);
    }
}

impl<T: SnapshotInParts> SnapshotInParts for Option<T> {
    fn refuse_what_files_lack(&self, writer: &mut Writer<'_>) {
        if let Some(value) = self {
            value.refuse_what_files_lack(writer);
        }
    }
}

impl<T: SnapshotInParts> SnapshotInParts for Vec<T> {
    fn refuse_what_files_lack(&self, writer: &mut Writer<'_>) {
        for value in self {
            value.refuse_what_files_lack(writer);
        }
    }
}

impl<K, V: SnapshotInParts, S> SnapshotInParts for HashMap<K, V, S> {
    fn refuse_what_files_lack(&self, writer: &mut Writer<'_>) {
        for value in self.values() {
            value.refuse_what_files_lack(writer);
        }
    }
}

impl<T: SnapshotInParts> SnapshotInParts for Box<T> {
    fn refuse_what_files_lack(&self, writer: &mut Writer<'_>) {
        T::refuse_what_files_lack(self, writer);
    }
}
