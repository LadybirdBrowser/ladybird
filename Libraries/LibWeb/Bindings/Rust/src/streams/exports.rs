/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The C ABI through which the C++ class of Streams/ReadableStream.h sets streams up and reads them, for the
//! specifications that LibWeb implements in C++.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Value, Vm};

use crate::bindings::conversions::BufferSource;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, settings_object_of_realm};
use crate::bindings::interface::{InterfaceCell, Ref, allocate, cell_into_abi};
use crate::bindings::pending_exception::completed_normally;
use crate::bindings::promise::exception_value;
use crate::bindings::world::StoredPromise;
use crate::bindings::world::with_call_context;
use crate::bindings::wrapper::wrap_wrappable_in_realm;
use crate::bindings::{Exception, MustNotThrow};
use crate::streams::algorithms::{CancelAlgorithm, PullAlgorithm};
use crate::streams::cpp::{CppBytesSteps, CppFailureSteps, CppPromiseAlgorithm, CppReadRequest, CppSteps};
use crate::streams::readable_byte_stream_controller::readable_byte_stream_controller_enqueue_native_bytes;
use crate::streams::readable_stream::ReadableStreamReader;
use crate::streams::readable_stream::{ReadableStream, ReadableStreamState, is_readable_stream_locked};
use crate::streams::readable_stream_default_controller::readable_stream_default_controller_get_desired_size;
use crate::streams::readable_stream_default_reader::{ReadAllBytesSteps, ReadableStreamDefaultReader};
use crate::streams::readable_stream_generic_reader::ReadableStreamGenericReader;
use crate::streams::readable_stream_tee::readable_stream_tee;
use crate::streams::underlying_source::ReadableStreamController;

fn promise_into_abi(promise: StoredPromise) -> *mut c_void {
    promise.as_ptr().cast()
}

/// A new ReadableStream in the principal realm of the settings object.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_readable_stream_create(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
) -> *mut c_void {
    let realm = CppEnvironmentSettingsObject::from_lent(settings_object).realm();
    cell_into_abi(allocate(Vm::of_this_thread(), |_| ReadableStream::new(realm)))
}

/// The settings object of the realm of the stream, which is that of its principal realm in every wrapper world.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_readable_stream_settings_object(stream: &InterfaceCell) -> *mut c_void {
    settings_object_of_realm(Vm::of_this_thread(), stream.object::<ReadableStream>().realm()).as_ptr()
}

/// A new promise in the realm of the stream.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_readable_stream_create_promise(stream: &InterfaceCell) -> *mut c_void {
    let vm = Vm::of_this_thread();
    promise_into_abi(StoredPromise::create(vm, stream.object::<ReadableStream>().realm()))
}

/// Sets the stream up with byte reading support, https://streams.spec.whatwg.org/#readablestream-set-up-with-byte-reading-support,
/// given the pullAlgorithm that C++ gives, if any, and the steps that its cancelAlgorithm runs, if any.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_readable_stream_set_up_with_byte_reading_support(
    stream: &InterfaceCell,
    pull_algorithm: Option<&LentCppCell<cpp_class::PromiseAlgorithm>>,
    cancel_steps: Option<&LentCppCell<cpp_class::Steps>>,
    high_water_mark: f64,
) {
    let vm = Vm::of_this_thread();
    let (stream, pull_algorithm) = (
        stream.object::<ReadableStream>(),
        pull_algorithm.map(CppPromiseAlgorithm::from_lent),
    );
    let cancel_algorithm = cancel_steps.map_or(CancelAlgorithm::ReturnsResolvedUndefined, |steps| {
        CancelAlgorithm::RunSteps(CppSteps::from_lent(steps))
    });
    // NB: C++ sets a stream up in the realm that it created the stream in.
    with_call_context(vm, stream.realm(), |cx| {
        ReadableStream::set_up_with_byte_reading_support(
            stream,
            cx,
            PullAlgorithm::WithByteReadingSupport(pull_algorithm),
            cancel_algorithm,
            high_water_mark,
        );
    });
}

/// The [[state]] of the stream: 0 for "readable", 1 for "closed", and 2 for "errored".
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_readable_stream_state(stream: &InterfaceCell) -> u8 {
    let stream = stream.object::<ReadableStream>();
    match stream.state() {
        ReadableStreamState::Readable => 0,
        ReadableStreamState::Closed => 1,
        ReadableStreamState::Errored => 2,
    }
}

/// https://streams.spec.whatwg.org/#readablestream-locked
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_readable_stream_is_locked(stream: &InterfaceCell) -> bool {
    let stream = stream.object::<ReadableStream>();
    // A ReadableStream stream is locked if ! IsReadableStreamLocked(stream) returns true.
    is_readable_stream_locked(stream)
}

/// https://streams.spec.whatwg.org/#is-readable-stream-disturbed
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_readable_stream_is_disturbed(stream: &InterfaceCell) -> bool {
    let stream = stream.object::<ReadableStream>();
    // A ReadableStream stream is disturbed if stream.[[disturbed]] is true.
    stream.disturbed()
}

/// Whether the [[closeRequested]] of the stream's controller is true.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_readable_stream_close_requested(stream: &InterfaceCell) -> bool {
    let stream = stream.object::<ReadableStream>();
    match stream.controller() {
        Some(ReadableStreamController::ReadableStreamDefaultController(controller)) => controller.close_requested(),
        Some(ReadableStreamController::ReadableByteStreamController(controller)) => controller.close_requested(),
        None => false,
    }
}

/// Whether the stream's controller is a ReadableByteStreamController.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_readable_stream_is_readable_byte_stream(stream: &InterfaceCell) -> bool {
    let stream = stream.object::<ReadableStream>();
    matches!(
        stream.controller(),
        Some(ReadableStreamController::ReadableByteStreamController(_))
    )
}

/// The desired size to fill the stream's internal queue, written to `desired_size`, or false if it is null because the
/// stream is errored, https://streams.spec.whatwg.org/#readablestream-get-the-desired-size
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_readable_stream_desired_size(stream: &InterfaceCell, desired_size: &mut f64) -> bool {
    let stream = stream.object::<ReadableStream>();
    let Some(ReadableStreamController::ReadableStreamDefaultController(controller)) = stream.controller() else {
        panic!("only a ReadableStream with a ReadableStreamDefaultController has a desired size to read");
    };
    let Some(size) = readable_stream_default_controller_get_desired_size(controller) else {
        return false;
    };
    *desired_size = size;
    true
}

/// ReadableByteStreamControllerEnqueue on the controller of the stream, a ReadableByteStreamController, with a chunk of
/// the bytes, https://streams.spec.whatwg.org/#readable-byte-stream-controller-enqueue
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_readable_stream_enqueue_native_bytes(
    stream: &InterfaceCell,
    bytes: ak::Span<'_, u8>,
) -> bool {
    let vm = stream.vm();
    let stream = stream.object::<ReadableStream>();
    stream.with_context(vm, |cx| {
        let Some(ReadableStreamController::ReadableByteStreamController(controller)) = stream.controller() else {
            panic!("C++ enqueues bytes into a stream with a ReadableByteStreamController");
        };
        let result = readable_byte_stream_controller_enqueue_native_bytes(cx, controller, bytes.as_slice());
        completed_normally(cx, result)
    })
}

/// ReadableByteStreamControllerEnqueue on the controller of the stream, a ReadableByteStreamController, with a chunk of
/// the bytes, and if that throws, errors the stream with the exception and returns false.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_readable_stream_enqueue_native_bytes_or_error(
    stream: &InterfaceCell,
    bytes: ak::Span<'_, u8>,
) -> bool {
    let vm = stream.vm();
    let stream = stream.object::<ReadableStream>();
    stream.with_context(vm, |cx| {
        let Some(ReadableStreamController::ReadableByteStreamController(controller)) = stream.controller() else {
            panic!("C++ enqueues bytes into a stream with a ReadableByteStreamController");
        };
        let Err(exception) = readable_byte_stream_controller_enqueue_native_bytes(cx, controller, bytes.as_slice())
        else {
            return true;
        };
        let error = exception_value(vm, stream.realm(), exception);
        ReadableStream::error(stream, vm, error);
        false
    })
}

/// The byte length of the current BYOB request view of the stream, if it has one,
/// https://streams.spec.whatwg.org/#readablestream-current-byob-request-view
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_readable_stream_current_byob_request_view_byte_length(
    stream: &InterfaceCell,
    byte_length: &mut u64,
) -> bool {
    let vm = stream.vm();
    let stream = stream.object::<ReadableStream>();
    let Some(view) = ReadableStream::current_byob_request_view(stream, vm) else {
        return false;
    };
    *byte_length = BufferSource::from(view).extent().byte_length as u64;
    true
}

/// https://streams.spec.whatwg.org/#readablestream-pull-from-bytes
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_readable_stream_pull_from_bytes(stream: &InterfaceCell, bytes: ak::Span<'_, u8>) -> bool {
    let vm = stream.vm();
    let stream = stream.object::<ReadableStream>();
    let result = ReadableStream::pull_from_bytes(stream, vm, bytes.as_slice());
    stream.with_context(vm, |cx| completed_normally(cx, result))
}

/// Pulls from the bytes into the stream, https://streams.spec.whatwg.org/#readablestream-pull-from-bytes, and if that
/// throws, errors the stream with the exception if it is readable and returns false.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_readable_stream_pull_from_bytes_or_error_if_readable(
    stream: &InterfaceCell,
    bytes: ak::Span<'_, u8>,
) -> bool {
    let vm = stream.vm();
    let stream = stream.object::<ReadableStream>();
    let Err(exception) = ReadableStream::pull_from_bytes(stream, vm, bytes.as_slice()) else {
        return true;
    };
    let error = exception_value(vm, stream.realm(), exception);
    if stream.is_readable() {
        ReadableStream::error(stream, vm, error);
    }
    false
}

/// https://streams.spec.whatwg.org/#readablestream-close
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_readable_stream_close(stream: &InterfaceCell) {
    let vm = stream.vm();
    let stream = stream.object::<ReadableStream>();
    ReadableStream::close(stream, vm);
}

/// https://streams.spec.whatwg.org/#readablestream-error, with the wrapper in the realm of the stream of a DOMException,
/// a WebIDL::DOMException.
///
/// # Safety
///
/// `exception` must be the cell of a live DOMException.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_readable_stream_error_with_dom_exception(
    stream: &InterfaceCell,
    exception: NonNull<c_void>,
) {
    let vm = stream.vm();
    let stream = stream.object::<ReadableStream>();
    // SAFETY: Guaranteed by the caller.
    let error = unsafe { wrap_wrappable_in_realm(vm, stream.realm(), exception) };
    ReadableStream::error(stream, vm, Value::from_object(error));
}

/// https://streams.spec.whatwg.org/#readablestream-error, with a new TypeError in the realm of the stream, given a
/// message that the export takes over.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_readable_stream_error_with_type_error(stream: &InterfaceCell, message: usize) {
    let vm = stream.vm();
    let stream = stream.object::<ReadableStream>();
    // SAFETY: LibWeb hands over the string.
    let message = unsafe { Utf16String::from_raw_owned(message) };
    let error = exception_value(vm, stream.realm(), Exception::TypeError(message));
    ReadableStream::error(stream, vm, error);
}

/// To tee a ReadableStream stream, https://streams.spec.whatwg.org/#readablestream-tee, which sets the branches.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_readable_stream_tee(
    stream: &InterfaceCell,
    branch1: &mut *mut c_void,
    branch2: &mut *mut c_void,
) -> bool {
    let vm = stream.vm();
    let stream = stream.object::<ReadableStream>();
    stream.with_context(vm, |cx| {
        // To tee a ReadableStream stream, return ? ReadableStreamTee(stream, true).
        let result = readable_stream_tee(cx, stream, true).map(|(first, second)| {
            *branch1 = cell_into_abi(first);
            *branch2 = cell_into_abi(second);
        });
        completed_normally(cx, result)
    })
}

/// To get a reader for a ReadableStream, https://streams.spec.whatwg.org/#readablestream-get-a-reader, which sets the
/// reader.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_readable_stream_get_a_reader(stream: &InterfaceCell, reader: &mut *mut c_void) -> bool {
    let vm = stream.vm();
    let stream = stream.object::<ReadableStream>();
    let result = ReadableStream::get_a_reader(stream, vm).map(|new_reader| *reader = cell_into_abi(new_reader));
    stream.with_context(vm, |cx| completed_normally(cx, result))
}

/// The reader as a ReadableStreamReader.
fn default_reader(reader: Ref<ReadableStreamDefaultReader>) -> ReadableStreamReader {
    ReadableStreamReader::ReadableStreamDefaultReader(reader)
}

/// To read a chunk from a ReadableStreamDefaultReader, given a read request of C++,
/// https://streams.spec.whatwg.org/#readablestreamdefaultreader-read-a-chunk
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_readable_stream_default_reader_read_a_chunk(
    reader: &InterfaceCell,
    read_request: &LentCppCell<cpp_class::ReadRequest>,
) {
    let vm = reader.vm();
    let (reader, read_request) = (
        reader.object::<ReadableStreamDefaultReader>(),
        CppReadRequest::from_lent(read_request),
    );
    ReadableStreamDefaultReader::read_a_chunk(vm, reader, read_request);
}

/// To read all bytes from a ReadableStreamDefaultReader, given the successSteps and the failureSteps of C++,
/// https://streams.spec.whatwg.org/#readablestreamdefaultreader-read-all-bytes
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_readable_stream_default_reader_read_all_bytes(
    reader: &InterfaceCell,
    success_steps: &LentCppCell<cpp_class::BytesSteps>,
    failure_steps: &LentCppCell<cpp_class::FailureSteps>,
) {
    let vm = reader.vm();
    let (reader, success_steps, failure_steps) = (
        reader.object::<ReadableStreamDefaultReader>(),
        CppBytesSteps::from_lent(success_steps),
        CppFailureSteps::from_lent(failure_steps),
    );
    ReadableStreamDefaultReader::read_all_bytes(
        vm,
        reader,
        ReadAllBytesSteps::Cpp {
            success_steps,
            failure_steps,
        },
    );
}

/// The steps of the reader's read(), https://streams.spec.whatwg.org/#default-reader-read
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_readable_stream_default_reader_read(reader: &InterfaceCell) -> *mut c_void {
    let vm = reader.vm();
    let reader = reader.object::<ReadableStreamDefaultReader>();
    reader.generic().with_context(vm, |cx| {
        promise_into_abi(ReadableStreamDefaultReader::read_steps(&reader, cx).must())
    })
}

/// The steps of the reader's cancel() with undefined as the reason, https://streams.spec.whatwg.org/#generic-reader-cancel
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_readable_stream_default_reader_cancel(reader: &InterfaceCell) -> *mut c_void {
    let vm = reader.vm();
    let reader = reader.object::<ReadableStreamDefaultReader>();
    promise_into_abi(ReadableStreamGenericReader::cancel(
        vm,
        default_reader(reader),
        Some(Value::UNDEFINED),
    ))
}

/// The settings object of the realm of the reader's [[closedPromise]].
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_readable_stream_default_reader_closed_promise_settings_object(
    reader: &InterfaceCell,
) -> *mut c_void {
    let reader = reader.object::<ReadableStreamDefaultReader>();
    settings_object_of_realm(Vm::of_this_thread(), reader.generic().closed_promise_realm()).as_ptr()
}
