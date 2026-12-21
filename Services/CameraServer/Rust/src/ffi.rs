/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The C ABI of the camera streams, for the C++ of Services/CameraServer. Every pointer that C++ passes is one that these
// functions handed out and C++ has not given back.

#![allow(unsafe_code)]
#![allow(clippy::missing_safety_doc)]

use crate::conversion::{PixelFormat, RawFrame, prepare_frame_conversion};
use crate::input::{CaptureFailure, FrameInput};
use crate::rust_panic::abort_on_panic;
use crate::session::{CaptureSession, SessionClient, StreamRequest};
use ak::time::MonotonicTime;
use libcore_rust::core_event_loop::CoreEventLoop;
use libipc_rust::transport_handle_ffi::{FfiTransportHandle, transport_from_ffi};
use libmedia_rust::gfx::Size;
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::Arc;

// What C++ hears from a session, with a context that the session destroys when it no longer calls it.
#[repr(C)]
pub struct FfiCaptureSessionCallbacks {
    pub context: *mut c_void,
    pub ready: unsafe extern "C" fn(context: *mut c_void, width: u32, height: u32, frame_rate: u32),
    pub ended: unsafe extern "C" fn(context: *mut c_void, failure: CaptureFailure),
    pub destroy: unsafe extern "C" fn(context: *mut c_void),
}

struct CppSessionClient {
    callbacks: FfiCaptureSessionCallbacks,
}

impl SessionClient for CppSessionClient {
    fn ready(&self, picture_size: Size<u32>, frame_rate: u32) {
        let callbacks = &self.callbacks;
        // SAFETY: The context lives until destroy() is called.
        unsafe {
            (callbacks.ready)(
                callbacks.context,
                picture_size.width(),
                picture_size.height(),
                frame_rate,
            );
        }
    }

    fn ended(&self, failure: CaptureFailure) {
        let callbacks = &self.callbacks;
        // SAFETY: The context lives until destroy() is called.
        unsafe { (callbacks.ended)(callbacks.context, failure) };
    }
}

impl Drop for CppSessionClient {
    fn drop(&mut self) {
        // SAFETY: C++ handed over the context, which only this destroys.
        unsafe { (self.callbacks.destroy)(self.callbacks.context) };
    }
}

// A frame that the backend lends for the call.
#[repr(C)]
pub struct FfiRawFrame<'a> {
    pub format: PixelFormat,
    pub width: u32,
    pub height: u32,
    pub data: ak::Span<'a, u8>,
    pub bytes_per_row: usize,
    pub captured_at_nanoseconds: i64,
}

// The session lives on the current thread's event loop, which every call but those on its input must come from.
#[unsafe(no_mangle)]
pub extern "C" fn camera_server_capture_session_create(
    width: u32,
    height: u32,
    frame_rate: u32,
    callbacks: FfiCaptureSessionCallbacks,
) -> *const CaptureSession {
    abort_on_panic(|| {
        let request = StreamRequest {
            width,
            height,
            frame_rate,
        };
        let client = Rc::new(CppSessionClient { callbacks });
        Rc::into_raw(CaptureSession::create(CoreEventLoop::current(), request, client))
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn camera_server_capture_session_destroy(session: *const CaptureSession) {
    abort_on_panic(|| {
        // SAFETY: The caller gives up the reference that create() handed out.
        drop(unsafe { Rc::from_raw(session) });
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn camera_server_capture_session_close(session: &CaptureSession) {
    abort_on_panic(|| session.close());
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn camera_server_capture_session_attach_reader(
    session: &CaptureSession,
    reader: FfiTransportHandle,
) {
    abort_on_panic(|| {
        // SAFETY: C++ hands over the handle and lends its bytes and attachments for the call.
        match unsafe { transport_from_ffi(reader) } {
            Ok(transport) => session.attach_reader(transport),
            Err(error) => {
                ak::warnln!("CameraServer: Unable to connect a picture reader: {error}");
                session.detach_reader();
            }
        }
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn camera_server_capture_session_detach_reader(session: &CaptureSession) {
    abort_on_panic(|| session.detach_reader());
}

// The input may be called from any thread, and outlives the session until it is released.
#[unsafe(no_mangle)]
pub extern "C" fn camera_server_capture_session_input(session: &CaptureSession) -> *const FrameInput {
    abort_on_panic(|| Arc::into_raw(session.input()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn camera_server_frame_input_release(input: *const FrameInput) {
    abort_on_panic(|| {
        // SAFETY: The caller gives up the reference that camera_server_capture_session_input() handed out.
        drop(unsafe { Arc::from_raw(input) });
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn camera_server_frame_input_format_decided(
    input: &FrameInput,
    width: u32,
    height: u32,
    frame_rate: u32,
) {
    abort_on_panic(|| input.format_decided(width, height, frame_rate));
}

#[unsafe(no_mangle)]
pub extern "C" fn camera_server_frame_input_frame_arrived(input: &FrameInput, frame: FfiRawFrame<'_>) {
    abort_on_panic(|| {
        let raw_frame = RawFrame {
            format: frame.format,
            width: frame.width,
            height: frame.height,
            data: frame.data.as_slice(),
            bytes_per_row: frame.bytes_per_row,
        };
        input.frame_arrived(
            &raw_frame,
            MonotonicTime::from_nanoseconds(frame.captured_at_nanoseconds),
        );
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn camera_server_frame_input_ended(input: &FrameInput, failure: CaptureFailure) {
    abort_on_panic(|| input.ended(failure));
}

#[unsafe(no_mangle)]
pub extern "C" fn camera_server_prepare_frame_conversion() {
    abort_on_panic(prepare_frame_conversion);
}
