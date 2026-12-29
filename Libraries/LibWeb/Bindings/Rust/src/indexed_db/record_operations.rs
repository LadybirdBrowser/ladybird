/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The operations that read the records of an object store or an index, which IDBObjectStore and IDBIndex both have.
//! The steps quoted here are those of an object store. Those of an index are the same with an index in its place,
//! except where they are quoted as well.

use libjs_rust::api::{Gc, Realm, Value, Vm};
use libwebcommon_rust::indexed_db::backend::Operation as BackendOperation;
use libwebcommon_rust::indexed_db::backend::cursor::Source;
use libwebcommon_rust::indexed_db::key_range::KeyRange;

use crate::bindings::Exception;
use crate::bindings::WebIdlResult;
use crate::bindings::interface::Ref;
use crate::bindings::world::{self, BrandedCallContext, with_call_context};
use crate::indexed_db::idb_cursor::{CursorSourceHandle, IDBCursor, IDBCursorDirection};
use crate::indexed_db::idb_key_range::IDBKeyRange;
use crate::indexed_db::idb_object_store::request_of;
use crate::indexed_db::idb_request::IDBRequest;
use crate::indexed_db::idb_transaction::IDBTransaction;
use crate::indexed_db::internal::algorithms::{
    RecordSource, asynchronously_execute_a_remote_request, convert_a_value_to_a_key_range,
};
use crate::indexed_db::internal::function::Conversion;
use crate::indexed_db::remote_ops::{
    backend_direction, backend_range, count_conversion, cursor_conversion, key_conversion, value_conversion,
};

impl CursorSourceHandle {
    pub(crate) fn realm(self) -> Gc<Realm> {
        match self {
            Self::ObjectStore(object_store) => object_store.realm(),
            Self::Index(index) => index.realm(),
        }
    }

    pub(crate) fn transaction(self) -> Ref<IDBTransaction> {
        match self {
            Self::ObjectStore(object_store) => object_store.transaction_object(),
            Self::Index(index) => index.transaction_object(),
        }
    }

    pub(crate) fn source(self) -> RecordSource {
        match self {
            Self::ObjectStore(object_store) => RecordSource::ObjectStore(object_store.store()),
            Self::Index(index) => RecordSource::Index(index.index()),
        }
    }

    /// Throws if the source has been deleted or the transaction is not active. The message says that this was while
    /// `action`.
    pub(crate) fn check_that_records_can_be_read(self, action: &str) -> WebIdlResult<()> {
        // 3. If store has been deleted, throw an "InvalidStateError" DOMException.
        // 3. If index or index’s object store has been deleted, throw an "InvalidStateError" DOMException.
        if self.source().is_deleted() {
            return Err(Exception::dom(
                "InvalidStateError",
                match self {
                    Self::ObjectStore(_) => "Object store has been deleted",
                    Self::Index(_) => "Index or its object store has been deleted",
                },
            ));
        }

        // 4. If transaction’s state is not active, then throw a "TransactionInactiveError" DOMException.
        if !self.transaction().is_active() {
            return Err(Exception::dom(
                "TransactionInactiveError",
                &format!("Transaction is not active while {action}"),
            ));
        }
        Ok(())
    }

    fn range_of_records(
        self,
        vm: &Vm,
        query: Option<Value>,
        null_disallowed: bool,
        action: &str,
    ) -> WebIdlResult<Ref<IDBKeyRange>> {
        // 1. Let transaction be this's transaction.
        // 2. Let store be this's object store.
        self.check_that_records_can_be_read(action)?;

        // 5. Let range be the result of converting a value to a key range with query. Rethrow any exceptions.
        with_call_context(vm, self.realm(), |cx| {
            convert_a_value_to_a_key_range(cx, query, null_disallowed)
        })
    }

    fn request_records(
        self,
        vm: &Vm,
        range: Ref<IDBKeyRange>,
        operation: impl FnOnce(Source, KeyRange) -> BackendOperation,
        conversion: Conversion,
    ) -> WebIdlResult<Ref<IDBRequest>> {
        // 7. Return the result (an IDBRequest) of running asynchronously execute a request with this and operation.
        let operation = operation(self.source().backend_source(), backend_range(&range));
        asynchronously_execute_a_remote_request(vm, self.into(), operation, conversion, None).map(request_of)
    }

    // https://w3c.github.io/IndexedDB/#dom-idbobjectstore-count
    // https://w3c.github.io/IndexedDB/#dom-idbindex-count
    pub(crate) fn count<'w>(
        self,
        cx: &BrandedCallContext<'w>,
        query: Option<world::Value<'w>>,
    ) -> WebIdlResult<Ref<IDBRequest>> {
        let vm = cx.vm();
        let range = self.range_of_records(vm, query.map(world::Value::raw), false, "counting")?;

        // 6. Let operation be an algorithm to run count the records in a range with store and range.
        let operation = |source, range| BackendOperation::Count { source, range };
        self.request_records(vm, range, operation, count_conversion(vm))
    }

    // https://w3c.github.io/IndexedDB/#dom-idbobjectstore-get
    // https://w3c.github.io/IndexedDB/#dom-idbindex-get
    pub(crate) fn get<'w>(self, cx: &BrandedCallContext<'w>, query: world::Value<'w>) -> WebIdlResult<Ref<IDBRequest>> {
        let vm = cx.vm();
        let range = self.range_of_records(vm, Some(query.raw()), true, "getting")?;

        // 6. Let operation be an algorithm to run retrieve a value from an object store with the current Realm record, store, and range.
        // 6. Let operation be an algorithm to run retrieve a referenced value from an index with the current Realm record, index, and range.
        let operation = |source, range| BackendOperation::Get { source, range };
        let conversion = value_conversion(vm, cx.realm(), self.source().object_store());
        self.request_records(vm, range, operation, conversion)
    }

    // https://w3c.github.io/IndexedDB/#dom-idbobjectstore-getkey
    // https://w3c.github.io/IndexedDB/#dom-idbindex-getkey
    pub(crate) fn get_key<'w>(
        self,
        cx: &BrandedCallContext<'w>,
        query: world::Value<'w>,
    ) -> WebIdlResult<Ref<IDBRequest>> {
        let vm = cx.vm();
        let range = self.range_of_records(vm, Some(query.raw()), true, "getting key")?;

        // 6. Let operation be an algorithm to run retrieve a key from an object store with store and range.
        // 6. Let operation be an algorithm to run retrieve a value from an index with index and range.
        let operation = |source, range| BackendOperation::GetKey { source, range };
        self.request_records(vm, range, operation, key_conversion(vm, cx.realm()))
    }

    // https://w3c.github.io/IndexedDB/#dom-idbobjectstore-opencursor
    // https://w3c.github.io/IndexedDB/#dom-idbobjectstore-openkeycursor
    // https://w3c.github.io/IndexedDB/#dom-idbindex-opencursor
    // https://w3c.github.io/IndexedDB/#dom-idbindex-openkeycursor
    pub(crate) fn open_cursor<'w>(
        self,
        cx: &BrandedCallContext<'w>,
        query: Option<world::Value<'w>>,
        direction: IDBCursorDirection,
        key_only: bool,
    ) -> WebIdlResult<Ref<IDBRequest>> {
        let vm = cx.vm();
        let action = if key_only {
            "opening key cursor"
        } else {
            "opening cursor"
        };
        let range = self.range_of_records(vm, query.map(world::Value::raw), false, action)?;

        // 6. Let cursor be a new cursor with its source handle set to this, undefined position, direction set to direction,
        //    got value flag set to false, undefined key and value, range set to range, and key only flag set to false.
        // NB: openKeyCursor() sets the key only flag to true.
        let cursor = IDBCursor::create(vm, self, None, direction, false, None, None, range, key_only);

        // 7. Let operation be an algorithm to run iterate a cursor with the current Realm record and cursor.
        let operation = |source, range| BackendOperation::OpenCursor {
            cursor: cursor.remote_id(),
            source,
            range,
            direction: backend_direction(direction),
            key_only,
        };

        // 8. Let request be the result of running asynchronously execute a request with this and operation.
        let request = self.request_records(vm, range, operation, cursor_conversion(vm, cx.realm(), cursor))?;

        // 9. Set cursor’s request to request.
        cursor.set_request(Some(request));

        // 10. Return request.
        Ok(request)
    }
}
