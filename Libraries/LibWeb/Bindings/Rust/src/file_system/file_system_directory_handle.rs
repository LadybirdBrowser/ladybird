/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! FileSystemDirectoryHandle, https://fs.spec.whatwg.org/#api-filesystemdirectoryhandle

use core::cell::RefCell;
use std::rc::Rc;

use libjs_rust::api::{Gc, Realm, Trace, Value};

use crate::bindings::async_iterable::{AsyncIterable, END_OF_ITERATION, pair_iteration_result};
use crate::bindings::conversions::{ToJs, UsvString, sequence_to_js};
use crate::bindings::global_object::relevant_global_object;
use crate::bindings::interface::{Inherits, Wrappable, allocate};
use crate::bindings::promise::create_promise;
use crate::bindings::structured_data::{Serializable, SerializationReader, SerializationWriter};
use crate::bindings::world::{self, BrandedCallContext, StoredPromise};
use crate::bindings::{Exception, WebIdlResult};
use crate::file_system::entry::{
    FileSystemError, FileSystemHandleKind, FileSystemLocator, get_child_entry, is_valid_file_name, next_child_entry,
    remove_child_entry,
};
use crate::file_system::file_system_file_handle::FileSystemFileHandle;
use crate::file_system::file_system_handle::{AnyFileSystemHandle, FileSystemHandle, QueuedLocator};
use crate::file_system::file_system_queue::{enqueue_steps, exception_for};

/// The dictionary FileSystemGetFileOptions of FileSystem/FileSystemDirectoryHandle.idl, whose members the bindings
/// convert.
pub(crate) struct FileSystemGetFileOptions {
    pub(crate) create: bool,
}

/// The dictionary FileSystemGetDirectoryOptions of FileSystem/FileSystemDirectoryHandle.idl, whose members the
/// bindings convert.
pub(crate) struct FileSystemGetDirectoryOptions {
    pub(crate) create: bool,
}

/// The dictionary FileSystemRemoveOptions of FileSystem/FileSystemDirectoryHandle.idl, whose members the bindings
/// convert.
pub(crate) struct FileSystemRemoveOptions {
    pub(crate) recursive: bool,
}

// https://fs.spec.whatwg.org/#filesystemdirectoryhandle
#[derive(Trace)]
pub(crate) struct FileSystemDirectoryHandle {
    handle: FileSystemHandle,
}

impl Wrappable for FileSystemDirectoryHandle {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        self.handle.relevant_realm()
    }
}

impl Inherits<FileSystemHandle> for FileSystemDirectoryHandle {
    fn parent(&self) -> &FileSystemHandle {
        &self.handle
    }
}

/// What a step of getFileHandle(), getDirectoryHandle() or removeEntry() rejects with.
enum Rejection {
    /// The name is not a valid file name.
    InvalidName,
    Error(FileSystemError),
}

impl Rejection {
    fn into_exception(self, cx: &BrandedCallContext<'_>) -> Exception {
        match self {
            Self::InvalidName => Exception::type_error("The name is not a valid file name"),
            Self::Error(error) => exception_for(cx, error),
        }
    }
}

/// A new FileSystemFileHandle or FileSystemDirectoryHandle for the locator, in the realm of the context, as a JS
/// value.
fn create_handle(cx: &BrandedCallContext<'_>, locator: FileSystemLocator) -> WebIdlResult<Value> {
    Ok(match locator.kind {
        FileSystemHandleKind::File => {
            allocate(cx.vm(), |_| FileSystemFileHandle::new(cx.realm(), locator)).to_js(cx)?
        }
        FileSystemHandleKind::Directory => {
            allocate(cx.vm(), |_| FileSystemDirectoryHandle::new(cx.realm(), locator)).to_js(cx)?
        }
    })
}

impl FileSystemDirectoryHandle {
    /// https://fs.spec.whatwg.org/#creating-a-child-filesystemdirectoryhandle and
    /// https://fs.spec.whatwg.org/#creating-a-new-filesystemdirectoryhandle, given the locator that they set.
    pub(crate) fn new(realm: Gc<Realm>, locator: FileSystemLocator) -> Self {
        assert!(locator.kind == FileSystemHandleKind::Directory);
        Self {
            handle: FileSystemHandle::new(realm, locator),
        }
    }

    // https://fs.spec.whatwg.org/#dom-filesystemdirectoryhandle-getfilehandle
    pub(crate) fn get_file_handle<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        name: UsvString,
        options: FileSystemGetFileOptions,
    ) -> WebIdlResult<world::Promise<'w>> {
        // 1. Let result be a new promise.
        // 2. Let realm be this's relevant Realm.
        let result = create_promise(cx.vm(), self.handle.realm());

        // 3. Let locator be this's locator.
        let locator = self.handle.queued_locator();

        // 4. Let global be this's relevant global object.
        let global = relevant_global_object(self);

        // 5. Enqueue the following steps to the file system queue:
        enqueue_steps(
            cx.vm(),
            result,
            global,
            (locator, name.to_utf8(), options.create),
            |environment, (locator, name, create)| {
                let locator = locator.get();
                // 1. If name is not a valid file name, queue a storage task with global to reject result with a
                //    TypeError and abort these steps.
                if !is_valid_file_name(&name) {
                    return Err(Rejection::InvalidName);
                }

                // 2. Let entry be the result of locating an entry given locator.
                // 3. If options["create"] is true:
                //     1. Let accessResult be the result of running entry's request access given "readwrite".
                // 4. Otherwise:
                //     1. Let accessResult be the result of running entry's query access given "read".
                // NB: The access algorithms of the entries of a bucket file system always grant access.

                // NB: The steps of the storage task that work on the entry run here, where the entry is asked for.
                let kind = FileSystemHandleKind::File;
                get_child_entry(environment, &locator, kind, &name, create).map_err(Rejection::Error)?;
                Ok(locator.child(kind, &name))
            },
            // 5. Queue a storage task with global to run these steps:
            |cx, child_locator| {
                // 1. If accessResult's permission state is not "granted", reject result with a DOMException of
                //    accessResult's error name and abort these steps.
                // 2. If entry is null, reject result with a "NotFoundError" DOMException and abort these steps.
                // 3. Assert: entry is a directory entry.
                // 4. For each child of entry's children:
                //     1. If child's name equals name:
                //         1. If child is a directory entry:
                //             1. Reject result with a "TypeMismatchError" DOMException and abort these steps.
                //         2. Resolve result with the result of creating a child FileSystemFileHandle with
                //            locator and child's name in realm and abort these steps.
                // 5. If options["create"] is false:
                //     1. Reject result with a "NotFoundError" DOMException and abort these steps.
                // 6. Let child be a new file entry whose query access and request access algorithms are those of
                //    entry.
                // 7. Set child's name to name.
                // 8. Set child's binary data to an empty byte sequence.
                // 9. Set child's modification timestamp to the current time.
                // 10. Append child to entry's children.
                // 11. If creating child in the underlying file system throws an exception, reject result with that
                //     exception and abort these steps.
                let child_locator =
                    child_locator.map_err(|rejection| cx.with_brand(|cx| rejection.into_exception(cx)))?;

                // 12. Resolve result with the result of creating a child FileSystemFileHandle with locator
                //     and child's name in realm.
                cx.with_brand(|cx| create_handle(cx, child_locator))
            },
        );

        // 6. Return result.
        Ok(StoredPromise::from(result).load(cx))
    }

    // https://fs.spec.whatwg.org/#dom-filesystemdirectoryhandle-getdirectoryhandle
    pub(crate) fn get_directory_handle<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        name: UsvString,
        options: FileSystemGetDirectoryOptions,
    ) -> WebIdlResult<world::Promise<'w>> {
        // 1. Let result be a new promise.
        // 2. Let realm be this's relevant Realm.
        let result = create_promise(cx.vm(), self.handle.realm());

        // 3. Let locator be this's locator.
        let locator = self.handle.queued_locator();

        // 4. Let global be this's relevant global object.
        let global = relevant_global_object(self);

        // 5. Enqueue the following steps to the file system queue:
        enqueue_steps(
            cx.vm(),
            result,
            global,
            (locator, name.to_utf8(), options.create),
            |environment, (locator, name, create)| {
                let locator = locator.get();
                // 1. If name is not a valid file name, queue a storage task with global to reject result with a
                //    TypeError and abort these steps.
                if !is_valid_file_name(&name) {
                    return Err(Rejection::InvalidName);
                }

                // 2. Let entry be the result of locating an entry given locator.
                // 3. If options["create"] is true:
                //     1. Let accessResult be the result of running entry's request access given "readwrite".
                // 4. Otherwise:
                //     1. Let accessResult be the result of running entry's query access given "read".
                // NB: The access algorithms of the entries of a bucket file system always grant access.

                // NB: The steps of the storage task that work on the entry run here, where the entry is asked for.
                let kind = FileSystemHandleKind::Directory;
                get_child_entry(environment, &locator, kind, &name, create).map_err(Rejection::Error)?;
                Ok(locator.child(kind, &name))
            },
            // 5. Queue a storage task with global to run these steps:
            |cx, child_locator| {
                // 1. If accessResult's permission state is not "granted", reject result with a DOMException of
                //    accessResult's error name and abort these steps.
                // 2. If entry is null, reject result with a "NotFoundError" DOMException and abort these steps.
                // 3. Assert: entry is a directory entry.
                // 4. For each child of entry's children:
                //     1. If child's name equals name:
                //         1. If child is a file entry:
                //             1. Reject result with a "TypeMismatchError" DOMException and abort these steps.
                //         2. Resolve result with the result of creating a child FileSystemDirectoryHandle with
                //            locator and child's name in realm and abort these steps.
                // 5. If options["create"] is false:
                //     1. Reject result with a "NotFoundError" DOMException and abort these steps.
                // 6. Let child be a new directory entry whose query access and request access algorithms are those of
                //    entry.
                // 7. Set child's name to name.
                // 8. Set child's children to an empty set.
                // 9. Append child to entry's children.
                // 10. If creating child in the underlying file system throws an exception, reject result with that
                //     exception and abort these steps.
                let child_locator =
                    child_locator.map_err(|rejection| cx.with_brand(|cx| rejection.into_exception(cx)))?;

                // 11. Resolve result with the result of creating a child FileSystemDirectoryHandle with locator
                //     and child's name in realm.
                cx.with_brand(|cx| create_handle(cx, child_locator))
            },
        );

        // 6. Return result.
        Ok(StoredPromise::from(result).load(cx))
    }

    // https://fs.spec.whatwg.org/#dom-filesystemdirectoryhandle-removeentry
    pub(crate) fn remove_entry<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        name: UsvString,
        options: FileSystemRemoveOptions,
    ) -> WebIdlResult<world::Promise<'w>> {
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
            (locator, name.to_utf8(), options.recursive),
            |environment, (locator, name, recursive)| {
                let locator = locator.get();
                // 1. If name is not a valid file name, queue a storage task with global to reject result with a
                //    TypeError and abort these steps.
                if !is_valid_file_name(&name) {
                    return Err(Rejection::InvalidName);
                }

                // 2. Let entry be the result of locating an entry given locator.
                // 3. Let accessResult be the result of running entry's request access given "readwrite".
                // NB: The access algorithms of the entries of a bucket file system always grant access.

                // NB: The steps of the storage task that work on the entry run here, where the entry is asked for.
                remove_child_entry(environment, &locator, &name, recursive).map_err(Rejection::Error)
            },
            // 4. Queue a storage task with global to run these steps:
            |cx, removed| {
                // 1. If accessResult's permission state is not "granted", reject result with a DOMException of
                //    accessResult's error name and abort these steps.
                // 2. If entry is null, reject result with a "NotFoundError" DOMException and abort these steps.
                // 3. Assert: entry is a directory entry.
                // 4. For each child of entry's children:
                //     1. If child's name equals name:
                //         1. If child is a directory entry:
                //             1. If child's children is not empty and options["recursive"] is false:
                //                 1. Reject result with an "InvalidModificationError" DOMException and abort these
                //                    steps.
                //         2. Remove child from entry's children.
                //         3. If removing child in the underlying file system throws an exception, reject result with
                //            that exception and abort these steps.
                //         4. Resolve result with undefined.
                // 5. Reject result with a "NotFoundError" DOMException.
                removed.map_err(|rejection| cx.with_brand(|cx| rejection.into_exception(cx)))?;
                Ok(Value::UNDEFINED)
            },
        );

        // 5. Return result.
        Ok(StoredPromise::from(result).load(cx))
    }

    // https://fs.spec.whatwg.org/#dom-filesystemdirectoryhandle-resolve
    pub(crate) fn resolve<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        possible_descendant: AnyFileSystemHandle,
    ) -> WebIdlResult<world::Promise<'w>> {
        // The resolve(possibleDescendant) method steps are to return the result of resolving possibleDescendant's
        // locator relative to this's locator.

        // https://fs.spec.whatwg.org/#locator-resolve
        // 1. Let result be a new promise.
        let result = create_promise(cx.vm(), self.handle.realm());

        // 2. Enqueue the following steps to the file system queue:
        // NB: The steps resolve result in a storage task, as the steps on the queue do not run in a task.
        enqueue_steps(
            cx.vm(),
            result,
            relevant_global_object(self),
            (self.handle.queued_locator(), possible_descendant.queued_locator()),
            |_, (root, child)| root.get().resolve(&child.get()),
            |cx, relative_path| {
                let Some(relative_path) = relative_path else {
                    return Ok(Value::NULL);
                };
                Ok(sequence_to_js(cx, relative_path, |item| {
                    cx.with_brand(|cx| UsvString::from_utf8(&item).to_js(cx))
                })?)
            },
        );

        // 3. Return result.
        Ok(StoredPromise::from(result).load(cx))
    }

    // https://fs.spec.whatwg.org/#filesystemdirectoryhandle-asynchronous-iterator-initialization-steps
    pub(crate) fn asynchronous_iterator_initialization_steps(
        &self,
        _: &BrandedCallContext<'_>,
    ) -> WebIdlResult<FileSystemDirectoryHandleIteratorState> {
        // 1. Set iterator's past results to an empty set.
        Ok(FileSystemDirectoryHandleIteratorState {
            global_realm: relevant_global_object(self).shape().realm(),
            locator: self.handle.queued_locator(),
            last_result: Rc::new(RefCell::new(None)),
        })
    }
}

/// The state of an asynchronous iterator of a FileSystemDirectoryHandle, with what it needs of its target.
#[derive(Trace)]
pub(crate) struct FileSystemDirectoryHandleIteratorState {
    /// The realm of the relevant global object of the handle.
    global_realm: Gc<Realm>,
    /// The locator of the handle.
    #[gc(untraced)]
    locator: QueuedLocator,
    /// The past results of the iterator, which are the names of the children up to the one that it returned last, as
    /// the children of a directory entry are iterated over in the order of their names.
    #[gc(untraced)]
    last_result: Rc<RefCell<Option<String>>>,
}

impl AsyncIterable for FileSystemDirectoryHandle {
    type IteratorState = FileSystemDirectoryHandleIteratorState;

    // https://fs.spec.whatwg.org/#filesystemdirectoryhandle-get-the-next-iteration-result
    fn get_the_next_iteration_result(
        cx: &BrandedCallContext<'_>,
        iterator: &FileSystemDirectoryHandleIteratorState,
    ) -> StoredPromise {
        // 1. Let promise be a new promise.
        let promise = create_promise(cx.vm(), cx.realm());

        // 2. Enqueue the following steps to the file system queue:
        enqueue_steps(
            cx.vm(),
            promise,
            iterator.global_realm.global_object(),
            (iterator.locator.clone(), iterator.last_result.clone()),
            |environment, (locator, last_result)| {
                // 1. Let directory be the result of locating an entry given handle's locator.
                // 2. Let accessResult be the result of running directory's query access given "read".
                // NB: The access algorithms of the entries of a bucket file system always grant access.

                // NB: The steps of the storage task that work on the entry run here, where the entry is asked for.
                let locator = locator.get();
                let child = next_child_entry(environment, &locator, last_result.borrow().as_deref())?;
                let Some((name, kind)) = child else {
                    return Ok(None);
                };
                last_result.replace(Some(name.clone()));
                Ok(Some((name.clone(), locator.child(kind, &name))))
            },
            // 3. Queue a storage task with handle's relevant global object to run these steps:
            |cx, child| {
                // 1. If accessResult's permission state is not "granted", reject promise with a DOMException of
                //    accessResult's error name and abort these steps.
                // 2. If directory is null, reject result with a "NotFoundError" DOMException and abort these steps.
                //     1. Assert: directory is a directory entry.
                // 3. Let child be a file system entry in directory's children, such that child's name is not contained
                //    in iterator's past results, or null if no such entry exists.
                let child = child.map_err(|error| cx.with_brand(|cx| exception_for(cx, error)))?;

                // 4. If child is null, resolve promise with undefined and abort these steps.
                // NB: The promise is resolved with end of iteration, which is what ends the iteration.
                let Some((name, child_locator)) = child else {
                    return Ok(END_OF_ITERATION);
                };

                // 5. Append child's name to iterator's past results.
                // 6. If child is a file entry:
                //     1. Let result be the result of creating a child FileSystemFileHandle with handle's locator and
                //        child's name in handle's relevant Realm.
                // 7. Otherwise:
                //     1. Let result be the result of creating a child FileSystemDirectoryHandle with handle's locator
                //        and child's name in handle's relevant Realm.
                let name = cx.with_brand(|cx| UsvString::from_utf8(&name).to_js(cx))?;
                let result = cx.with_brand(|cx| create_handle(cx, child_locator))?;

                // 8. Resolve promise with (child's name, result).
                Ok(pair_iteration_result(cx, name, result))
            },
        );

        // 3. Return promise.
        promise.into()
    }

    fn asynchronous_iterator_return(
        _: &BrandedCallContext<'_>,
        _: &FileSystemDirectoryHandleIteratorState,
        _: Value,
    ) -> StoredPromise {
        unreachable!("FileSystemDirectoryHandle defines no asynchronous iterator return algorithm")
    }
}

// https://fs.spec.whatwg.org/#filesystemdirectoryhandle
// FileSystemDirectoryHandle objects are serializable objects. Their serialization steps and deserialization steps are
// the same as those for FileSystemHandle.
impl Serializable for FileSystemDirectoryHandle {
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
            handle: FileSystemHandle::deserialize(cx, serialized, Some(FileSystemHandleKind::Directory))?,
        })
    }
}
