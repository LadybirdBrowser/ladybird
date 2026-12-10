/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of CanvasCaptureMediaStreamTrack that are implemented in Rust,
//! https://w3c.github.io/mediacapture-fromelement/#the-canvascapturemediastreamtrack
//!
//! C++ keeps the canvas and the capture source of a track, so the members run their steps there through
//! web_canvas_capture_media_stream_track_steps().

use core::ffi::c_void;

use libjs_rust::api::wrappable_of;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::BrandedCallContext;

/// The steps that web_canvas_capture_media_stream_track_steps() runs.
#[derive(Clone, Copy)]
#[repr(u8)]
enum CanvasCaptureMediaStreamTrackSteps {
    Canvas = 0,
    RequestFrame = 1,
}

unsafe extern "C" {
    fn web_canvas_capture_media_stream_track_steps(
        track: *mut c_void,
        steps: CanvasCaptureMediaStreamTrackSteps,
    ) -> *mut c_void;
}

/// Runs the steps on the track that the wrapper `this` wraps.
#[inline(always)]
fn steps(this: &CppInterface, steps: CanvasCaptureMediaStreamTrackSteps) -> *mut c_void {
    let track = wrappable_of(&this.wrapper()).expect("a wrapper of a CanvasCaptureMediaStreamTrack wraps one");
    // SAFETY: The wrapper keeps the track alive.
    unsafe { web_canvas_capture_media_stream_track_steps(track.as_ptr(), steps) }
}

/// https://w3c.github.io/mediacapture-fromelement/#dom-canvascapturemediastreamtrack-canvas
pub(crate) fn canvas(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<DomNode> {
    let canvas = steps(this, CanvasCaptureMediaStreamTrackSteps::Canvas);
    // SAFETY: C++ returns the canvas of the track, which the track keeps alive.
    Ok(unsafe { DomNode::from_ptr(canvas) }.expect("a canvas capture track has a canvas"))
}

/// https://w3c.github.io/mediacapture-fromelement/#dom-canvascapturemediastreamtrack-requestframe
pub(crate) fn request_frame(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    steps(this, CanvasCaptureMediaStreamTrackSteps::RequestFrame);
    Ok(())
}
