/*
 * Copyright (c) 2024, stelar7 <dudedbz@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! IDBCursorWithValue, https://w3c.github.io/IndexedDB/#idbcursorwithvalue

use libjs_rust::api::Trace;

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Inherits, Wrappable};
use crate::bindings::world::{self, BrandedCallContext, StoredValue};
use crate::indexed_db::idb_cursor::IDBCursor;

// https://w3c.github.io/IndexedDB/#idbcursorwithvalue
#[derive(Trace)]
pub(crate) struct IDBCursorWithValue {
    cursor: IDBCursor,
}

impl Inherits<IDBCursor> for IDBCursorWithValue {
    fn parent(&self) -> &IDBCursor {
        &self.cursor
    }
}

impl Wrappable for IDBCursorWithValue {}

impl IDBCursorWithValue {
    pub(crate) fn new(cursor: IDBCursor) -> Self {
        Self { cursor }
    }

    // https://w3c.github.io/IndexedDB/#dom-idbcursorwithvalue-value
    pub(crate) fn value<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Value<'w>> {
        // The value getter steps are to return this’s current value.
        // NB: The value is of the realm of the call that iterated the cursor, so script of another world gets its own
        //     view of it.
        Ok(self.cursor.current_value().unwrap_or(StoredValue::UNDEFINED).load(cx))
    }
}
