/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCIceTransport, https://w3c.github.io/webrtc-pc/#rtcicetransport-interface

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::Trace;

use crate::bindings::event_target::{CppEventTarget, GetTheParent};
use crate::bindings::interface::Wrappable;

// https://w3c.github.io/webrtc-pc/#rtcicetransport-interface
// NB: Nothing makes one yet, and only its event handlers are implemented.
#[derive(Trace)]
pub(crate) struct RTCIceTransport {
    event_target: CppEventTarget,
}

impl Wrappable for RTCIceTransport {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event_target.as_cpp_parent()
    }
}

impl GetTheParent for RTCIceTransport {
    fn get_the_parent(&self) -> Option<CppEventTarget> {
        None
    }
}
