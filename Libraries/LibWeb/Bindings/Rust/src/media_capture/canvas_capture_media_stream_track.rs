/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CanvasCaptureMediaStreamTrack, https://w3c.github.io/mediacapture-fromelement/#the-canvascapturemediastreamtrack

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};
use libweb_rust::dom::node::NodeCell;

use super::media_stream_track::{AnyMediaStreamTrack, MediaStreamTrack, MediaStreamTrackKind};
use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::event_target::{CppEventTarget, GetTheParent};
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::world::BrandedCallContext;

unsafe extern "C" {
    fn web_track_media_request_canvas_frame(media: *mut c_void);
}

// https://w3c.github.io/mediacapture-fromelement/#the-canvascapturemediastreamtrack
#[derive(Trace)]
pub(crate) struct CanvasCaptureMediaStreamTrack {
    track: MediaStreamTrack,
    canvas: DomNode,
}

impl Inherits<MediaStreamTrack> for CanvasCaptureMediaStreamTrack {
    fn parent(&self) -> &MediaStreamTrack {
        &self.track
    }
}

impl Wrappable for CanvasCaptureMediaStreamTrack {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.track.cpp_parent()
    }
}

impl GetTheParent for CanvasCaptureMediaStreamTrack {
    fn get_the_parent(&self) -> Option<CppEventTarget> {
        None
    }
}

impl CanvasCaptureMediaStreamTrack {
    pub(super) fn create(vm: &Vm, canvas: DomNode, label: Utf16String, muted: bool) -> Ref<Self> {
        let track = allocate(vm, |_| Self {
            track: MediaStreamTrack::new(MediaStreamTrackKind::Video, label, muted),
            canvas,
        });
        AnyMediaStreamTrack::CanvasCaptureMediaStreamTrack(track).initialize();
        track
    }

    pub(super) fn canvas_value(&self) -> DomNode {
        self.canvas
    }

    /// https://w3c.github.io/mediacapture-fromelement/#dom-canvascapturemediastreamtrack-canvas
    pub(crate) fn canvas(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<DomNode> {
        Ok(self.canvas)
    }

    /// https://w3c.github.io/mediacapture-fromelement/#dom-canvascapturemediastreamtrack-requestframe
    pub(crate) fn request_frame(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // Applications that depend on tight control over the rendering of content to the media stream can use this
        // method to control when frames from the canvas are captured.
        if self.track.is_live() {
            // SAFETY: The media is live, and the source of a live canvas capture track is its canvas.
            unsafe { web_track_media_request_canvas_frame(self.track.media().as_ptr()) };
        }
        Ok(())
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_canvas_capture_media_stream_track_create(canvas: &NodeCell) -> *mut c_void {
    // SAFETY: C++ lends a live canvas element.
    let canvas = unsafe { DomNode::from_cell(canvas) };
    cell_into_abi(CanvasCaptureMediaStreamTrack::create(
        Vm::of_this_thread(),
        canvas,
        Utf16String::default(),
        false,
    ))
}
