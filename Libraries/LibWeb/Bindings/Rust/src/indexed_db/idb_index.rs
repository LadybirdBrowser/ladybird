/*
 * Copyright (c) 2024-2025, stelar7 <dudedbz@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! IDBIndex, https://w3c.github.io/IndexedDB/#index-interface

use core::cell::RefCell;

use ak::Utf16String;
use libjs_rust::api::{Gc, GcRefCell, Realm, Trace, Value, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::with_call_context;
use crate::bindings::world::{self, BrandedCallContext, StoredValue, ToWorldValue};
use crate::indexed_db::idb_cursor::{CursorSourceHandle, IDBCursor, IDBCursorDirection};
use crate::indexed_db::idb_object_store::{
    IDBGetAllOptions, IDBObjectStore, constraint_error, invalid_state_error, request_of, transaction_inactive_error,
};
use crate::indexed_db::idb_request::{IDBRequest, IDBRequestSource};
use crate::indexed_db::idb_transaction::IDBTransaction;
use crate::indexed_db::internal::algorithms::{
    KeyPath, RecordKind, asynchronously_execute_a_remote_request, convert_a_key_path_to_a_value,
    convert_a_value_to_a_key_range, create_a_request_to_retrieve_multiple_items,
    create_a_request_to_retrieve_multiple_items_with_options,
};
use crate::indexed_db::internal::index::{Index, IndexRef};
use crate::indexed_db::remote;
use crate::indexed_db::remote_ops::{
    backend_direction, backend_range, count_conversion, cursor_conversion, index_source, key_conversion,
    value_conversion,
};
use libwebcommon_rust::indexed_db::backend::Operation as BackendOperation;

// https://w3c.github.io/IndexedDB/#index-interface
#[derive(Trace)]
pub(crate) struct IDBIndex {
    // An index handle has an associated index and an associated object store handle.
    index: IndexRef,
    object_store_handle: Ref<IDBObjectStore>,

    // An index handle has a name, which is initialized to the name of the associated index when the index handle is created.
    #[gc(untraced)]
    name: RefCell<Utf16String>,

    // NB: The keyPath getter returns the same Array every time it is inspected in the same realm.
    key_path_arrays: GcRefCell<Vec<(Gc<Realm>, StoredValue)>>,
}

impl Wrappable for IDBIndex {}

impl IDBIndex {
    pub(crate) fn create(vm: &Vm, index: IndexRef, object_store: Ref<IDBObjectStore>) -> Ref<IDBIndex> {
        let handle = allocate(vm, |_| IDBIndex {
            index,
            object_store_handle: object_store,
            name: RefCell::new(index.name()),
            key_path_arrays: GcRefCell::new(Vec::new()),
        });
        object_store.transaction_object().register_index_handle(vm, handle);
        handle
    }

    pub(crate) fn realm(&self) -> Gc<Realm> {
        self.object_store_handle.realm()
    }

    // The transaction of an index handle is the transaction of its associated object store handle.
    pub(crate) fn transaction_object(&self) -> Ref<IDBTransaction> {
        self.object_store_handle.transaction_object()
    }

    pub(crate) fn index(&self) -> IndexRef {
        self.index
    }

    pub(crate) fn object_store_handle(&self) -> Ref<IDBObjectStore> {
        self.object_store_handle
    }

    pub(crate) fn update_name(&self) {
        *self.name.borrow_mut() = self.index.name();
    }

    // https://w3c.github.io/IndexedDB/#dom-idbindex-name
    pub(crate) fn name(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // The name getter steps are to return this’s name.
        Ok(self.name.borrow().clone())
    }

    // https://w3c.github.io/IndexedDB/#dom-idbindex-name
    pub(crate) fn set_name(&self, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        let vm = cx.vm();

        // 1. Let name be the given value.
        let name = &value;

        // 2. Let transaction be this’s transaction.
        let transaction = self.transaction_object();

        // 3. Let index be this’s index.
        let index = self.index;

        // 4. If transaction is not an upgrade transaction, throw an "InvalidStateError" DOMException.
        if !transaction.is_upgrade_transaction() {
            return Err(invalid_state_error("Transaction is not an upgrade transaction"));
        }

        // 5. If transaction’s state is not active, then throw a "TransactionInactiveError" DOMException.
        if !transaction.is_active() {
            return Err(transaction_inactive_error(
                "Transaction is not active while updating index name",
            ));
        }

        // 6. If index or index’s object store has been deleted, throw an "InvalidStateError" DOMException.
        if index.is_deleted() || index.object_store().is_deleted() {
            return Err(invalid_state_error("Index or its object store has been deleted"));
        }

        // 7. If index’s name is equal to name, terminate these steps.
        if index.name() == *name {
            return Ok(());
        }

        // 8. If an index named name already exists in index’s object store, throw a "ConstraintError" DOMException.
        if index.object_store().index_set_get(name).is_some() {
            return Err(constraint_error("An index with the given name already exists"));
        }

        // AD-HOC: Log the rename for potential revert on abort.
        self.object_store_handle
            .store()
            .mutation_log()
            .expect("an upgrade transaction logs the mutations of its stores")
            .note_index_renamed(vm, index, index.name());

        // NB: The backend renames the stored index; the agent mirrors that name in its metadata.
        // 9. Set index’s name to name.
        remote::change_schema(
            vm,
            self.transaction_object(),
            BackendOperation::RenameIndex {
                store: remote::name_from(&index.object_store().name()),
                name: remote::name_from(&index.name()),
                new_name: remote::name_from(name),
            },
        );
        Index::set_name(index, vm, name.clone());

        // NOTE: Update the key in the map so it still matches the name
        self.object_store_handle
            .rename_index_set_entry(vm, &self.name.borrow(), name.clone());

        // 10. Set this’s name to name.
        *self.name.borrow_mut() = name.clone();

        Ok(())
    }

    // https://w3c.github.io/IndexedDB/#dom-idbindex-objectstore
    pub(crate) fn object_store(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<IDBObjectStore>> {
        // The objectStore getter steps are to return this’s object store handle.
        Ok(self.object_store_handle)
    }

    // https://w3c.github.io/IndexedDB/#dom-idbindex-keypath
    pub(crate) fn key_path(&self) -> &KeyPath {
        self.index.key_path()
    }

    // https://w3c.github.io/IndexedDB/#dom-idbindex-keypath
    pub(crate) fn key_path_value<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Value<'w>> {
        // The keyPath getter steps are to return this’s index’s key path. The key path is converted as a DOMString (if a
        // string) or a sequence<DOMString> (if a list of strings), per [WEBIDL].
        // NOTE: The returned value is not the same instance that was used when the index was created. However, if this
        //       attribute returns an object (specifically an Array), it returns the same object instance every time it is
        //       inspected. Changing the properties of the object has no effect on the index.
        let realm = cx.realm();
        let cached_array = self
            .key_path_arrays
            .borrow()
            .iter()
            .find(|(array_realm, _)| *array_realm == realm)
            .map(|(_, array)| *array);
        if let Some(array) = cached_array {
            return Ok(array.load(cx));
        }

        let value = convert_a_key_path_to_a_value(cx, self.key_path());
        if value.is_object() {
            self.key_path_arrays
                .borrow_mut(cx.vm())
                .push((realm, StoredValue::from(value)));
        }
        Ok(value.to_world_value(cx))
    }

    // https://w3c.github.io/IndexedDB/#dom-idbindex-multientry
    pub(crate) fn multi_entry(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // The multiEntry getter steps are to return this’s index’s multiEntry flag.
        Ok(self.index.multi_entry())
    }

    // https://w3c.github.io/IndexedDB/#dom-idbindex-unique
    pub(crate) fn unique(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // The unique getter steps are to return this’s index’s unique flag.
        Ok(self.index.unique())
    }

    // https://w3c.github.io/IndexedDB/#dom-idbindex-opencursor
    pub(crate) fn open_cursor<'w>(
        this: &Ref<Self>,
        cx: &mut BrandedCallContext<'w>,
        query: Option<world::Value<'w>>,
        direction: IDBCursorDirection,
    ) -> WebIdlResult<Ref<IDBRequest>> {
        let query = query.map(world::Value::raw);
        let vm = cx.vm();
        let realm = this.realm();
        with_call_context(vm, realm, |realm_cx| {
            // 1. Let transaction be this’s transaction.
            let transaction = this.transaction_object();

            // 2. Let index be this’s index.
            let index = this.index;

            // 3. If index or index’s object store has been deleted, throw an "InvalidStateError" DOMException.
            if index.is_deleted() || index.object_store().is_deleted() {
                return Err(invalid_state_error("Index or its object store has been deleted"));
            }

            // 4. If transaction’s state is not active, then throw a "TransactionInactiveError" DOMException.
            if !transaction.is_active() {
                return Err(transaction_inactive_error(
                    "Transaction is not active while opening cursor",
                ));
            }

            // 5. Let range be the result of converting a value to a key range with query. Rethrow any exceptions.
            let range = realm_cx.with_brand(|cx| convert_a_value_to_a_key_range(cx, query, false))?;

            // 6. Let cursor be a new cursor with its source handle set to this, undefined position, direction set to direction, got value flag set to false, undefined key and value, range set to range, and key only flag set to false.
            let cursor = IDBCursor::create(
                vm,
                CursorSourceHandle::Index(*this),
                None,
                direction,
                false,
                None,
                None,
                range,
                false,
            );

            // 7. Let operation be an algorithm to run iterate a cursor with the current Realm record and cursor.
            let operation = BackendOperation::OpenCursor {
                cursor: cursor.remote_id(),
                source: index_source(index),
                range: backend_range(&range),
                direction: backend_direction(direction),
                key_only: cursor.key_only(),
            };
            let conversion = cursor_conversion(vm, cx.realm(), cursor);

            // 8. Let request be the result of running asynchronously execute a request with this and operation.
            let request = request_of(asynchronously_execute_a_remote_request(
                vm,
                IDBRequestSource::Index(*this),
                operation,
                conversion,
                None,
            ));

            // 9. Set cursor’s request to request.
            cursor.set_request(Some(request));

            // 10. Return request.
            Ok(request)
        })
    }

    // https://w3c.github.io/IndexedDB/#dom-idbindex-get
    pub(crate) fn get<'w>(
        this: &Ref<Self>,
        cx: &mut BrandedCallContext<'w>,
        query: world::Value<'w>,
    ) -> WebIdlResult<Ref<IDBRequest>> {
        let query = query.raw();
        let vm = cx.vm();
        let realm = this.realm();
        with_call_context(vm, realm, |realm_cx| {
            // 1. Let transaction be this’s transaction.
            let transaction = this.transaction_object();

            // 2. Let index be this’s index.
            let index = this.index;

            // 3. If index or index’s object store has been deleted, throw an "InvalidStateError" DOMException.
            if index.is_deleted() || index.object_store().is_deleted() {
                return Err(invalid_state_error("Index or its object store has been deleted"));
            }

            // 4. If transaction’s state is not active, then throw a "TransactionInactiveError" DOMException.
            if !transaction.is_active() {
                return Err(transaction_inactive_error("Transaction is not active while getting"));
            }

            // 5. Let range be the result of converting a value to a key range with query and true. Rethrow any exceptions.
            let range = realm_cx.with_brand(|cx| convert_a_value_to_a_key_range(cx, Some(query), true))?;

            // 6. Let operation be an algorithm to run retrieve a referenced value from an index with the current Realm record, index, and range.
            let operation = BackendOperation::Get {
                source: index_source(index),
                range: backend_range(&range),
            };

            // 7. Return the result (an IDBRequest) of running asynchronously execute a request with this and operation.
            Ok(request_of(asynchronously_execute_a_remote_request(
                vm,
                IDBRequestSource::Index(*this),
                operation,
                value_conversion(vm, cx.realm(), index.object_store()),
                None,
            )))
        })
    }

    // https://w3c.github.io/IndexedDB/#dom-idbindex-getkey
    pub(crate) fn get_key<'w>(
        this: &Ref<Self>,
        cx: &mut BrandedCallContext<'w>,
        query: world::Value<'w>,
    ) -> WebIdlResult<Ref<IDBRequest>> {
        let query = query.raw();
        let vm = cx.vm();
        let realm = this.realm();
        with_call_context(vm, realm, |realm_cx| {
            // 1. Let transaction be this’s transaction.
            let transaction = this.transaction_object();

            // 2. Let index be this’s index.
            let index = this.index;

            // 3. If index or index’s object store has been deleted, throw an "InvalidStateError" DOMException.
            if index.is_deleted() || index.object_store().is_deleted() {
                return Err(invalid_state_error("Index or its object store has been deleted"));
            }

            // 4. If transaction’s state is not active, then throw a "TransactionInactiveError" DOMException.
            if !transaction.is_active() {
                return Err(transaction_inactive_error(
                    "Transaction is not active while getting key",
                ));
            }

            // 5. Let range be the result of converting a value to a key range with query and true. Rethrow any exceptions.
            let range = realm_cx.with_brand(|cx| convert_a_value_to_a_key_range(cx, Some(query), true))?;

            // 6. Let operation be an algorithm to run retrieve a value from an index with index and range.
            let operation = BackendOperation::GetKey {
                source: index_source(index),
                range: backend_range(&range),
            };

            // 7. Return the result (an IDBRequest) of running asynchronously execute a request with this and operation.
            Ok(request_of(asynchronously_execute_a_remote_request(
                vm,
                IDBRequestSource::Index(*this),
                operation,
                key_conversion(vm, cx.realm()),
                None,
            )))
        })
    }

    // https://w3c.github.io/IndexedDB/#dom-idbindex-getall
    pub(crate) fn get_all<'w>(
        this: &Ref<Self>,
        cx: &mut BrandedCallContext<'w>,
        query_or_options: Option<world::Value<'w>>,
        count: Option<u32>,
    ) -> WebIdlResult<Ref<IDBRequest>> {
        let query_or_options = query_or_options.map(world::Value::raw);
        // 1. Return the result of creating a request to retrieve multiple items with the current Realm record, this,
        //    "value", queryOrOptions, and count if given. Rethrow any exceptions.
        create_a_request_to_retrieve_multiple_items(
            cx,
            IDBRequestSource::Index(*this),
            RecordKind::Value,
            query_or_options.unwrap_or(Value::UNDEFINED),
            count,
        )
        .map(request_of)
    }

    // https://w3c.github.io/IndexedDB/#dom-idbindex-getallkeys
    pub(crate) fn get_all_keys<'w>(
        this: &Ref<Self>,
        cx: &mut BrandedCallContext<'w>,
        query_or_options: Option<world::Value<'w>>,
        count: Option<u32>,
    ) -> WebIdlResult<Ref<IDBRequest>> {
        let query_or_options = query_or_options.map(world::Value::raw);
        // 1. Return the result of creating a request to retrieve multiple items with the current Realm record, this, "key",
        //    queryOrOptions, and count if given. Rethrow any exceptions.
        create_a_request_to_retrieve_multiple_items(
            cx,
            IDBRequestSource::Index(*this),
            RecordKind::Key,
            query_or_options.unwrap_or(Value::UNDEFINED),
            count,
        )
        .map(request_of)
    }

    // https://w3c.github.io/IndexedDB/#dom-idbindex-count
    pub(crate) fn count<'w>(
        this: &Ref<Self>,
        cx: &mut BrandedCallContext<'w>,
        query: Option<world::Value<'w>>,
    ) -> WebIdlResult<Ref<IDBRequest>> {
        let query = query.map(world::Value::raw);
        let vm = cx.vm();
        let realm = this.realm();
        with_call_context(vm, realm, |realm_cx| {
            // 1. Let transaction be this’s transaction.
            let transaction = this.transaction_object();

            // 2. Let index be this’s index.
            let index = this.index;

            // 3. If index or index’s object store has been deleted, throw an "InvalidStateError" DOMException.
            if index.is_deleted() || index.object_store().is_deleted() {
                return Err(invalid_state_error("Index or its object store has been deleted"));
            }

            // 4. If transaction’s state is not active, then throw a "TransactionInactiveError" DOMException.
            if !transaction.is_active() {
                return Err(transaction_inactive_error("Transaction is not active while counting"));
            }

            // 5. Let range be the result of converting a value to a key range with query. Rethrow any exceptions.
            let range = realm_cx.with_brand(|cx| convert_a_value_to_a_key_range(cx, query, false))?;

            // 6. Let operation be an algorithm to run count the records in a range with index and range.
            let operation = BackendOperation::Count {
                source: index_source(index),
                range: backend_range(&range),
            };

            // 7. Return the result (an IDBRequest) of running asynchronously execute a request with this and operation.
            Ok(request_of(asynchronously_execute_a_remote_request(
                vm,
                IDBRequestSource::Index(*this),
                operation,
                count_conversion(vm),
                None,
            )))
        })
    }

    // https://w3c.github.io/IndexedDB/#dom-idbindex-openkeycursor
    pub(crate) fn open_key_cursor<'w>(
        this: &Ref<Self>,
        cx: &mut BrandedCallContext<'w>,
        query: Option<world::Value<'w>>,
        direction: IDBCursorDirection,
    ) -> WebIdlResult<Ref<IDBRequest>> {
        let query = query.map(world::Value::raw);
        let vm = cx.vm();
        let realm = this.realm();
        with_call_context(vm, realm, |realm_cx| {
            // 1. Let transaction be this’s transaction.
            let transaction = this.transaction_object();

            // 2. Let index be this’s index.
            let index = this.index;

            // 3. If index or index’s object store has been deleted, throw an "InvalidStateError" DOMException.
            if index.is_deleted() || index.object_store().is_deleted() {
                return Err(invalid_state_error("Index or its object store has been deleted"));
            }

            // 4. If transaction’s state is not active, then throw a "TransactionInactiveError" DOMException.
            if !transaction.is_active() {
                return Err(transaction_inactive_error(
                    "Transaction is not active while opening key cursor",
                ));
            }

            // 5. Let range be the result of converting a value to a key range with query. Rethrow any exceptions.
            let range = realm_cx.with_brand(|cx| convert_a_value_to_a_key_range(cx, query, false))?;

            // 6. Let cursor be a new cursor with its source handle set to this, undefined position, direction set to direction, got value flag set to false, undefined key and value, range set to range, and key only flag set to true.
            let cursor = IDBCursor::create(
                vm,
                CursorSourceHandle::Index(*this),
                None,
                direction,
                false,
                None,
                None,
                range,
                true,
            );

            // 7. Let operation be an algorithm to run iterate a cursor with the current Realm record and cursor.
            let operation = BackendOperation::OpenCursor {
                cursor: cursor.remote_id(),
                source: index_source(index),
                range: backend_range(&range),
                direction: backend_direction(direction),
                key_only: cursor.key_only(),
            };
            let conversion = cursor_conversion(vm, cx.realm(), cursor);

            // 8. Let request be the result of running asynchronously execute a request with this and operation.
            let request = request_of(asynchronously_execute_a_remote_request(
                vm,
                IDBRequestSource::Index(*this),
                operation,
                conversion,
                None,
            ));

            // 9. Set cursor’s request to request.
            cursor.set_request(Some(request));

            // 10. Return request.
            Ok(request)
        })
    }

    // https://w3c.github.io/IndexedDB/#dom-idbindex-getallrecords
    pub(crate) fn get_all_records(
        this: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
        options: IDBGetAllOptions,
    ) -> WebIdlResult<Ref<IDBRequest>> {
        // 1. Return the result of creating a request to retrieve multiple items with the current Realm record, this,
        //    "record", and options. Rethrow any exceptions.
        create_a_request_to_retrieve_multiple_items_with_options(
            cx,
            IDBRequestSource::Index(*this),
            RecordKind::Record,
            &options,
        )
        .map(request_of)
    }
}
