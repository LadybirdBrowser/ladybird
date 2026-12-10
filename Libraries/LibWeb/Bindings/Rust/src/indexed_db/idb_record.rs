/*
 * Copyright (c) 2025, stelar7 <dudedbz@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! IDBRecord, https://w3c.github.io/IndexedDB/#record-interface

use std::rc::Rc;

use libjs_rust::api::{Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::{self, BrandedCallContext, StoredValue, ToWorldValue};
use crate::indexed_db::internal::algorithms::convert_a_key_to_a_value;
use crate::indexed_db::internal::key::Key;

/// The bytes of a Web::HTML::StorageSerializationRecord, which records share.
pub(crate) type StorageSerializationRecord = Rc<[u8]>;

// https://w3c.github.io/IndexedDB/#record-snapshot
// https://w3c.github.io/IndexedDB/#record-interface
#[derive(Trace)]
pub(crate) struct IDBRecord {
    #[gc(untraced)]
    key: Rc<Key>,
    value: StoredValue,
    #[gc(untraced)]
    primary_key: Rc<Key>,
}

impl Wrappable for IDBRecord {}

impl IDBRecord {
    pub(crate) fn create(vm: &Vm, key: Rc<Key>, value: StoredValue, primary_key: Rc<Key>) -> Ref<IDBRecord> {
        allocate(vm, |_| IDBRecord {
            key,
            value,
            primary_key,
        })
    }

    pub(crate) fn key<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Value<'w>> {
        // The key getter steps are to return the result of converting a key to a
        // value with this's key.
        Ok(convert_a_key_to_a_value(cx, &self.key).to_world_value(cx))
    }

    pub(crate) fn primary_key<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Value<'w>> {
        // The primaryKey getter steps are to return the result of converting a key
        // to a value with this's primary key.
        Ok(convert_a_key_to_a_value(cx, &self.primary_key).to_world_value(cx))
    }

    // https://w3c.github.io/IndexedDB/#dom-idbrecord-value
    pub(crate) fn value<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Value<'w>> {
        // The value getter steps are to return this’s value.
        // NB: Script of another world than that of the value gets a structured clone of it in its own realm.
        Ok(self.value.load(cx))
    }
}
