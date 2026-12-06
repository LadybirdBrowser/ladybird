/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2026, Tim Ledbetter <tim.ledbetter@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! StorageManager, https://storage.spec.whatwg.org/#storagemanager

use ak::Utf16String;
use libjs_rust::api::{Gc, Object, PropertyKey, Realm, Trace, Value, Vm};

use crate::bindings::conversions::ToJs;
use crate::bindings::environment_settings_object::{current_settings_object, relevant_settings_object};
use crate::bindings::global_object::relevant_global_object;
use crate::bindings::interface::{
    Ref, Wrappable, allocate, create_dictionary_object, set_dictionary_member,
    with_temporary_execution_context_and_callbacks,
};
use crate::bindings::promise::{
    TaskSource, WebIdlPromise, create_promise, create_rejected_promise_from_exception, create_resolved_promise,
    in_parallel, promise_realm, queue_a_global_task, reject_promise_with_exception, resolve_promise,
};
use crate::bindings::{CallContext, Exception, WebIdlResult};
use crate::file_system::entry::{FileSystemHandleKind, FileSystemLocator};
use crate::file_system::file_system_directory_handle::FileSystemDirectoryHandle;
use crate::storage_api::storage_bottle::StorageBucketMode;
use crate::storage_api::storage_key::obtain_a_storage_key;
use crate::storage_api::storage_shelf::obtain_a_local_storage_shelf;

/// The dictionary StorageEstimate of StorageAPI/StorageManager.idl.
pub(crate) struct StorageEstimate {
    pub(crate) usage: Option<u64>,
    pub(crate) quota: Option<u64>,
}

// https://storage.spec.whatwg.org/#storagemanager
#[derive(Trace)]
pub(crate) struct StorageManager {
    realm: Gc<Realm>,
}

impl Wrappable for StorageManager {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        Some(self.realm)
    }
}

/// https://storage.spec.whatwg.org/#queue-a-storage-task
pub(crate) fn queue_a_storage_task<C: Trace + Clone + 'static>(
    vm: &Vm,
    global: Gc<Object>,
    captures: C,
    steps: fn(&Vm, C),
) {
    // To queue a storage task given a global object global and a series of steps steps, queue a global task on the
    // storage task source with global and steps.
    queue_a_global_task(vm, global, TaskSource::Storage, captures, steps);
}

impl StorageManager {
    pub(crate) fn create(vm: &Vm, realm: Gc<Realm>) -> Ref<StorageManager> {
        allocate(vm, |_| StorageManager { realm })
    }

    // https://storage.spec.whatwg.org/#dom-storagemanager-persisted
    pub(crate) fn persisted(&self, cx: &mut CallContext) -> WebIdlResult<WebIdlPromise> {
        let vm = cx.vm();

        // 1. Let promise be a new promise.
        // NB: In the realm of the call, which is that of the world of the caller.
        let promise = create_promise(vm, cx.realm());

        // 2. Let global be this's relevant global object.
        let global = relevant_global_object(self);

        // 3. Let shelf be the result of running obtain a local storage shelf with this's relevant settings object.
        let shelf = obtain_a_local_storage_shelf(vm, &relevant_settings_object(global));

        // 4. If shelf is failure, then reject promise with a TypeError.
        let Some(shelf) = shelf else {
            reject_promise_with_exception(
                vm,
                promise,
                Exception::type_error("Failed to obtain local storage shelf."),
            );
            return Ok(promise);
        };

        // 5. Otherwise, run these steps in parallel:
        in_parallel(
            vm,
            self.realm,
            (promise, global, shelf),
            |vm, (promise, global, shelf)| {
                // 1. Let persisted be true if shelf's bucket map["default"]'s mode is "persistent"; otherwise false.
                // NOTE: It will be false when there's an internal error.
                let persisted = shelf.bucket("default").mode() == Some(StorageBucketMode::Persistent);

                // 2. Queue a storage task with global to resolve promise with persisted.
                queue_a_storage_task(vm, global, (promise, persisted), resolve_promise_with_persisted);
            },
        );

        // 6. Return promise.
        Ok(promise)
    }

    // https://storage.spec.whatwg.org/#dom-storagemanager-persist
    pub(crate) fn persist(&self, cx: &mut CallContext) -> WebIdlResult<WebIdlPromise> {
        let vm = cx.vm();

        // 1. Let promise be a new promise.
        // NB: In the realm of the call, which is that of the world of the caller.
        let promise = create_promise(vm, cx.realm());

        // 2. Let global be this's relevant global object.
        let global = relevant_global_object(self);

        // 3. Let shelf be the result of running obtain a local storage shelf with this's relevant settings object.
        let shelf = obtain_a_local_storage_shelf(vm, &relevant_settings_object(global));

        // 4. If shelf is failure, then reject promise with a TypeError.
        let Some(shelf) = shelf else {
            reject_promise_with_exception(
                vm,
                promise,
                Exception::type_error("Failed to obtain local storage shelf."),
            );
            return Ok(promise);
        };

        // 5. Otherwise, run these steps in parallel:
        in_parallel(
            vm,
            self.realm,
            (promise, global, shelf),
            |vm, (promise, global, shelf)| {
                // 1. FIXME: Let permission be the result of requesting permission to use "persistent-storage".
                // NOTE: User agents are encouraged to not let the user answer this question twice for the same origin
                //       around the same time and this algorithm is not equipped to handle such a scenario.
                // NB: Until permission is requested, it is never "granted".

                // 2. Let bucket be shelf's bucket map["default"].
                let bucket = shelf.bucket("default");

                // 3. Let persisted be true if bucket's mode is "persistent"; otherwise false.
                // NOTE: It will be false when there's an internal error.
                let persisted = bucket.mode() == Some(StorageBucketMode::Persistent);

                // 4. If persisted is false and permission is "granted", then:
                //     1. Set bucket's mode to "persistent".
                //     2. If there was no internal error, then set persisted to true.

                // 5. Queue a storage task with global to resolve promise with persisted.
                queue_a_storage_task(vm, global, (promise, persisted), resolve_promise_with_persisted);
            },
        );

        // 6. Return promise.
        Ok(promise)
    }

    // https://storage.spec.whatwg.org/#dom-storagemanager-estimate
    pub(crate) fn estimate(&self, cx: &mut CallContext) -> WebIdlResult<WebIdlPromise> {
        let vm = cx.vm();

        // 1. Let promise be a new promise.
        // NB: In the realm of the call, which is that of the world of the caller.
        let promise = create_promise(vm, cx.realm());

        // 2. Let global be this's relevant global object.
        let global = relevant_global_object(self);

        // 3. Let shelf be the result of running obtain a local storage shelf with this's relevant settings object.
        let shelf = obtain_a_local_storage_shelf(vm, &relevant_settings_object(global));

        // 4. If shelf is failure, then reject promise with a TypeError.
        let Some(shelf) = shelf else {
            reject_promise_with_exception(
                vm,
                promise,
                Exception::type_error("Failed to obtain local storage shelf."),
            );
            return Ok(promise);
        };

        // 5. Otherwise, run these steps in parallel:
        in_parallel(
            vm,
            self.realm,
            (promise, global, shelf),
            |vm, (promise, global, shelf)| {
                // 1. Let usage be storage usage for shelf.
                let usage = shelf.storage_usage();

                // 2. Let quota be storage quota for shelf.
                let quota = shelf.storage_quota();

                // 3. Let dictionary be a new StorageEstimate dictionary whose usage member is usage and quota member is quota.
                // 4. If there was an internal error while obtaining usage and quota, then queue a storage task with global to
                //    reject promise with a TypeError.
                // 5. Otherwise, queue a storage task with global to resolve promise with dictionary.
                queue_a_storage_task(vm, global, (promise, usage, quota), |vm, (promise, usage, quota)| {
                    let realm = promise_realm(promise);
                    with_temporary_execution_context_and_callbacks(realm, || {
                        let dictionary = StorageEstimate {
                            usage: Some(usage),
                            quota: Some(quota),
                        };
                        resolve_promise(
                            vm,
                            promise,
                            storage_estimate_to_js(&CallContext::new(vm, realm), dictionary),
                        );
                    });
                });
            },
        );

        // 6. Return promise.
        Ok(promise)
    }

    // https://fs.spec.whatwg.org/#dom-storagemanager-getdirectory
    pub(crate) fn get_directory(&self, cx: &mut CallContext) -> WebIdlResult<WebIdlPromise> {
        let vm = cx.vm();
        let realm = cx.realm();

        // 1. Let environment be the current settings object.
        let environment = current_settings_object(vm);

        // 2. Let map be the result of running obtain a local storage bottle map with environment and "fileSystem". If
        //    this returns failure, return a promise rejected with a "SecurityError" DOMException.
        // NB: The entries of a bucket file system are kept next to the storage bottles, by the storage key that the
        //     bottle map would be obtained with.
        let Some(storage_key) = obtain_a_storage_key(&environment) else {
            return Ok(create_rejected_promise_from_exception(
                vm,
                realm,
                Exception::Dom(
                    "SecurityError",
                    Utf16String::from_utf8("The origin private file system is not available to an opaque origin"),
                ),
            ));
        };

        // 3. If map["root"] does not exist:
        //     1. Let dir be a new directory entry whose query access and request access algorithms always return a
        //        file system access result with a permission state of "granted" and with an error name of the empty
        //        string.
        //     2. Set dir's name to the empty string.
        //     3. Set dir's children to an empty set.
        //     4. Set map["root"] to dir.
        // NB: What keeps the entries of the storage key has its root directory entry from the start.

        // 4. Let root be an implementation-defined opaque string.
        let root = storage_key.origin.serialize();

        // 5. Let path be « the empty string ».
        let path = vec![String::new()];

        // 6. Let handle be the result of creating a new FileSystemDirectoryHandle. given root and path in the current
        //    realm.
        let locator = FileSystemLocator {
            kind: FileSystemHandleKind::Directory,
            root,
            path,
        };
        let current_realm = vm.current_realm().expect("a native function runs in a realm");
        let handle = allocate(vm, |_| FileSystemDirectoryHandle::new(current_realm, locator));

        // 7. Assert: locating an entry given handle's locator returns a directory entry that is the same entry as
        //    map["root"].

        // 8. Return a promise resolved with handle.
        let handle = handle.to_js(&CallContext::new(vm, current_realm))?;
        Ok(create_resolved_promise(vm, realm, handle))
    }
}

fn resolve_promise_with_persisted(vm: &Vm, (promise, persisted): (WebIdlPromise, bool)) {
    let realm = promise_realm(promise);
    with_temporary_execution_context_and_callbacks(realm, || {
        resolve_promise(vm, promise, Value::from_bool(persisted));
    });
}

// NB: The generated conversion of StorageEstimate is only built with the bindings, so the dictionary is converted here.
fn storage_estimate_to_js(cx: &CallContext, dictionary: StorageEstimate) -> Value {
    let object = create_dictionary_object(cx);
    let members = [("usage", dictionary.usage), ("quota", dictionary.quota)];
    for (name, value) in members {
        if let Some(value) = value {
            let value = value.to_js(cx).expect("converting a number does not throw");
            set_dictionary_member(cx, object, &PropertyKey::from_utf8(name), value)
                .expect("defining a member of a new object does not throw");
        }
    }
    Value::from_object(object)
}
