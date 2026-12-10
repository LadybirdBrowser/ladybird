/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! AuthenticatorResponse, https://w3c.github.io/webauthn/#authenticatorresponse

use libjs_rust::api::{ArrayBuffer, ArrayBufferShared, Gc, Object, Realm, Trace, Value, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::copy_of_bytes_of_buffer;
use crate::bindings::interface::Wrappable;
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::StoredValue;

/// A new ArrayBuffer of the realm that holds a copy of the bytes.
pub(crate) fn array_buffer_from_bytes(vm: &Vm, realm: Gc<Realm>, bytes: &[u8]) -> Gc<ArrayBuffer> {
    ArrayBuffer::create_from_bytes(vm, realm, bytes, ArrayBufferShared::No)
}

/// A copy of the bytes that the buffer holds now, which are none if script detached it.
pub(crate) fn bytes_of_array_buffer(buffer: &ArrayBuffer) -> Vec<u8> {
    copy_of_bytes_of_buffer(buffer, 0..buffer.byte_length()).unwrap_or_default()
}

/// The buffer as the objects of Web Authentication store it, once for every wrapper world.
pub(crate) fn stored_array_buffer(buffer: Gc<ArrayBuffer>) -> StoredValue {
    Value::from_object(buffer.upcast::<Object>()).into()
}

/// The buffer that `stored_array_buffer()` stored.
pub(crate) fn array_buffer_of(buffer: StoredValue) -> Gc<ArrayBuffer> {
    buffer
        .raw()
        .as_object()
        .downcast::<ArrayBuffer>()
        .expect("Web Authentication stores ArrayBuffer objects")
}

/// The buffer that a getter returns to script of the realm of the call.
pub(crate) fn array_buffer_for_world_of_call(
    cx: &BrandedCallContext<'_>,
    buffer: StoredValue,
) -> WebIdlResult<Gc<ArrayBuffer>> {
    // NB: Script of the world that created the buffer gets the buffer itself, and script of another world a copy of it
    //     in the realm of the call, as StoredValue::load() makes it, or an empty buffer if script detached it, which
    //     the realm then keeps as the copy, since the attributes are [SameObject].
    let loaded = cx.with_brand(|cx| buffer.load(cx).raw());
    if let Some(loaded) = loaded
        .is_object()
        .then(|| loaded.as_object().downcast::<ArrayBuffer>())
        .flatten()
    {
        return Ok(loaded);
    }
    let empty = ArrayBuffer::create(cx.vm(), cx.realm(), 0, ArrayBufferShared::No)?;
    cx.with_brand(|cx| buffer.keep_in_place_of_clone(cx, empty.upcast::<Object>()));
    Ok(empty)
}

#[derive(Trace)]
pub(crate) struct AuthenticatorResponse {
    // https://w3c.github.io/webauthn/#dom-authenticatorresponse-clientdatajson
    client_data_json: StoredValue,
}

impl Wrappable for AuthenticatorResponse {}

impl AuthenticatorResponse {
    pub(crate) fn new(client_data_json: Gc<ArrayBuffer>) -> Self {
        Self {
            client_data_json: stored_array_buffer(client_data_json),
        }
    }

    pub(crate) fn client_data_json_buffer(&self) -> Gc<ArrayBuffer> {
        array_buffer_of(self.client_data_json)
    }

    // https://w3c.github.io/webauthn/#dom-authenticatorresponse-clientdatajson
    pub(crate) fn client_data_json(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Gc<ArrayBuffer>> {
        array_buffer_for_world_of_call(cx, self.client_data_json)
    }
}
