/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The C ABI of the client, for the C++ of LibWeb.

#![allow(unsafe_code)]
#![allow(clippy::missing_safety_doc)]

use crate::stream::{CaptureStream, OpenFailure, StreamConfiguration, StreamEvents, SurfaceKind};
use core::ffi::c_void;
use libipc_rust::transport_handle_ffi::{FfiTransportHandle, transport_handle_from_ffi};
use std::rc::Rc;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FfiSurfaceKind {
    Monitor,
    Window,
}

impl From<SurfaceKind> for FfiSurfaceKind {
    fn from(kind: SurfaceKind) -> Self {
        match kind {
            SurfaceKind::Monitor => Self::Monitor,
            SurfaceKind::Window => Self::Window,
        }
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FfiOpenFailure {
    SessionEnded,
    TooManyStreams,
    Failed,
    ServerGone,
}

impl From<OpenFailure> for FfiOpenFailure {
    fn from(failure: OpenFailure) -> Self {
        match failure {
            OpenFailure::SessionEnded => Self::SessionEnded,
            OpenFailure::TooManyStreams => Self::TooManyStreams,
            OpenFailure::Failed => Self::Failed,
            OpenFailure::ServerGone => Self::ServerGone,
        }
    }
}

// What the frames of a stream may be at most, as ScreenCapture::StreamConfiguration says.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FfiStreamConfiguration {
    pub has_max_width: bool,
    pub max_width: u32,
    pub has_max_height: bool,
    pub max_height: u32,
    pub has_max_frame_rate: bool,
    pub max_frame_rate: f64,
    pub show_cursor: bool,
}

impl From<FfiStreamConfiguration> for StreamConfiguration {
    fn from(configuration: FfiStreamConfiguration) -> Self {
        Self {
            max_width: configuration.has_max_width.then_some(configuration.max_width),
            max_height: configuration.has_max_height.then_some(configuration.max_height),
            max_frame_rate: configuration.has_max_frame_rate.then_some(configuration.max_frame_rate),
            show_cursor: configuration.show_cursor,
        }
    }
}

// What C++ hands a stream to tell it what happens, on the event loop of the thread that opened it. The stream lets go
// of the context with destroy() once it tells nothing more.
#[repr(C)]
pub struct FfiStreamEvents {
    pub context: *mut c_void,
    pub opened: unsafe extern "C" fn(context: *mut c_void, kind: FfiSurfaceKind, frame_rate: f64),
    pub open_failed: unsafe extern "C" fn(context: *mut c_void, failure: FfiOpenFailure),
    pub size_changed: unsafe extern "C" fn(context: *mut c_void, width: u32, height: u32),
    pub muted_changed: unsafe extern "C" fn(context: *mut c_void, muted: bool),
    pub ended: unsafe extern "C" fn(context: *mut c_void),
    pub destroy: unsafe extern "C" fn(context: *mut c_void),
}

struct CppStreamEvents(FfiStreamEvents);

impl Drop for CppStreamEvents {
    fn drop(&mut self) {
        // SAFETY: C++ handed over the context, which only this destroys.
        unsafe { (self.0.destroy)(self.0.context) };
    }
}

impl StreamEvents for CppStreamEvents {
    fn opened(&self, kind: SurfaceKind, frame_rate: f64) {
        // SAFETY: The context lives until the events are dropped.
        unsafe { (self.0.opened)(self.0.context, kind.into(), frame_rate) };
    }

    fn open_failed(&self, failure: OpenFailure) {
        // SAFETY: The context lives until the events are dropped.
        unsafe { (self.0.open_failed)(self.0.context, failure.into()) };
    }

    fn size_changed(&self, width: u32, height: u32) {
        // SAFETY: The context lives until the events are dropped.
        unsafe { (self.0.size_changed)(self.0.context, width, height) };
    }

    fn muted_changed(&self, muted: bool) {
        // SAFETY: The context lives until the events are dropped.
        unsafe { (self.0.muted_changed)(self.0.context, muted) };
    }

    fn ended(&self) {
        // SAFETY: The context lives until the events are dropped.
        unsafe { (self.0.ended)(self.0.context) };
    }
}

// One reference to a stream of the session, or null for a configuration that the server would not take, in which case
// the events are destroyed at once.
#[unsafe(no_mangle)]
pub extern "C" fn screen_capture_stream_open(
    session_id: u64,
    configuration: FfiStreamConfiguration,
    events: FfiStreamEvents,
) -> *const CaptureStream {
    let events = Rc::new(CppStreamEvents(events));
    match CaptureStream::open(session_id, &configuration.into(), events) {
        Ok(stream) => Rc::into_raw(stream),
        Err(_) => std::ptr::null(),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn screen_capture_stream_attach_reader(stream: &CaptureStream, reader: FfiTransportHandle) {
    // SAFETY: C++ hands over the handle and lends its bytes and attachments for the call.
    stream.attach_reader(unsafe { transport_handle_from_ffi(reader) }.into());
}

#[unsafe(no_mangle)]
pub extern "C" fn screen_capture_stream_close(stream: &CaptureStream) {
    stream.close();
}

// The facade gives up its reference, which closes the stream unless another holds it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn screen_capture_stream_release(stream: *const CaptureStream) {
    // SAFETY: The facade hands over one strong reference that Rc::into_raw() made.
    drop(unsafe { Rc::from_raw(stream) });
}

#[cfg(test)]
mod tests;
