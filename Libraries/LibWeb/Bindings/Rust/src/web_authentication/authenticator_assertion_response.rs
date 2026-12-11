/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! AuthenticatorAssertionResponse, https://w3c.github.io/webauthn/#authenticatorassertionresponse

use libjs_rust::api::{ArrayBuffer, Gc, Trace};

use super::authenticator_response::AuthenticatorResponse;
use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Inherits, Wrappable};
use crate::bindings::world::BrandedCallContext;
use crate::webidl::world_bytes::{WorldBytes, WorldBytesRef};

#[derive(Trace)]
pub(crate) struct AuthenticatorAssertionResponse {
    authenticator_response: AuthenticatorResponse,
    // https://w3c.github.io/webauthn/#dom-authenticatorassertionresponse-authenticatordata
    authenticator_data: WorldBytesRef,
    // https://w3c.github.io/webauthn/#dom-authenticatorassertionresponse-signature
    signature: WorldBytesRef,
    // https://w3c.github.io/webauthn/#dom-authenticatorassertionresponse-userhandle
    user_handle: Option<WorldBytesRef>,
}

impl Wrappable for AuthenticatorAssertionResponse {}

impl Inherits<AuthenticatorResponse> for AuthenticatorAssertionResponse {
    fn parent(&self) -> &AuthenticatorResponse {
        &self.authenticator_response
    }
}

impl AuthenticatorAssertionResponse {
    pub(crate) fn new(
        client_data_json: WorldBytesRef,
        authenticator_data: WorldBytesRef,
        signature: WorldBytesRef,
        user_handle: Option<WorldBytesRef>,
    ) -> Self {
        Self {
            authenticator_response: AuthenticatorResponse::new(client_data_json),
            authenticator_data,
            signature,
            user_handle,
        }
    }

    pub(crate) fn authenticator_data_bytes(&self) -> WorldBytesRef {
        self.authenticator_data
    }

    pub(crate) fn signature_bytes(&self) -> WorldBytesRef {
        self.signature
    }

    pub(crate) fn user_handle_bytes(&self) -> Option<WorldBytesRef> {
        self.user_handle
    }

    // https://w3c.github.io/webauthn/#dom-authenticatorassertionresponse-authenticatordata
    pub(crate) fn authenticator_data(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Gc<ArrayBuffer>> {
        Ok(WorldBytes::array_buffer(self.authenticator_data, cx))
    }

    // https://w3c.github.io/webauthn/#dom-authenticatorassertionresponse-signature
    pub(crate) fn signature(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Gc<ArrayBuffer>> {
        Ok(WorldBytes::array_buffer(self.signature, cx))
    }

    // https://w3c.github.io/webauthn/#dom-authenticatorassertionresponse-userhandle
    pub(crate) fn user_handle(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<Gc<ArrayBuffer>>> {
        Ok(self
            .user_handle
            .map(|user_handle| WorldBytes::array_buffer(user_handle, cx)))
    }
}
