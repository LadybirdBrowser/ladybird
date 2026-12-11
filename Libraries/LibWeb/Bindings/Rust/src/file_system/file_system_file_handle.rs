/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! FileSystemFileHandle, https://fs.spec.whatwg.org/#api-filesystemfilehandle

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, Trace};

use crate::bindings::conversions::ToJs;
use crate::bindings::global_object::relevant_global_object;
use crate::bindings::interface::{Inherits, Wrappable, allocate};
use crate::bindings::promise::create_promise;
use crate::bindings::structured_data::{Serializable, SerializationReader, SerializationWriter};
use crate::bindings::world::{self, BrandedCallContext, StoredPromise};
use crate::bindings::{Exception, WebIdlResult};
use crate::file_api::blob::{BlobPropertyBag, EndingType};
use crate::file_api::file::{File, FilePropertyBag};
use crate::file_system::entry::{
    FileSystemError, FileSystemHandleKind, FileSystemLocator, LockMode, open_for_sync_access, open_for_writing,
    read_a_file_entry, type_of_file_name,
};
use crate::file_system::file_system_handle::FileSystemHandle;
use crate::file_system::file_system_queue::{enqueue_steps, exception_for};
use crate::file_system::file_system_sync_access_handle::FileSystemSyncAccessHandle;
use crate::file_system::file_system_writable_file_stream::FileSystemWritableFileStream;

/// The dictionary FileSystemCreateWritableOptions of FileSystem/FileSystemFileHandle.idl, whose members the bindings
/// convert.
pub(crate) struct FileSystemCreateWritableOptions {
    pub(crate) keep_existing_data: bool,
    pub(crate) mode: FileSystemWritableFileStreamMode,
}

/// The enumeration FileSystemWritableFileStreamMode of FileSystem/FileSystemFileHandle.idl.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileSystemWritableFileStreamMode {
    Exclusive,
    Siloed,
}

/// The enumeration FileSystemSyncAccessHandleMode of FileSystem/FileSystemFileHandle.idl.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileSystemSyncAccessHandleMode {
    Readwrite,
    ReadOnly,
    ReadwriteUnsafe,
}

/// The dictionary FileSystemCreateSyncAccessHandleOptions of FileSystem/FileSystemFileHandle.idl, whose members the
/// bindings convert.
pub(crate) struct FileSystemCreateSyncAccessHandleOptions {
    pub(crate) mode: FileSystemSyncAccessHandleMode,
}

// https://fs.spec.whatwg.org/#filesystemfilehandle
#[derive(Trace)]
pub(crate) struct FileSystemFileHandle {
    handle: FileSystemHandle,
}

impl Wrappable for FileSystemFileHandle {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        self.handle.relevant_realm()
    }
}

impl Inherits<FileSystemHandle> for FileSystemFileHandle {
    fn parent(&self) -> &FileSystemHandle {
        &self.handle
    }
}

impl FileSystemFileHandle {
    /// https://fs.spec.whatwg.org/#creating-a-child-filesystemfilehandle and
    /// https://fs.spec.whatwg.org/#creating-a-new-filesystemfilehandle, given the locator that they set.
    pub(crate) fn new(realm: Gc<Realm>, locator: FileSystemLocator) -> Self {
        assert!(locator.kind == FileSystemHandleKind::File);
        Self {
            handle: FileSystemHandle::new(realm, locator),
        }
    }

    // https://fs.spec.whatwg.org/#dom-filesystemfilehandle-getfile
    pub(crate) fn get_file<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Promise<'w>> {
        // 1. Let result be a new promise.
        let result = create_promise(cx.vm(), self.handle.realm());

        // 2. Let locator be this's locator.
        let locator = self.handle.queued_locator();

        // 3. Let global be this's relevant global object.
        let global = relevant_global_object(self);

        // 4. Enqueue the following steps to the file system queue:
        enqueue_steps(
            cx.vm(),
            result,
            global,
            locator,
            |environment, locator| {
                let locator = locator.get();
                // 1. Let entry be the result of locating an entry given locator.
                // NB: The state of the entry that the storage task sets the File to is read here, where the entry is
                //     asked for.
                let snapshot = read_a_file_entry(environment, &locator);

                // 2. Let accessResult be the result of running entry's query access given "read".
                // NB: The access algorithms of the entries of a bucket file system always grant access.
                (locator, snapshot)
            },
            // 3. Queue a storage task with global to run these steps:
            |cx, (locator, snapshot)| {
                // 1. If accessResult's permission state is not "granted", reject result with a DOMException of
                //    accessResult's error name and abort these steps.

                // 2. If entry is null, reject result with a "NotFoundError" DOMException and abort these steps.
                let snapshot = snapshot.map_err(|error| cx.with_brand(|cx| exception_for(cx, error)))?;

                // 3. Assert: entry is a file entry.
                // 4. Let f be a new File.
                // 5. Set f's snapshot state to the current state of entry.
                // 6. Set f's underlying byte sequence to a copy of entry's binary data.
                // 7. Set f's name to entry's name.
                // 8. Set f's lastModified to entry's modification timestamp.
                // 9. Set f's type to an implementation-defined value, based on for example entry's name or its file
                //    extension.
                let options = FilePropertyBag {
                    parent: BlobPropertyBag {
                        endings: EndingType::Transparent,
                        r#type: Utf16String::from_utf8(&type_of_file_name(locator.name())),
                    },
                    last_modified: Some(snapshot.modification_timestamp),
                };
                let f = File::create(snapshot.binary_data, Utf16String::from_utf8(locator.name()), &options);

                // 10. Resolve result with f.
                Ok(cx.with_brand(|cx| allocate(cx.vm(), |_| f).to_js(cx))?)
            },
        );

        // 5. Return result.
        Ok(StoredPromise::from(result).load(cx))
    }

    // https://fs.spec.whatwg.org/#dom-filesystemfilehandle-createwritable
    pub(crate) fn create_writable<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        options: FileSystemCreateWritableOptions,
    ) -> WebIdlResult<world::Promise<'w>> {
        // 1. Let result be a new promise.
        // 3. Let realm be this's relevant Realm.
        let result = create_promise(cx.vm(), self.handle.realm());

        // 2. Let locator be this's locator.
        let locator = self.handle.queued_locator();

        // 4. Let global be this's relevant global object.
        let global = relevant_global_object(self);

        // 5. Enqueue the following steps to the file system queue:
        enqueue_steps(
            cx.vm(),
            result,
            global,
            (
                locator,
                options.keep_existing_data,
                options.mode,
                self.handle.is_held_by_pending_modification(cx),
            ),
            |environment, (locator, keep_existing_data, mode, is_held)| {
                let locator = locator.get();
                // NB: A move() or a remove() that had yet to run held the lock when this was called.
                if is_held {
                    return Err(FileSystemError::NoModificationAllowed);
                }
                // 1. Let entry be the result of locating an entry given locator.
                // 2. Let accessResult be the result of running entry's request access given "readwrite".
                // 3. If accessResult's permission state is not "granted", queue a storage task with global to reject
                //    result with a DOMException of accessResult's error name and abort these steps.
                // 4. If entry is null, queue a storage task with global to reject result with a "NotFoundError"
                //    DOMException and abort these steps.
                // 5. Assert: entry is a file entry.
                // 6. Let lockResult be the result of taking a lock with "shared" on entry.
                // NB: The lock comes with what the storage task sets the [[buffer]] of the stream to, which is a copy
                //     of the binary data of the entry if options["keepExistingData"] is true. A stream whose mode
                //     is "exclusive" takes the lock with "exclusive".
                let lock_mode = match mode {
                    FileSystemWritableFileStreamMode::Exclusive => LockMode::Exclusive,
                    FileSystemWritableFileStreamMode::Siloed => LockMode::Siloed,
                };
                open_for_writing(environment, &locator, lock_mode, keep_existing_data).map(|buffer| (buffer, mode))
            },
            // 7. Queue a storage task with global to run these steps:
            |cx, lock_result| {
                // 1. If lockResult is "failure", reject result with a "NoModificationAllowedError" DOMException and
                //    abort these steps.
                let (buffer, mode) = lock_result.map_err(|error| cx.with_brand(|cx| exception_for(cx, error)))?;

                // 2. Let stream be the result of creating a new FileSystemWritableFileStream for entry in realm.
                // 3. If options["keepExistingData"] is true:
                //     1. Set stream's [[buffer]] to a copy of entry's binary data.
                let stream = cx.with_brand(|cx| FileSystemWritableFileStream::create(cx, buffer, mode));

                // 4. Resolve result with stream.
                Ok(cx.with_brand(|cx| stream.to_js(cx))?)
            },
        );

        // 6. Return result.
        Ok(StoredPromise::from(result).load(cx))
    }

    // https://fs.spec.whatwg.org/#dom-filesystemfilehandle-createsyncaccesshandle
    pub(crate) fn create_sync_access_handle<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        options: FileSystemCreateSyncAccessHandleOptions,
    ) -> WebIdlResult<world::Promise<'w>> {
        // 1. Let result be a new promise.
        // 3. Let realm be this's relevant Realm.
        let result = create_promise(cx.vm(), self.handle.realm());

        // 2. Let locator be this's locator.
        let locator = self.handle.queued_locator();

        // 4. Let global be this's relevant global object.
        let global = relevant_global_object(self);

        // 5. Let isInABucketFileSystem be true if this is in a bucket file system; otherwise false.
        let is_in_a_bucket_file_system = self.handle.locator().is_in_a_bucket_file_system();

        // 6. Enqueue the following steps to the file system queue:
        enqueue_steps(
            cx.vm(),
            result,
            global,
            (
                locator,
                is_in_a_bucket_file_system,
                options.mode,
                self.handle.is_held_by_pending_modification(cx),
            ),
            |environment, (locator, is_in_a_bucket_file_system, mode, is_held)| {
                let locator = locator.get();
                // 1. Let entry be the result of locating an entry given locator.
                // 2. Let accessResult be the result of running entry's request access given "readwrite".
                // 3. If accessResult's permission state is not "granted", queue a storage task with global to reject
                //    result with a DOMException of accessResult's error name and abort these steps.

                // 4. If isInABucketFileSystem is false, queue a storage task with global to reject result with an
                //    "InvalidStateError" DOMException and abort these steps.
                if !is_in_a_bucket_file_system {
                    return Err(None);
                }

                // NB: A move() or a remove() that had yet to run held the lock when this was called.
                if is_held {
                    return Err(Some(FileSystemError::NoModificationAllowed));
                }

                // 5. If entry is null, queue a storage task with global to reject result with a "NotFoundError"
                //    DOMException and abort these steps.
                // 6. Assert: entry is a file entry.
                // 7. Let lockResult be the result of taking a lock with "exclusive" on entry.
                // NB: A handle whose mode is not "readwrite" shares the lock with the handles of its mode.
                let lock_mode = match mode {
                    FileSystemSyncAccessHandleMode::Readwrite => LockMode::Exclusive,
                    FileSystemSyncAccessHandleMode::ReadOnly => LockMode::ReadOnly,
                    FileSystemSyncAccessHandleMode::ReadwriteUnsafe => LockMode::ReadWriteUnsafe,
                };
                open_for_sync_access(environment, &locator, lock_mode)
                    .map(|entry| (entry, mode))
                    .map_err(Some)
            },
            // 8. Queue a storage task with global to run these steps:
            |cx, lock_result| {
                // 1. If lockResult is "failure", reject result with a "NoModificationAllowedError" DOMException and
                //    abort these steps.
                let (entry, mode) = lock_result.map_err(|error| match error {
                    Some(error) => cx.with_brand(|cx| exception_for(cx, error)),
                    None => Exception::Dom(
                        "InvalidStateError",
                        Utf16String::from_utf8("The file is not in a bucket file system"),
                    ),
                })?;

                // 2. Let handle be the result of creating a new FileSystemSyncAccessHandle for entry in realm.
                let handle = allocate(cx.vm(), |_| FileSystemSyncAccessHandle::new(cx.realm(), entry, mode));

                // 3. Resolve result with handle.
                Ok(cx.with_brand(|cx| handle.to_js(cx))?)
            },
        );

        // 7. Return result.
        Ok(StoredPromise::from(result).load(cx))
    }
}

// https://fs.spec.whatwg.org/#filesystemfilehandle
// FileSystemFileHandle objects are serializable objects. Their serialization steps and deserialization steps are the
// same as those for FileSystemHandle.
impl Serializable for FileSystemFileHandle {
    fn serialization_steps(
        &self,
        _: &BrandedCallContext<'_>,
        serialized: &mut SerializationWriter,
        _for_storage: bool,
    ) -> WebIdlResult<()> {
        self.handle.serialize(serialized);
        Ok(())
    }

    fn deserialization_steps(cx: &BrandedCallContext<'_>, serialized: &mut SerializationReader) -> WebIdlResult<Self> {
        Ok(Self {
            handle: FileSystemHandle::deserialize(cx, serialized, Some(FileSystemHandleKind::File))?,
        })
    }
}
