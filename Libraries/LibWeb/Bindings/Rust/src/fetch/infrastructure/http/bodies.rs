/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;

use libjs_rust::api::{Gc, Realm, Trace, Vm};

use crate::bindings::CallContext;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::environment_settings_object::settings_object_of_realm;
use crate::bindings::interface::{Ref, cell_from_abi, cell_into_abi};
use crate::streams::algorithms::FlushAlgorithm;
use crate::streams::readable_stream::ReadableStream;
use crate::streams::transform_stream::TransformStream;

unsafe extern "C" {
    fn web_fetch_body_length(body: *mut c_void, out_length: *mut u64) -> bool;
    fn web_fetch_body_stream(body: *mut c_void) -> *mut c_void;
    fn web_fetch_body_has_source(body: *mut c_void) -> bool;
    fn web_fetch_body_create_with_stream(body: *mut c_void, stream: *mut c_void) -> *mut c_void;
    fn web_fetch_body_clone(settings_object: *mut c_void, body: *mut c_void) -> *mut c_void;
}

/// https://fetch.spec.whatwg.org/#concept-body
#[derive(Clone, Trace)]
pub(crate) struct CppBody(CppCell);

impl CppBody {
    /// # Safety
    ///
    /// `body` must be a live body.
    pub(crate) unsafe fn from_raw(body: *mut c_void) -> Self {
        // SAFETY: The caller passes a live body.
        Self(unsafe { CppCell::from_raw(body) })
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    /// https://fetch.spec.whatwg.org/#concept-body-stream
    pub(crate) fn stream(&self) -> Ref<ReadableStream> {
        // SAFETY: The body is live, and LibWeb returns its live stream.
        unsafe { cell_from_abi(web_fetch_body_stream(self.as_ptr())) }
    }

    /// https://fetch.spec.whatwg.org/#concept-body-source
    pub(crate) fn has_source(&self) -> bool {
        // SAFETY: The body is live.
        unsafe { web_fetch_body_has_source(self.as_ptr()) }
    }

    /// A new body whose stream is a proxy of the stream of this body, https://streams.spec.whatwg.org/#readablestream-create-a-proxy
    /// NB: The proxy keeps the source and the length of this body, so that it can still be transmitted and recreated
    ///     like this body.
    pub(crate) fn create_proxy(&self, vm: &Vm, realm: Gc<Realm>) -> Self {
        // 1. Let identityTransform be the result of creating an identity TransformStream.
        let identity_transform =
            TransformStream::create_identity(&CallContext::new(vm, realm), FlushAlgorithm::ReturnsResolvedUndefined);

        // 2. Return the result of stream piped through identityTransform.
        let stream = ReadableStream::piped_through(self.stream(), vm, identity_transform, false, false, false, None);
        // SAFETY: The body and the stream are live, and LibWeb returns a live body.
        unsafe { Self::from_raw(web_fetch_body_create_with_stream(self.as_ptr(), cell_into_abi(stream))) }
    }

    /// https://fetch.spec.whatwg.org/#concept-body-clone
    pub(crate) fn clone_body(&self, realm: Gc<Realm>) -> Self {
        let settings_object = settings_object_of_realm(Vm::of_this_thread(), realm);
        // SAFETY: The settings object and the body are live, and LibWeb returns a live body.
        unsafe { Self::from_raw(web_fetch_body_clone(settings_object.as_ptr(), self.as_ptr())) }
    }

    /// https://fetch.spec.whatwg.org/#concept-body-total-bytes
    pub(crate) fn length(&self) -> Option<u64> {
        let mut length = 0;
        // SAFETY: The body is live, and the length outlives the call.
        unsafe { web_fetch_body_length(self.as_ptr(), &raw mut length) }.then_some(length)
    }
}
