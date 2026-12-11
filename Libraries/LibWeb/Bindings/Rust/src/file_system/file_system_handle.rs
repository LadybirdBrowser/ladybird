/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! FileSystemHandle, https://fs.spec.whatwg.org/#api-filesystemhandle

use core::cell::RefCell;
use core::ops::Deref;
use std::rc::Rc;

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, Trace, Value};

use crate::bindings::conversions::UsvString;
use crate::bindings::environment_settings_object::relevant_settings_object;
use crate::bindings::global_object::relevant_global_object;
use crate::bindings::interface::{Inherits, Ref, Wrappable};
use crate::bindings::promise::{WebIdlPromise, create_promise};
use crate::bindings::realm_data::realm_data;
use crate::bindings::structured_data::{Serializable, SerializationReader, SerializationWriter};
use crate::bindings::world::{self, BrandedCallContext, StoredPromise};
use crate::bindings::{Exception, WebIdlResult};
pub(crate) use crate::file_system::entry::FileSystemHandleKind;
use crate::file_system::entry::{FileSystemError, FileSystemLocator, is_valid_file_name, move_entry, remove_entry};
use crate::file_system::file_system_directory_handle::{FileSystemDirectoryHandle, FileSystemRemoveOptions};
use crate::file_system::file_system_file_handle::FileSystemFileHandle;
use crate::file_system::file_system_queue::{enqueue_steps, exception_for};
use crate::storage_api::storage_key::obtain_a_storage_key;

// https://fs.spec.whatwg.org/#filesystemhandle
#[derive(Trace)]
pub(crate) struct FileSystemHandle {
    realm: Gc<Realm>,
    // https://fs.spec.whatwg.org/#filesystemhandle-locator
    // A FileSystemHandle object is associated with a locator (a file system locator).
    // NB: move() sets the locator from steps on the file system queue, which hold no cells, so they share it.
    #[gc(untraced)]
    locator: Rc<RefCell<FileSystemLocator>>,
}

impl Wrappable for FileSystemHandle {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        Some(self.realm)
    }
}

/// The locator of a FileSystemHandle as steps on the file system queue are given it. It is what the locator is when
/// the steps run, which a move() that was enqueued before them may have set.
#[derive(Clone)]
pub(crate) struct QueuedLocator(Rc<RefCell<FileSystemLocator>>);

impl QueuedLocator {
    pub(crate) fn get(&self) -> FileSystemLocator {
        self.0.borrow().clone()
    }
}

/// The paths of the entries whose locks the move() and remove() calls of a realm that have yet to run hold.
///
/// A move() or a remove() holds the lock of what it changes from when it is called until it is done, so the lock of a
/// file entry is not taken in between. What keeps the entries only learns of the call when its steps run on the file
/// system queue, so the paths are held here until then.
pub(crate) type HeldPaths = Rc<RefCell<Vec<Vec<String>>>>;

/// A move() or a remove() that has yet to run, which holds its paths until this is dropped.
pub(crate) struct PendingModification {
    held_paths: HeldPaths,
    paths: Vec<Vec<String>>,
}

impl Drop for PendingModification {
    fn drop(&mut self) {
        let mut held_paths = self.held_paths.borrow_mut();
        for path in &self.paths {
            if let Some(index) = held_paths.iter().position(|held| held == path) {
                held_paths.swap_remove(index);
            }
        }
    }
}

/// An object of FileSystemHandle or of an interface that inherits from it.
#[derive(Clone, Trace)]
#[allow(clippy::enum_variant_names, reason = "the variants have the interfaces’ names")]
pub(crate) enum AnyFileSystemHandle {
    FileSystemHandle(Ref<FileSystemHandle>),
    FileSystemDirectoryHandle(Ref<FileSystemDirectoryHandle>),
    FileSystemFileHandle(Ref<FileSystemFileHandle>),
}

impl Deref for AnyFileSystemHandle {
    type Target = FileSystemHandle;

    fn deref(&self) -> &FileSystemHandle {
        match self {
            Self::FileSystemHandle(handle) => handle,
            Self::FileSystemDirectoryHandle(handle) => {
                let handle: &FileSystemDirectoryHandle = handle;
                handle.parent()
            }
            Self::FileSystemFileHandle(handle) => {
                let handle: &FileSystemFileHandle = handle;
                handle.parent()
            }
        }
    }
}

impl FileSystemHandle {
    /// What a new FileSystemFileHandle or FileSystemDirectoryHandle in the realm is as a FileSystemHandle, given its
    /// locator.
    pub(crate) fn new(realm: Gc<Realm>, locator: FileSystemLocator) -> Self {
        Self {
            realm,
            locator: Rc::new(RefCell::new(locator)),
        }
    }

    pub(crate) fn realm(&self) -> Gc<Realm> {
        self.realm
    }

    pub(crate) fn locator(&self) -> FileSystemLocator {
        self.locator.borrow().clone()
    }

    /// Whether a move() or a remove() that has yet to run holds the lock of the entry at the path, of an entry that
    /// it is in, or of one that is in it.
    fn is_held(held_paths: &HeldPaths, path: &[String]) -> bool {
        held_paths
            .borrow()
            .iter()
            .any(|held| held.starts_with(path) || path.starts_with(held))
    }

    /// Whether the lock of the entry of this's locator cannot be taken, as a move() or a remove() that has yet to
    /// run holds it.
    pub(crate) fn is_held_by_pending_modification(&self, cx: &BrandedCallContext<'_>) -> bool {
        let held_paths = &realm_data(cx.vm(), self.realm).file_system_held_paths;
        Self::is_held(held_paths, &self.locator.borrow().path)
    }

    /// Holds the paths for a move() or a remove() of this, unless one of them is held already.
    fn hold(&self, cx: &BrandedCallContext<'_>, paths: Vec<Vec<String>>) -> Option<PendingModification> {
        let held_paths = realm_data(cx.vm(), self.realm).file_system_held_paths.clone();
        if paths.iter().any(|path| Self::is_held(&held_paths, path)) {
            return None;
        }
        held_paths.borrow_mut().extend(paths.iter().cloned());
        Some(PendingModification { held_paths, paths })
    }

    pub(crate) fn queued_locator(&self) -> QueuedLocator {
        QueuedLocator(self.locator.clone())
    }

    // https://fs.spec.whatwg.org/#dom-filesystemhandle-kind
    pub(crate) fn kind(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<FileSystemHandleKind> {
        // The kind getter steps are to return this's locator's kind.
        Ok(self.locator.borrow().kind)
    }

    // https://fs.spec.whatwg.org/#dom-filesystemhandle-name
    pub(crate) fn name(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        // The name getter steps are to return the last item (a string) of this's locator's path.
        Ok(UsvString::from_utf8(self.locator.borrow().name()))
    }

    // https://fs.spec.whatwg.org/#dom-filesystemhandle-issameentry
    pub(crate) fn is_same_entry<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        other: AnyFileSystemHandle,
    ) -> WebIdlResult<world::Promise<'w>> {
        // 1. Let realm be this's relevant Realm.
        let realm = self.realm;

        // 2. Let p be a new promise in realm.
        let p = create_promise(cx.vm(), realm);

        // 3. Enqueue the following steps to the file system queue:
        // NB: The steps resolve p in a storage task, as the steps on the queue do not run in a task.
        enqueue_steps(
            cx.vm(),
            p,
            relevant_global_object(self),
            (self.queued_locator(), other.queued_locator()),
            // 1. If this's locator is the same locator as other's locator, resolve p with true.
            // 2. Otherwise resolve p with false.
            |_, (locator, other_locator)| locator.get() == other_locator.get(),
            |_, is_same_locator| Ok(Value::from_bool(is_same_locator)),
        );

        // 4. Return p.
        Ok(StoredPromise::from(p).load(cx))
    }

    // https://github.com/whatwg/fs/pull/10
    pub(crate) fn move_to_name<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        name: UsvString,
    ) -> WebIdlResult<world::Promise<'w>> {
        let promise = self.r#move(cx, None, Some(name.to_utf8()));
        Ok(StoredPromise::from(promise).load(cx))
    }

    // https://github.com/whatwg/fs/pull/10
    pub(crate) fn move_to_directory<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        parent: Ref<FileSystemDirectoryHandle>,
        name: Option<UsvString>,
    ) -> WebIdlResult<world::Promise<'w>> {
        let parent: &FileSystemDirectoryHandle = &parent;
        let destination = parent.parent().locator();
        let promise = self.r#move(cx, Some(destination), name.map(|name| name.to_utf8()));
        Ok(StoredPromise::from(promise).load(cx))
    }

    /// The steps of move(), which make the entry of this's locator the child of the directory entry that
    /// `destination` locates, or of the one that it is a child of, that is called `name`, or what it is called. A
    /// file takes the place of a file that is called that already.
    fn r#move(
        &self,
        cx: &BrandedCallContext<'_>,
        destination: Option<FileSystemLocator>,
        name: Option<String>,
    ) -> WebIdlPromise {
        let result = create_promise(cx.vm(), self.realm);

        // NB: The entry and where it is to be are held until the steps have run.
        let locator = self.locator();
        let mut paths = vec![locator.path.clone()];
        let destination_path = match &destination {
            Some(destination) => Some(destination.path.as_slice()),
            None => locator.path.split_last().map(|(_, path)| path),
        };
        if let Some(destination_path) = destination_path.filter(|path| !path.is_empty()) {
            let mut path = destination_path.to_vec();
            path.push(name.clone().unwrap_or_else(|| locator.name().to_owned()));
            if path != locator.path {
                paths.push(path);
            }
        }
        let pending = cx.with_brand(|cx| self.hold(cx, paths));

        enqueue_steps(
            cx.vm(),
            result,
            relevant_global_object(self),
            (self.queued_locator(), destination, name, pending),
            |environment, (queued_locator, destination, name, pending)| {
                let Some(_pending) = pending else {
                    return Err(Some(FileSystemError::NoModificationAllowed));
                };
                let locator = queued_locator.get();
                let name = name.unwrap_or_else(|| locator.name().to_owned());
                if !is_valid_file_name(&name) {
                    return Err(None);
                }
                // NB: The root of a file system is the child of nothing, and stays where it is.
                let Some((_, parent_path)) = locator.path.split_last().filter(|(_, path)| !path.is_empty()) else {
                    return Err(Some(FileSystemError::InvalidModification));
                };
                let destination = destination.unwrap_or_else(|| FileSystemLocator {
                    kind: FileSystemHandleKind::Directory,
                    root: locator.root.clone(),
                    path: parent_path.to_vec(),
                });
                move_entry(environment, &locator, &destination, &name).map_err(Some)?;

                // NB: The handle goes on to locate the entry, which what is enqueued after these steps relies on.
                *queued_locator.0.borrow_mut() = destination.child(locator.kind, &name);
                Ok(())
            },
            |cx, moved| match moved {
                Ok(()) => Ok(Value::UNDEFINED),
                Err(Some(error)) => Err(cx.with_brand(|cx| exception_for(cx, error))),
                Err(None) => Err(Exception::type_error("The name is not a valid file name")),
            },
        );
        result
    }

    // https://github.com/whatwg/fs/pull/9
    pub(crate) fn remove<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        options: FileSystemRemoveOptions,
    ) -> WebIdlResult<world::Promise<'w>> {
        let result = create_promise(cx.vm(), self.realm);
        enqueue_steps(
            cx.vm(),
            result,
            relevant_global_object(self),
            (
                self.queued_locator(),
                options.recursive,
                self.hold(cx, vec![self.locator().path]),
            ),
            |environment, (locator, recursive, pending)| {
                let Some(_pending) = pending else {
                    return Err(FileSystemError::NoModificationAllowed);
                };
                remove_entry(environment, &locator.get(), recursive)
            },
            |cx, removed| match removed {
                Ok(()) => Ok(Value::UNDEFINED),
                Err(error) => Err(cx.with_brand(|cx| exception_for(cx, error))),
            },
        );
        Ok(StoredPromise::from(result).load(cx))
    }

    /// The serialization steps of a FileSystemHandle, https://fs.spec.whatwg.org/#filesystemhandle
    pub(crate) fn serialize(&self, serialized: &mut SerializationWriter) {
        // 1. Set serialized.[[Origin]] to value's relevant settings object's origin.
        let origin = relevant_settings_object(relevant_global_object(self)).origin();
        serialized.write_utf16_string(&Utf16String::from_utf8(&origin.serialize()));

        // 2. Set serialized.[[Locator]] to value's locator.
        let locator = self.locator.borrow();
        serialized.write_u8(match locator.kind {
            FileSystemHandleKind::File => 0,
            FileSystemHandleKind::Directory => 1,
        });
        serialized.write_utf16_string(&Utf16String::from_utf8(&locator.root));
        serialized.write_u32(u32::try_from(locator.path.len()).expect("a file system path has few items"));
        for item in &locator.path {
            serialized.write_utf16_string(&Utf16String::from_utf8(item));
        }
    }

    /// The deserialization steps of a FileSystemHandle of the kind, https://fs.spec.whatwg.org/#filesystemhandle
    pub(crate) fn deserialize(
        cx: &BrandedCallContext<'_>,
        serialized: &mut SerializationReader,
        kind: Option<FileSystemHandleKind>,
    ) -> WebIdlResult<Self> {
        let data_clone_error = |message: &str| Exception::Dom("DataCloneError", Utf16String::from_utf8(message));
        let read_string = |serialized: &mut SerializationReader| -> WebIdlResult<String> {
            Ok(String::from_utf16_lossy(&serialized.read_utf16_string()?.to_utf16()))
        };

        // 1. If serialized.[[Origin]] is not same origin with value's relevant settings object's origin, then throw a
        //    "DataCloneError" DOMException.
        let serialized_origin = read_string(serialized)?;
        // NB: An environment that no storage key is obtained for, as one with an opaque origin, has no file system
        //     whose entries a handle could locate.
        let settings = relevant_settings_object(cx.realm().global_object());
        let is_same_origin =
            obtain_a_storage_key(&settings).is_some() && settings.origin().serialize() == serialized_origin;
        if !is_same_origin {
            return Err(data_clone_error("A FileSystemHandle is not shared across origins"));
        }

        // 2. Set value's locator to serialized.[[Locator]].
        let locator_kind = match serialized.read_u8()? {
            0 => FileSystemHandleKind::File,
            1 => FileSystemHandleKind::Directory,
            _ => return Err(data_clone_error("The kind of the FileSystemHandle is not one")),
        };
        if kind.is_some_and(|kind| kind != locator_kind) {
            return Err(data_clone_error("The FileSystemHandle is not of its kind"));
        }
        let root = read_string(serialized)?;
        let path_size = serialized.read_u32()?;
        let mut path = Vec::new();
        for _ in 0..path_size {
            path.push(read_string(serialized)?);
        }
        if path.is_empty() {
            return Err(data_clone_error("The path of the FileSystemHandle is empty"));
        }
        Ok(Self::new(
            cx.realm(),
            FileSystemLocator {
                kind: locator_kind,
                root,
                path,
            },
        ))
    }
}

impl Serializable for FileSystemHandle {
    fn serialization_steps(
        &self,
        _: &BrandedCallContext<'_>,
        serialized: &mut SerializationWriter,
        _for_storage: bool,
    ) -> WebIdlResult<()> {
        self.serialize(serialized);
        Ok(())
    }

    fn deserialization_steps(cx: &BrandedCallContext<'_>, serialized: &mut SerializationReader) -> WebIdlResult<Self> {
        Self::deserialize(cx, serialized, None)
    }
}
