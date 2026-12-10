/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of MediaStreamTrack that are implemented in Rust, https://w3c.github.io/mediacapture-main/#mediastreamtrack
//!
//! C++ keeps the state of a track, which its source updates, so the members read and update it there.

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::wrappable_of;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::wrapped_cpp_object;
use crate::bindings::world::BrandedCallContext;
use crate::media_capture::media_stream::{
    TrackKind, web_media_stream_track_clone, web_media_stream_track_has_ended, web_media_stream_track_id,
    web_media_stream_track_kind_is,
};

// https://w3c.github.io/mediacapture-main/#dom-mediastreamtrackstate
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MediaStreamTrackState {
    Live,
    Ended,
}

// https://w3c.github.io/mediacapture-main/#dom-mediastreamtrack-kind
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MediaStreamTrackKind {
    Audio,
    Video,
}

/// The steps that web_media_stream_track_steps() runs, as MediaStream.cpp numbers them.
#[derive(Clone, Copy)]
#[repr(u8)]
enum MediaStreamTrackSteps {
    Enabled = 0,
    SetEnabled = 1,
    Muted = 2,
    Stop = 3,
}

unsafe extern "C" {
    fn web_media_stream_track_label(track: *mut c_void) -> usize;
    fn web_media_stream_track_steps(track: *mut c_void, steps: MediaStreamTrackSteps, enabled: bool) -> bool;
}

/// The track that the wrapper `this` wraps, which the wrapper keeps alive.
#[inline(always)]
fn track(this: &CppInterface) -> *mut c_void {
    wrappable_of(&this.wrapper())
        .expect("a wrapper of a MediaStreamTrack wraps one")
        .as_ptr()
}

/// https://w3c.github.io/mediacapture-main/#dom-mediastreamtrack-kind
pub(crate) fn kind(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<MediaStreamTrackKind> {
    // SAFETY: The wrapper keeps the track alive.
    Ok(
        if unsafe { web_media_stream_track_kind_is(track(this), TrackKind::Audio) } {
            MediaStreamTrackKind::Audio
        } else {
            MediaStreamTrackKind::Video
        },
    )
}

/// https://w3c.github.io/mediacapture-main/#dom-mediastreamtrack-id
pub(crate) fn id(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // SAFETY: The wrapper keeps the track alive, and LibWeb hands over its ID.
    Ok(unsafe { Utf16String::from_raw_owned(web_media_stream_track_id(track(this))) })
}

/// https://w3c.github.io/mediacapture-main/#dom-mediastreamtrack-label
pub(crate) fn label(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // SAFETY: The wrapper keeps the track alive, and LibWeb hands over its label.
    Ok(unsafe { Utf16String::from_raw_owned(web_media_stream_track_label(track(this))) })
}

/// https://w3c.github.io/mediacapture-main/#dom-mediastreamtrack-enabled
pub(crate) fn enabled(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    // SAFETY: The wrapper keeps the track alive.
    Ok(unsafe { web_media_stream_track_steps(track(this), MediaStreamTrackSteps::Enabled, false) })
}

/// https://w3c.github.io/mediacapture-main/#dom-mediastreamtrack-enabled
pub(crate) fn set_enabled(this: &CppInterface, _: &BrandedCallContext<'_>, value: bool) -> WebIdlResult<()> {
    // SAFETY: The wrapper keeps the track alive.
    unsafe { web_media_stream_track_steps(track(this), MediaStreamTrackSteps::SetEnabled, value) };
    Ok(())
}

/// https://w3c.github.io/mediacapture-main/#dom-mediastreamtrack-muted
pub(crate) fn muted(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    // SAFETY: The wrapper keeps the track alive.
    Ok(unsafe { web_media_stream_track_steps(track(this), MediaStreamTrackSteps::Muted, false) })
}

/// https://w3c.github.io/mediacapture-main/#dom-mediastreamtrack-readystate
pub(crate) fn ready_state(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<MediaStreamTrackState> {
    // SAFETY: The wrapper keeps the track alive.
    Ok(if unsafe { web_media_stream_track_has_ended(track(this)) } {
        MediaStreamTrackState::Ended
    } else {
        MediaStreamTrackState::Live
    })
}

/// https://w3c.github.io/mediacapture-main/#dom-mediastreamtrack-clone
pub(crate) fn clone(this: &CppInterface, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
    // SAFETY: The wrapper keeps the track alive, and LibWeb returns the new track, which the call keeps alive.
    let clone = unsafe { web_media_stream_track_clone(track(this)) };
    // SAFETY: The clone is a live MediaStreamTrack.
    Ok(unsafe { wrapped_cpp_object(cx, clone) }.expect("LibWeb clones the track"))
}

/// https://w3c.github.io/mediacapture-main/#dom-mediastreamtrack-stop
pub(crate) fn stop(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // SAFETY: The wrapper keeps the track alive.
    unsafe { web_media_stream_track_steps(track(this), MediaStreamTrackSteps::Stop, false) };
    Ok(())
}
