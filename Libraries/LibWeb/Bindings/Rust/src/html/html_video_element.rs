/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLVideoElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/media.html#htmlvideoelement

use core::ffi::c_void;

use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::{CallContext, WebIdlResult};
use crate::html::video_playback_quality::VideoPlaybackQuality;

/// The current high resolution time of the relevant global object of a video element and its video frame counts since
/// it last loaded, as HTMLVideoElement.cpp has them.
#[repr(C)]
struct PlaybackQualityValues {
    current_time: f64,
    presented_frames: u64,
    dropped_frames: u64,
}

unsafe extern "C" {
    fn web_html_video_element_playback_quality_values(video: *mut c_void) -> PlaybackQualityValues;
}

/// https://w3c.github.io/media-playback-quality/#dom-htmlvideoelement-getvideoplaybackquality
pub(crate) fn get_video_playback_quality(
    this: &DomNode,
    cx: &mut CallContext,
) -> WebIdlResult<Ref<VideoPlaybackQuality>> {
    // SAFETY: The node is a live video element.
    let values = unsafe { web_html_video_element_playback_quality_values(this.as_ptr()) };
    let clamp_count = |count: u64| u32::try_from(count).unwrap_or(u32::MAX);

    // 1. Let playbackQuality be a new instance of VideoPlaybackQuality.
    // 2. Set playbackQuality.creationTime to the current high resolution time.
    // 3. Set playbackQuality.totalVideoFrames to the current value of the total video frame count.
    // 4. Set playbackQuality.droppedVideoFrames to the current value of the dropped video frame count.
    // 5. [DEPRECATED] Set playbackQuality.corruptedVideoFrames to the current value of the corrupted video frame count.
    // 6. Return playbackQuality.
    Ok(VideoPlaybackQuality::create(
        cx.vm(),
        values.current_time,
        clamp_count(values.dropped_frames),
        clamp_count(values.presented_frames.wrapping_add(values.dropped_frames)),
    ))
}
