/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;

use libjs_rust::api::{Gc, Realm, Trace};

use crate::bindings::cpp_cell::CppCell;
use crate::bindings::interface::{Ref, cell_from_abi};
use crate::streams::readable_stream::ReadableStream;

unsafe extern "C" {
    fn web_fetch_body_length(body: *mut c_void, out_length: *mut u64) -> bool;
    fn web_fetch_body_stream(body: *mut c_void) -> *mut c_void;
    fn web_fetch_body_has_source(body: *mut c_void) -> bool;
    fn web_fetch_body_create_proxy(realm: *mut c_void, body: *mut c_void) -> *mut c_void;
    fn web_fetch_body_clone(realm: *mut c_void, body: *mut c_void) -> *mut c_void;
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
    pub(crate) fn create_proxy(&self, realm: Gc<Realm>) -> Self {
        // SAFETY: The realm and the body are live, and LibWeb returns a live body.
        unsafe { Self::from_raw(web_fetch_body_create_proxy(realm.as_ptr().cast(), self.as_ptr())) }
    }

    /// https://fetch.spec.whatwg.org/#concept-body-clone
    pub(crate) fn clone_body(&self, realm: Gc<Realm>) -> Self {
        // SAFETY: The realm and the body are live, and LibWeb returns a live body.
        unsafe { Self::from_raw(web_fetch_body_clone(realm.as_ptr().cast(), self.as_ptr())) }
    }

    /// https://fetch.spec.whatwg.org/#concept-body-total-bytes
    pub(crate) fn length(&self) -> Option<u64> {
        let mut length = 0;
        // SAFETY: The body is live, and the length outlives the call.
        unsafe { web_fetch_body_length(self.as_ptr(), &raw mut length) }.then_some(length)
    }
}
