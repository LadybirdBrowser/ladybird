/*
 * Copyright (c) 2024, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2024-2025, stelar7 <dudedbz@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! IDBFactory, https://w3c.github.io/IndexedDB/#factory-interface

use ak::Utf16String;
use libjs_rust::api::{Array, Gc, Must, Object, PrimitiveString, PropertyKey, Realm, Trace, Value, Vm};

use crate::bindings::environment_settings_object::relevant_settings_object;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::with_call_context;
use crate::bindings::world::{self, BrandedCallContext, StoredPromise};
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::event::Event;
use crate::indexed_db::idb_open_db_request::IDBOpenDBRequest;
use crate::indexed_db::idb_request::AnyIDBRequest;
use crate::indexed_db::internal::algorithms::{
    DeleteResult, OpenResult, convert_a_value_to_a_key, delete_a_database, fire_a_version_change_event,
    open_a_database_connection, queue_a_database_task, set_idb_request_result,
};
use crate::indexed_db::internal::function::{NoCells, create_function, create_function_with};
use crate::indexed_db::internal::key::Key;
use crate::indexed_db::remote;
use crate::storage_api::storage_key::obtain_a_storage_key;
use libwebcommon_rust::indexed_db::backend::{DatabaseInfo, Error as BackendError};

/// The dictionary IDBDatabaseInfo of IndexedDB/IDBFactory.idl.
pub(crate) struct IDBDatabaseInfo {
    pub(crate) name: Option<Utf16String>,
    pub(crate) version: Option<u64>,
}

// https://w3c.github.io/IndexedDB/#idbfactory
#[derive(Trace)]
pub(crate) struct IDBFactory {
    realm: Gc<Realm>,
}

impl Wrappable for IDBFactory {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        Some(self.realm)
    }
}

impl IDBFactory {
    pub(crate) fn create(vm: &Vm, realm: Gc<Realm>) -> Ref<IDBFactory> {
        allocate(vm, |_| IDBFactory { realm })
    }

    // https://w3c.github.io/IndexedDB/#dom-idbfactory-open
    pub(crate) fn open(
        &self,
        cx: &BrandedCallContext<'_>,
        name: Utf16String,
        version: Option<u64>,
    ) -> WebIdlResult<Ref<IDBOpenDBRequest>> {
        let vm = cx.vm();
        let realm = self.realm;

        // 1. If version is 0 (zero), throw a TypeError.
        if version == Some(0) {
            return Err(Exception::type_error("The version provided must not be 0"));
        }

        // 2. Let environment be this's relevant settings object.
        // 3. Let storageKey be the result of running obtain a storage key given environment.
        //    If failure is returned, then throw a "SecurityError" DOMException and abort these steps.
        let Some(storage_key) = obtain_a_storage_key(&relevant_settings_object(realm.global_object())) else {
            return Err(Exception::Dom(
                "SecurityError",
                Utf16String::from_utf8("Failed to obtain a storage key"),
            ));
        };

        // 4. Let request be a new open request.
        let request = IDBOpenDBRequest::create(vm, realm);

        // 5. Run these steps in parallel:
        // NB: We could defer these steps, but it wouldn't be observable anyway, since open_a_database_connection() will
        //     put this work into a queue and then process it later in the event loop regardless.

        // 1. Let result be the result of opening a database connection, with storageKey, name, version if given and undefined otherwise, and request.
        open_a_database_connection(
            vm,
            realm,
            storage_key,
            name,
            version,
            AnyIDBRequest::IDBOpenDBRequest(request),
            create_function_with(vm, (realm, request), |vm, &(realm, request), result: OpenResult| {
                // 2. Set request’s processed flag to true.
                let request = AnyIDBRequest::IDBOpenDBRequest(request);
                request.set_processed(true);

                // 3. Queue a database task to run these steps:
                queue_a_database_task(
                    vm,
                    create_function(vm, (realm, request, result), |vm, &(realm, request, ref result), ()| {
                        match result {
                            // 1. If result is an error, then:
                            Err(error) => {
                                // 1. Set request’s result to undefined.
                                request.set_result(Value::UNDEFINED);

                                // 2. Set request’s error to result.
                                request.set_error(vm, Some(error.clone()));

                                // 3. Set request’s done flag to true.
                                request.set_done(true);

                                // 4. Fire an event named error at request with its bubbles and cancelable attributes initialized to true.
                                request.event_target().dispatch_event(Event::create(
                                    request.realm(),
                                    "error",
                                    true,
                                    true,
                                    false,
                                ));
                            }
                            // 2. Otherwise:
                            Ok(connection) => {
                                // 1. Set request’s result to result.
                                set_idb_request_result(vm, realm, request, *connection);

                                // 2. Set request’s done flag to true.
                                request.set_done(true);

                                // 3. Fire an event named success at request.
                                request.event_target().dispatch_event(Event::create(
                                    request.realm(),
                                    "success",
                                    false,
                                    false,
                                    false,
                                ));
                            }
                        }
                    }),
                );
            }),
        );

        // 6. Return a new IDBOpenDBRequest object for request.
        Ok(request)
    }

    // https://w3c.github.io/IndexedDB/#dom-idbfactory-cmp
    pub(crate) fn cmp(
        &self,
        cx: &mut BrandedCallContext<'_>,
        first: world::Value<'_>,
        second: world::Value<'_>,
    ) -> WebIdlResult<i16> {
        // NB: The keys are converted from the values, and no value is kept.
        let (first, second) = (first.raw(), second.raw());
        with_call_context(cx.vm(), self.realm, |cx| {
            // 1. Let a be the result of converting a value to a key with first. Rethrow any exceptions.
            let a = convert_a_value_to_a_key(cx, first, None)?;

            // 2. If a is "invalid value" or "invalid type", throw a "DataError" DOMException.
            if a.is_invalid() {
                return Err(Exception::Dom(
                    "DataError",
                    Utf16String::from_utf8("Failed to convert a value to a key"),
                ));
            }

            // 3. Let b be the result of converting a value to a key with second. Rethrow any exceptions.
            let b = convert_a_value_to_a_key(cx, second, None)?;

            // 4. If b is "invalid value" or "invalid type", throw a "DataError" DOMException.
            if b.is_invalid() {
                return Err(Exception::Dom(
                    "DataError",
                    Utf16String::from_utf8("Failed to convert a value to a key"),
                ));
            }

            // 5. Return the results of comparing two keys with a and b.
            Ok(i16::from(Key::compare_two_keys(&a, &b)))
        })
    }

    // https://w3c.github.io/IndexedDB/#dom-idbfactory-deletedatabase
    pub(crate) fn delete_database(
        &self,
        cx: &BrandedCallContext<'_>,
        name: Utf16String,
    ) -> WebIdlResult<Ref<IDBOpenDBRequest>> {
        let vm = cx.vm();
        let realm = self.realm;

        // 1. Let environment be this's relevant settings object.
        // 2. Let storageKey be the result of running obtain a storage key given environment.
        //    If failure is returned, then throw a "SecurityError" DOMException and abort these steps.
        let Some(storage_key) = obtain_a_storage_key(&relevant_settings_object(realm.global_object())) else {
            return Err(Exception::Dom(
                "SecurityError",
                Utf16String::from_utf8("Failed to obtain a storage key"),
            ));
        };

        // 3. Let request be a new open request.
        let request = IDBOpenDBRequest::create(vm, realm);

        // 4. Run these steps in parallel:
        // NB: We could defer these steps, but it wouldn't be observable anyway, since delete_a_database() will
        //     put this work into a queue and then process it later in the event loop regardless.

        // 1. Let result be the result of deleting a database, with storageKey, name, and request.
        delete_a_database(
            vm,
            realm,
            storage_key,
            name,
            AnyIDBRequest::IDBOpenDBRequest(request),
            create_function_with(vm, (realm, request), |vm, &(realm, request), result: DeleteResult| {
                // 2. Set request’s processed flag to true.
                let request = AnyIDBRequest::IDBOpenDBRequest(request);
                request.set_processed(true);

                // 3. Queue a database task to run these steps:
                queue_a_database_task(
                    vm,
                    create_function(vm, (realm, request, result), |vm, &(realm, request, ref result), ()| {
                        match result {
                            // 1. If result is an error, set request’s error to result, set request’s done flag to true, and fire an event
                            //    named error at request with its bubbles and cancelable attributes initialized to true.
                            Err(error) => {
                                request.set_error(vm, Some(error.clone()));
                                request.set_done(true);
                                request.event_target().dispatch_event(Event::create(
                                    request.realm(),
                                    "error",
                                    true,
                                    true,
                                    false,
                                ));
                            }
                            // 2. Otherwise, set request’s result to undefined, set request’s done flag to true, and fire a version change
                            //    event named success at request with result and null.
                            Ok(value) => {
                                request.set_result(Value::UNDEFINED);
                                request.set_done(true);
                                fire_a_version_change_event(vm, realm, "success", request.event_target(), *value, None);
                            }
                        }
                    }),
                );
            }),
        );

        // 5. Return a new IDBOpenDBRequest object for request.
        Ok(request)
    }

    // https://w3c.github.io/IndexedDB/#dom-idbfactory-databases
    pub(crate) fn databases<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Promise<'w>> {
        let vm = cx.vm();
        let realm = self.realm;
        // NB: The promise, its result and its errors are of the realm of the call, which is that of the world of the
        //     caller, where this's relevant realm is that of the main world.
        let call_realm = cx.realm();
        let promise = StoredPromise::create(vm, call_realm);

        // 1. Let environment be this's relevant settings object.
        // 2. Let storageKey be the result of running obtain a storage key given environment.
        //    If failure is returned, then return a promise rejected with a "SecurityError" DOMException
        let Some(storage_key) = obtain_a_storage_key(&relevant_settings_object(realm.global_object())) else {
            promise.reject_with_exception(
                vm,
                Exception::Dom(
                    "SecurityError",
                    Utf16String::from_utf8("Failed to obtain a storage key"),
                ),
            );
            return Ok(promise.load(cx));
        };

        // 3. Let p be a new promise.
        // NB: p is the promise created above.

        // 4. Run these steps in parallel:
        let _ = storage_key;
        let Some(client_id) = remote::client_for(vm, realm) else {
            promise.reject_with_exception(
                vm,
                Exception::Dom("UnknownError", Utf16String::from_utf8("The databases can't be reached")),
            );
            return Ok(promise.load(cx));
        };
        // NB: The backend determines the database set in step 4.1 and filters version 0 in step 4.3.1.
        remote::list_databases(
            vm,
            client_id,
            create_function_with(
                vm,
                (call_realm, promise),
                |vm, &(realm, promise), databases: Result<Vec<DatabaseInfo>, BackendError>| {
                    // 4.1. Let databases be the set of databases in storageKey. If this cannot be determined for
                    //      any reason, then queue a database task to reject p with an appropriate error (e.g. an
                    //      "UnknownError" DOMException) and terminate these steps.
                    // 4.4. Queue a database task to resolve p with result.
                    queue_a_database_task(
                        vm,
                        create_function(
                            vm,
                            (realm, promise, NoCells(databases)),
                            |vm, &(realm, promise, ref databases), ()| {
                                crate::bindings::interface::with_temporary_execution_context_and_callbacks(
                                    realm,
                                    || match &databases.0 {
                                        Ok(databases) => {
                                            resolve_database_info_list_promise(vm, realm, promise, databases);
                                        }
                                        Err(error) => {
                                            with_call_context(vm, realm, |cx| {
                                                let message = Utf16String::from_utf8(&error.message);
                                                let error = Exception::Dom("UnknownError", message).throw(cx);
                                                promise.reject(vm, error.value());
                                            });
                                        }
                                    },
                                );
                            },
                        ),
                    );
                },
            ),
        );

        // 5. Return p.
        Ok(promise.load(cx))
    }
}

// NB: The generated conversion of IDBDatabaseInfo is only built with the bindings, so the dictionaries are built here.
// https://w3c.github.io/IndexedDB/#dom-idbfactory-databases
fn resolve_database_info_list_promise(vm: &Vm, realm: Gc<Realm>, promise: StoredPromise, databases: &[DatabaseInfo]) {
    // 4.2. Let result be a new list.
    let result = Array::create(vm, realm, 0, None).must();

    // 4.3. For each db of databases:
    for (result_index, db) in (0u64..).zip(databases) {
        // NB: Step 4.3.1 runs in the backend.
        let version = db.version;
        let name = remote::string_from(&db.name);

        // 4.3.2. Let info be a new IDBDatabaseInfo dictionary.
        let info = Object::create(vm, realm, Some(realm.intrinsics().object_prototype(vm)));
        // 4.3.3. Set info’s name dictionary member to db’s name.
        info.create_data_property(
            vm,
            const { &PropertyKey::from_constant_string("name") },
            Value::from_string(PrimitiveString::create(vm, name)),
            None,
            None,
        )
        .must();
        // 4.3.4. Set info’s version dictionary member to db’s version.
        #[allow(
            clippy::cast_precision_loss,
            reason = "the C++ converted the version to a double as well"
        )]
        info.create_data_property(
            vm,
            const { &PropertyKey::from_constant_string("version") },
            Value::from_f64(version as f64),
            None,
            None,
        )
        .must();
        // 4.3.5. Append info to result.
        result
            .create_data_property_or_throw(vm, &PropertyKey::from_number(result_index), Value::from_object(info))
            .must();
    }

    promise.resolve(vm, Value::from_object(result));
}
