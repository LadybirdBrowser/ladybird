/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://wicg.github.io/entries-api/#api-fileentry

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, Trace, Vm};

use super::file_system_entry::{EntryType, FileSystemEntry};
use crate::bindings::WebIdlResult;
use crate::bindings::callback::CallbackFunction;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};
use crate::bindings::promise::{TaskSource, queue_a_task};
use crate::bindings::world::BrandedCallContext;
use crate::file_api::blob::{Blob, BlobPropertyBag, EndingType};
use crate::file_api::file::{File, FilePropertyBag};

#[derive(Trace)]
pub(crate) struct FileSystemFileEntry {
    entry: FileSystemEntry,
    file: Ref<File>,
}

impl Wrappable for FileSystemFileEntry {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        self.entry.relevant_realm()
    }
}

impl Inherits<FileSystemEntry> for FileSystemFileEntry {
    fn parent(&self) -> &FileSystemEntry {
        &self.entry
    }
}

impl FileSystemFileEntry {
    pub(crate) fn create(vm: &Vm, realm: Gc<Realm>, file: Ref<File>) -> Ref<Self> {
        let name = file.name_string().clone();
        // NB: Every file entry is a member of its drag data store's root directory, whose name is empty, so its full
        //     path is "/" followed by its name.
        let separator = Utf16String::from_utf8("/");
        let full_path = Utf16String::from_units_concatenation([separator.as_units(), name.as_units()]);
        let entry = FileSystemEntry::new(realm, EntryType::File, name, full_path);
        allocate(vm, |_| Self { entry, file })
    }

    // https://wicg.github.io/entries-api/#dom-filesystemfileentry-file
    pub(crate) fn file(
        &self,
        cx: &BrandedCallContext<'_>,
        success_callback: CallbackFunction,
        _error_callback: Option<CallbackFunction>,
    ) -> WebIdlResult<()> {
        // 1. In parallel, run these steps:
        //    1. Let item be the result of evaluating a path with this's root and full path.
        //    2. If item is failure, queue a task to invoke errorCallback (if given) with « a newly created
        //       "NotFoundError" DOMException » and "report", and abort these steps.
        //    3. If item is a directory, queue a task to invoke errorCallback (if given) with « a newly created
        //       "TypeMismatchError" DOMException » and "report", and abort these steps.
        // NB: The entry holds the file it represents, so the path always evaluates to that file.
        let file = self.file;

        //    4. Queue a task to invoke successCallback with « a new File object representing item » and "report".
        queue_a_task(
            cx.vm(),
            TaskSource::Unspecified,
            (success_callback, file),
            |vm, (success_callback, file)| {
                let blob: &Blob = file.parent();
                let options = FilePropertyBag {
                    parent: BlobPropertyBag {
                        endings: EndingType::Transparent,
                        r#type: blob.type_string().clone(),
                    },
                    last_modified: Some(file.last_modified_value()),
                };
                let new_file = File::create(blob.raw_bytes().to_vec(), file.name_string().clone(), &options);
                let new_file = allocate(vm, |_| new_file);
                success_callback.invoke_and_report(vm, (), (new_file,));
            },
        );
        Ok(())
    }
}
