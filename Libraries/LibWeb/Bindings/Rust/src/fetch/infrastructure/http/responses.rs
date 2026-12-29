/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Responses, https://fetch.spec.whatwg.org/#responses

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;

use crate::fetch::infrastructure::http::response_view::CppResponseView;

unsafe extern "C" {
    fn web_fetch_response_record_clone(response: *mut c_void) -> *mut c_void;
    fn web_fetch_response_record_clone_record(response: *mut c_void) -> *mut c_void;
    fn web_fetch_response_record_create_network_error(message: usize) -> *mut c_void;
    fn web_fetch_response_record_set_unsafe_body(response: *mut c_void, bytes: *const ImmutableBytes);
    fn web_fetch_immutable_bytes(immutable_bytes: &ImmutableBytes, out_bytes: *mut ak::Span<'_, u8>);
    fn web_fetch_immutable_bytes_create(immutable_bytes: &ImmutableBytes) -> NonNull<ImmutableBytes>;
    fn web_fetch_immutable_bytes_destroy(immutable_bytes: NonNull<ImmutableBytes>);
    fn web_fetch_response_record_is_network_error(response: *mut c_void) -> bool;
    fn web_fetch_response_record_ref(response: *mut c_void);
    fn web_fetch_response_record_unref(response: *mut c_void);
}

#[repr(C)]
pub struct ImmutableBytes {
    _opaque: [u8; 0],
}

impl ImmutableBytes {
    pub(crate) fn as_slice(&self) -> &[u8] {
        let mut bytes = ak::Span::new(&[]);
        // SAFETY: LibWeb lends the bytes for as long as this is live.
        unsafe { web_fetch_immutable_bytes(self, &raw mut bytes) };
        bytes.as_slice()
    }
}

/// A Core::ImmutableBytes, which shares its storage with those it was copied from.
pub(crate) struct CppImmutableBytes(NonNull<ImmutableBytes>);

impl CppImmutableBytes {
    pub(crate) fn from_lent(bytes: &ImmutableBytes) -> Self {
        // SAFETY: The bytes are live, and LibWeb hands over the copy.
        Self(unsafe { web_fetch_immutable_bytes_create(bytes) })
    }
}

impl core::ops::Deref for CppImmutableBytes {
    type Target = ImmutableBytes;

    fn deref(&self) -> &ImmutableBytes {
        // SAFETY: This owns the bytes.
        unsafe { self.0.as_ref() }
    }
}

impl Clone for CppImmutableBytes {
    fn clone(&self) -> Self {
        Self::from_lent(self)
    }
}

impl Drop for CppImmutableBytes {
    fn drop(&mut self) {
        // SAFETY: This owns the bytes.
        unsafe { web_fetch_immutable_bytes_destroy(self.0) };
    }
}

/// Null, failure, or a byte sequence, which a fetch passes processResponseConsumeBody.
#[derive(Clone, Copy)]
pub(crate) enum BodyBytes<'a> {
    Null,
    Failure,
    ByteSequence(&'a ImmutableBytes),
}

impl<'a> BodyBytes<'a> {
    pub(crate) fn byte_sequence(self) -> Option<&'a [u8]> {
        match self {
            Self::ByteSequence(bytes) => Some(bytes.as_slice()),
            Self::Null | Self::Failure => None,
        }
    }
}

/// A reference to a response, https://fetch.spec.whatwg.org/#concept-response
pub(crate) struct CppResponse(NonNull<c_void>);

impl CppResponse {
    /// # Safety
    ///
    /// `response` must be a response that LibWeb hands over a reference to.
    unsafe fn adopt(response: *mut c_void) -> Self {
        Self(NonNull::new(response).expect("LibWeb hands over a response"))
    }

    /// https://fetch.spec.whatwg.org/#concept-response-clone
    pub(crate) fn clone_of(response: &CppResponseView) -> Self {
        // SAFETY: The view is live, and LibWeb hands over a reference to the clone.
        unsafe { Self::adopt(web_fetch_response_record_clone(response.as_ptr())) }
    }

    /// https://fetch.spec.whatwg.org/#concept-response-clone
    /// NB: The body is one that holds its bytes, which the clone shares.
    pub(crate) fn clone_response(&self) -> Self {
        // SAFETY: This holds a reference to the response, and LibWeb hands over a reference to the clone.
        unsafe { Self::adopt(web_fetch_response_record_clone_record(self.as_ptr())) }
    }

    /// https://fetch.spec.whatwg.org/#concept-network-error
    pub(crate) fn network_error(message: &str) -> Self {
        // SAFETY: The message is lent for the call, and LibWeb hands over a reference to the network error.
        unsafe {
            Self::adopt(web_fetch_response_record_create_network_error(
                Utf16String::from_utf8(message).raw_identity(),
            ))
        }
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    /// https://fetch.spec.whatwg.org/#byte-sequence-as-a-body
    pub(crate) fn set_unsafe_body(&self, bytes: &ImmutableBytes) {
        // SAFETY: This holds a reference to the response, and the bytes are lent for the call.
        unsafe { web_fetch_response_record_set_unsafe_body(self.as_ptr(), bytes) };
    }

    /// https://fetch.spec.whatwg.org/#concept-network-error
    pub(crate) fn is_network_error(&self) -> bool {
        // SAFETY: This holds a reference to the response.
        unsafe { web_fetch_response_record_is_network_error(self.as_ptr()) }
    }
}

impl Clone for CppResponse {
    fn clone(&self) -> Self {
        // SAFETY: This holds a reference to the response, so it is live.
        unsafe { web_fetch_response_record_ref(self.as_ptr()) };
        Self(self.0)
    }
}

impl Drop for CppResponse {
    fn drop(&mut self) {
        // SAFETY: This holds a reference to the response, which it lets go of.
        unsafe { web_fetch_response_record_unref(self.as_ptr()) };
    }
}
