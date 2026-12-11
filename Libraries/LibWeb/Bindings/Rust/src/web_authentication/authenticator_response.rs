/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! AuthenticatorResponse, https://w3c.github.io/webauthn/#authenticatorresponse

use libjs_rust::api::{ArrayBuffer, ArrayBufferShared, Gc, Realm, Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::interface::Wrappable;
use crate::bindings::world::BrandedCallContext;
use crate::webidl::world_bytes::{WorldBytes, WorldBytesRef};

/// A new ArrayBuffer of the realm that holds a copy of the bytes.
pub(crate) fn array_buffer_from_bytes(vm: &Vm, realm: Gc<Realm>, bytes: &[u8]) -> Gc<ArrayBuffer> {
    ArrayBuffer::create_from_bytes(vm, realm, bytes, ArrayBufferShared::No)
}

#[derive(Trace)]
pub(crate) struct AuthenticatorResponse {
    // https://w3c.github.io/webauthn/#dom-authenticatorresponse-clientdatajson
    client_data_json: WorldBytesRef,
}

impl Wrappable for AuthenticatorResponse {}

impl AuthenticatorResponse {
    pub(crate) fn new(client_data_json: WorldBytesRef) -> Self {
        Self { client_data_json }
    }

    pub(crate) fn client_data_json_bytes(&self) -> WorldBytesRef {
        self.client_data_json
    }

    // https://w3c.github.io/webauthn/#dom-authenticatorresponse-clientdatajson
    pub(crate) fn client_data_json(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Gc<ArrayBuffer>> {
        Ok(WorldBytes::array_buffer(self.client_data_json, cx))
    }
}
