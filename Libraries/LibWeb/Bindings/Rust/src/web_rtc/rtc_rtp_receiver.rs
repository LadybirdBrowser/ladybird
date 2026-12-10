/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of RTCRtpReceiver that are implemented in Rust, https://w3c.github.io/webrtc-pc/#rtcrtpreceiver-interface

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::wrappable_of;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::wrapped_cpp_object;
use crate::bindings::world::BrandedCallContext;

unsafe extern "C" {
    fn web_rtc_rtp_receiver_track(receiver: NonNull<c_void>) -> *mut c_void;
}

/// https://w3c.github.io/webrtc-pc/#dom-rtcrtpreceiver-track
pub(crate) fn track(this: &CppInterface, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
    let receiver = wrappable_of(&this.wrapper()).expect("a wrapper of an RTCRtpReceiver wraps one");
    // SAFETY: The wrapper keeps the receiver alive, and LibWeb returns the track of the receiver, which the receiver keeps alive.
    let track = unsafe { web_rtc_rtp_receiver_track(receiver) };
    // SAFETY: The track is a live MediaStreamTrack.
    Ok(unsafe { wrapped_cpp_object(cx, track) }.expect("a receiver has a track"))
}
