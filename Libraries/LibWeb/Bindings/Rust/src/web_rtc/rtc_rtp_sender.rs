/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of RTCRtpSender that are implemented in Rust, https://w3c.github.io/webrtc-pc/#rtcrtpsender-interface

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::wrappable_of;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::wrapped_cpp_object;
use crate::bindings::world::BrandedCallContext;

unsafe extern "C" {
    fn web_rtc_rtp_sender_track(sender: NonNull<c_void>) -> *mut c_void;
}

/// https://w3c.github.io/webrtc-pc/#dom-rtcrtpsender-track
pub(crate) fn track(this: &CppInterface, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
    let sender = wrappable_of(&this.wrapper()).expect("a wrapper of an RTCRtpSender wraps one");
    // SAFETY: The wrapper keeps the sender alive, and LibWeb returns the track of the sender, or null, which the sender keeps alive.
    let track = unsafe { web_rtc_rtp_sender_track(sender) };
    // SAFETY: The track is a live MediaStreamTrack.
    Ok(unsafe { wrapped_cpp_object(cx, track) })
}
