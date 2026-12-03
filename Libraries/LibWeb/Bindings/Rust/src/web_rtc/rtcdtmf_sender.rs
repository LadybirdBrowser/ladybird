/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCDTMFSender, https://w3c.github.io/webrtc-pc/#rtcdtmfsender

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::Trace;

use crate::bindings::event_target::{CppEventTarget, GetTheParent};
use crate::bindings::interface::Wrappable;

// https://w3c.github.io/webrtc-pc/#rtcdtmfsender
// NB: Nothing makes one yet, and only its event handlers are implemented.
#[derive(Trace)]
pub(crate) struct RTCDTMFSender {
    event_target: CppEventTarget,
}

impl Wrappable for RTCDTMFSender {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event_target.as_cpp_parent()
    }
}

impl GetTheParent for RTCDTMFSender {
    fn get_the_parent(&self) -> Option<CppEventTarget> {
        None
    }
}
