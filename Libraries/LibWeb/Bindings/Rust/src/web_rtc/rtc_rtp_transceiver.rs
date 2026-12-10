/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of RTCRtpTransceiver that are implemented in Rust,
//! https://w3c.github.io/webrtc-pc/#rtcrtptransceiver-interface
//!
//! C++ keeps the state of a transceiver, which the connection that it belongs to updates as it negotiates, so the
//! members run their steps there through web_rtc_rtp_transceiver_steps().

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::wrappable_of;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::{dom_exception, wrapped_cpp_object};
use crate::bindings::world::BrandedCallContext;

// https://w3c.github.io/webrtc-pc/#dom-rtcrtptransceiverdirection
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RTCRtpTransceiverDirection {
    Sendrecv = 0,
    Sendonly = 1,
    Recvonly = 2,
    Inactive = 3,
    Stopped = 4,
}

impl RTCRtpTransceiverDirection {
    fn from_index(index: usize) -> Self {
        match index {
            0 => Self::Sendrecv,
            1 => Self::Sendonly,
            2 => Self::Recvonly,
            3 => Self::Inactive,
            4 => Self::Stopped,
            _ => unreachable!("{index} is not a direction"),
        }
    }
}

/// The steps that web_rtc_rtp_transceiver_steps() runs.
#[derive(Clone, Copy)]
#[repr(u8)]
enum TransceiverSteps {
    Mid = 0,
    Sender = 1,
    Receiver = 2,
    Direction = 3,
    CurrentDirection = 4,
    SetDirection = 5,
    Stop = 6,
}

unsafe extern "C" {
    fn web_rtc_rtp_transceiver_steps(transceiver: NonNull<c_void>, steps: TransceiverSteps, direction: u8) -> usize;
}

/// Runs the steps on the transceiver that the wrapper `this` wraps.
#[inline(always)]
fn steps(this: &CppInterface, steps: TransceiverSteps, direction: u8) -> usize {
    let transceiver = wrappable_of(&this.wrapper()).expect("a wrapper of an RTCRtpTransceiver wraps one");
    // SAFETY: The wrapper keeps the transceiver alive.
    unsafe { web_rtc_rtp_transceiver_steps(transceiver, steps, direction) }
}

/// The wrapper of the sender or the receiver of the transceiver, which C++ returns the cell of.
fn wrapped(cx: &BrandedCallContext<'_>, cell: usize) -> CppInterface {
    // SAFETY: The transceiver keeps its sender and its receiver alive, and they are objects of the interfaces that the
    //         IDL names.
    unsafe { wrapped_cpp_object(cx, cell as *mut c_void) }.expect("a transceiver has a sender and a receiver")
}

/// https://w3c.github.io/webrtc-pc/#dom-rtcrtptransceiver-mid
pub(crate) fn mid(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Utf16String>> {
    let mid = steps(this, TransceiverSteps::Mid, 0);
    // SAFETY: LibWeb hands over the string of the mid, or 0 if it is null.
    Ok((mid != 0).then(|| unsafe { Utf16String::from_raw_owned(mid) }))
}

/// https://w3c.github.io/webrtc-pc/#dom-rtcrtptransceiver-sender
pub(crate) fn sender(this: &CppInterface, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
    Ok(wrapped(cx, steps(this, TransceiverSteps::Sender, 0)))
}

/// https://w3c.github.io/webrtc-pc/#dom-rtcrtptransceiver-receiver
pub(crate) fn receiver(this: &CppInterface, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
    Ok(wrapped(cx, steps(this, TransceiverSteps::Receiver, 0)))
}

/// https://w3c.github.io/webrtc-pc/#dom-rtcrtptransceiver-direction
pub(crate) fn direction(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<RTCRtpTransceiverDirection> {
    Ok(RTCRtpTransceiverDirection::from_index(steps(
        this,
        TransceiverSteps::Direction,
        0,
    )))
}

/// https://w3c.github.io/webrtc-pc/#dom-rtcrtptransceiver-direction
pub(crate) fn set_direction(
    this: &CppInterface,
    _: &BrandedCallContext<'_>,
    value: RTCRtpTransceiverDirection,
) -> WebIdlResult<()> {
    // FIXME: Throw an InvalidStateError if the connection is closed or the transceiver is stopping, and a TypeError
    //        if the direction is "stopped", rather than ignore the value or take it.
    steps(this, TransceiverSteps::SetDirection, value as u8);
    Ok(())
}

/// https://w3c.github.io/webrtc-pc/#dom-rtcrtptransceiver-currentdirection
pub(crate) fn current_direction(
    this: &CppInterface,
    _: &BrandedCallContext<'_>,
) -> WebIdlResult<Option<RTCRtpTransceiverDirection>> {
    let direction = steps(this, TransceiverSteps::CurrentDirection, 0);
    Ok(direction.checked_sub(1).map(RTCRtpTransceiverDirection::from_index))
}

/// https://w3c.github.io/webrtc-pc/#dom-rtcrtptransceiver-stop
pub(crate) fn stop(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // NB: C++ runs the steps, and throws only an InvalidStateError when the connection is closed.
    if steps(this, TransceiverSteps::Stop, 0) != 0 {
        return Err(dom_exception("InvalidStateError", "RTCPeerConnection is closed"));
    }
    Ok(())
}
