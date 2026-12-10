/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! AuthenticatorAssertionResponse, https://w3c.github.io/webauthn/#authenticatorassertionresponse

use libjs_rust::api::{ArrayBuffer, Gc, Trace};

use super::authenticator_response::{
    AuthenticatorResponse, array_buffer_for_world_of_call, array_buffer_of, stored_array_buffer,
};
use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Inherits, Wrappable};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::StoredValue;

#[derive(Trace)]
pub(crate) struct AuthenticatorAssertionResponse {
    authenticator_response: AuthenticatorResponse,
    // https://w3c.github.io/webauthn/#dom-authenticatorassertionresponse-authenticatordata
    authenticator_data: StoredValue,
    // https://w3c.github.io/webauthn/#dom-authenticatorassertionresponse-signature
    signature: StoredValue,
    // https://w3c.github.io/webauthn/#dom-authenticatorassertionresponse-userhandle
    user_handle: Option<StoredValue>,
}

impl Wrappable for AuthenticatorAssertionResponse {}

impl Inherits<AuthenticatorResponse> for AuthenticatorAssertionResponse {
    fn parent(&self) -> &AuthenticatorResponse {
        &self.authenticator_response
    }
}

impl AuthenticatorAssertionResponse {
    pub(crate) fn new(
        client_data_json: Gc<ArrayBuffer>,
        authenticator_data: Gc<ArrayBuffer>,
        signature: Gc<ArrayBuffer>,
        user_handle: Option<Gc<ArrayBuffer>>,
    ) -> Self {
        Self {
            authenticator_response: AuthenticatorResponse::new(client_data_json),
            authenticator_data: stored_array_buffer(authenticator_data),
            signature: stored_array_buffer(signature),
            user_handle: user_handle.map(stored_array_buffer),
        }
    }

    pub(crate) fn authenticator_data_buffer(&self) -> Gc<ArrayBuffer> {
        array_buffer_of(self.authenticator_data)
    }

    pub(crate) fn signature_buffer(&self) -> Gc<ArrayBuffer> {
        array_buffer_of(self.signature)
    }

    pub(crate) fn user_handle_buffer(&self) -> Option<Gc<ArrayBuffer>> {
        self.user_handle.map(array_buffer_of)
    }

    // https://w3c.github.io/webauthn/#dom-authenticatorassertionresponse-authenticatordata
    pub(crate) fn authenticator_data(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Gc<ArrayBuffer>> {
        array_buffer_for_world_of_call(cx, self.authenticator_data)
    }

    // https://w3c.github.io/webauthn/#dom-authenticatorassertionresponse-signature
    pub(crate) fn signature(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Gc<ArrayBuffer>> {
        array_buffer_for_world_of_call(cx, self.signature)
    }

    // https://w3c.github.io/webauthn/#dom-authenticatorassertionresponse-userhandle
    pub(crate) fn user_handle(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<Gc<ArrayBuffer>>> {
        self.user_handle
            .map(|user_handle| array_buffer_for_world_of_call(cx, user_handle))
            .transpose()
    }
}
