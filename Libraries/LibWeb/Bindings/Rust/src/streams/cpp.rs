/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The cells of LibWeb's C++ code that streams hold: the algorithms that C++ sets a stream up with, and the read
//! requests that C++ reads a stream with, which are defined in Streams/ReadableStream.cpp.

use core::ffi::c_void;

use libjs_rust::api::{Gc, Trace, TypedArrayBase, TypedArrayKind, Value};

use crate::bindings::conversions::BufferSource;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::promise::{WebIdlPromise, promise_from_abi};
use crate::webidl::dom_exception::DOMExceptionFields;

unsafe extern "C" {
    /// Calls a GC::Function<GC::Ref<WebIDL::Promise>()>.
    fn web_streams_call_promise_algorithm(function: *mut c_void) -> *mut c_void;

    /// Calls a GC::Function<GC::Ref<WebIDL::Promise>(JS::Value)>.
    fn web_streams_call_promise_algorithm_with_argument(function: *mut c_void, argument: u64) -> *mut c_void;

    /// A new ByteBuffer with a copy of the bytes, which the chunk steps of a Streams::ReadRequest take over.
    fn web_streams_copy_bytes(bytes: ak::Span<'_, u8>) -> *mut c_void;

    /// Performs the chunk steps of a Streams::ReadRequest, given a ByteBuffer that it takes over, or null for a chunk
    /// that is not a Uint8Array object.
    fn web_streams_read_request_chunk_steps(read_request: *mut c_void, bytes: *mut c_void);

    /// Performs the close steps of a Streams::ReadRequest.
    fn web_streams_read_request_close_steps(read_request: *mut c_void);

    /// Performs the error steps of a Streams::ReadRequest.
    fn web_streams_read_request_error_steps(read_request: *mut c_void, error: StreamError);

    /// Calls a GC::Function<void(ByteBuffer)> with a copy of the bytes.
    fn web_streams_call_bytes_steps(function: *mut c_void, bytes: ak::Span<'_, u8>);

    /// Calls a GC::Function<void(Streams::StreamError)>.
    fn web_streams_call_failure_steps(function: *mut c_void, error: StreamError);

    /// Calls a GC::Function<void()>.
    fn web_streams_call_steps(function: *mut c_void);
}

/// A promise-returning algorithm with no arguments that C++ set a stream up with, a pullAlgorithm or a flushAlgorithm.
#[derive(Clone, Trace)]
pub(crate) struct CppPromiseAlgorithm(CppCell);

impl CppPromiseAlgorithm {
    pub(crate) fn from_lent(cell: &LentCppCell<cpp_class::PromiseAlgorithm>) -> Self {
        Self(CppCell::from_lent(cell))
    }

    pub(crate) fn call(&self) -> WebIdlPromise {
        // SAFETY: The cell is a live GC::Function<GC::Ref<WebIDL::Promise>()>, which returns a live promise.
        unsafe { promise_from_abi(web_streams_call_promise_algorithm(self.0.as_ptr())) }
    }
}

/// A promise-returning algorithm with an argument that C++ set a stream up with, a cancelAlgorithm or a
/// transformAlgorithm.
#[derive(Clone, Trace)]
pub(crate) struct CppPromiseAlgorithmWithArgument(CppCell);

impl CppPromiseAlgorithmWithArgument {
    pub(crate) fn from_lent(cell: &LentCppCell<cpp_class::PromiseAlgorithmWithArgument>) -> Self {
        Self(CppCell::from_lent(cell))
    }

    pub(crate) fn call(&self, argument: Value) -> WebIdlPromise {
        // SAFETY: The cell is a live GC::Function<GC::Ref<WebIDL::Promise>(JS::Value)>, which returns a live promise.
        unsafe {
            promise_from_abi(web_streams_call_promise_algorithm_with_argument(
                self.0.as_ptr(),
                argument.to_raw(),
            ))
        }
    }
}

/// A read request of LibWeb's C++ code, https://streams.spec.whatwg.org/#read-request
#[derive(Clone, Trace)]
pub(crate) struct CppReadRequest(CppCell);

impl CppReadRequest {
    pub(crate) fn from_lent(cell: &LentCppCell<cpp_class::ReadRequest>) -> Self {
        Self(CppCell::from_lent(cell))
    }

    pub(crate) fn chunk_steps(&self, chunk: Value) {
        let bytes = match uint8_array(chunk) {
            // SAFETY: Copying the bytes neither runs script nor allocates a cell.
            Some(array) => unsafe {
                BufferSource::TypedArray(array).with_bytes(|bytes| web_streams_copy_bytes(ak::Span::new(bytes)))
            },
            None => core::ptr::null_mut(),
        };
        // SAFETY: The cell is a live Streams::ReadRequest, and the bytes are a new ByteBuffer or null.
        unsafe { web_streams_read_request_chunk_steps(self.0.as_ptr(), bytes) };
    }

    pub(crate) fn close_steps(&self) {
        // SAFETY: The cell is a live Streams::ReadRequest.
        unsafe { web_streams_read_request_close_steps(self.0.as_ptr()) };
    }

    pub(crate) fn error_steps(&self, error: Value) {
        // SAFETY: The cell is a live Streams::ReadRequest.
        unsafe { web_streams_read_request_error_steps(self.0.as_ptr(), StreamError::of(error)) };
    }
}

/// Steps of LibWeb's C++ code that take a byte sequence.
#[derive(Clone, Trace)]
pub(crate) struct CppBytesSteps(CppCell);

impl CppBytesSteps {
    pub(crate) fn from_lent(cell: &LentCppCell<cpp_class::BytesSteps>) -> Self {
        Self(CppCell::from_lent(cell))
    }

    pub(crate) fn call(&self, bytes: &[u8]) {
        // SAFETY: The cell is a live GC::Function<void(ByteBuffer)>, which copies the bytes.
        unsafe { web_streams_call_bytes_steps(self.0.as_ptr(), ak::Span::new(bytes)) };
    }
}

/// The failureSteps of reading all bytes that LibWeb's C++ code gives, which take what C++ learns of the error.
#[derive(Clone, Trace)]
pub(crate) struct CppFailureSteps(CppCell);

impl CppFailureSteps {
    pub(crate) fn from_lent(cell: &LentCppCell<cpp_class::FailureSteps>) -> Self {
        Self(CppCell::from_lent(cell))
    }

    pub(crate) fn call(&self, error: Value) {
        // SAFETY: The cell is a live GC::Function<void(Streams::StreamError)>.
        unsafe { web_streams_call_failure_steps(self.0.as_ptr(), StreamError::of(error)) };
    }
}

/// What LibWeb's C++ code learns of the error that a stream errored with, a Streams::StreamError.
#[repr(u8)]
#[derive(Clone, Copy)]
enum StreamError {
    AbortError = 0,
    Other = 1,
}

impl StreamError {
    fn of(error: Value) -> Self {
        let is_abort_error = error.is_object()
            && DOMExceptionFields::of_if_dom_exception(error.as_object())
                .is_some_and(|fields| fields.name == "AbortError");
        if is_abort_error { Self::AbortError } else { Self::Other }
    }
}

/// The chunk, if it is a Uint8Array object.
fn uint8_array(chunk: Value) -> Option<Gc<TypedArrayBase>> {
    if !chunk.is_object() {
        return None;
    }
    chunk
        .as_object()
        .downcast::<TypedArrayBase>()
        .filter(|typed_array| typed_array.kind() == TypedArrayKind::Uint8Array)
}

/// Steps of LibWeb's C++ code that take nothing.
#[derive(Clone, Trace)]
pub(crate) struct CppSteps(CppCell);

impl CppSteps {
    pub(crate) fn from_lent(cell: &LentCppCell<cpp_class::Steps>) -> Self {
        Self(CppCell::from_lent(cell))
    }

    pub(crate) fn call(&self) {
        // SAFETY: The cell is a live GC::Function<void()>.
        unsafe { web_streams_call_steps(self.0.as_ptr()) };
    }
}
