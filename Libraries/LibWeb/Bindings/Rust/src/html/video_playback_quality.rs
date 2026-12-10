/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://w3c.github.io/media-playback-quality/#videoplaybackquality-interface

use libjs_rust::api::{Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;

#[derive(Trace)]
pub(crate) struct VideoPlaybackQuality {
    creation_time: f64,
    dropped_video_frames: u32,
    total_video_frames: u32,
}

impl Wrappable for VideoPlaybackQuality {}

impl VideoPlaybackQuality {
    pub(crate) fn create(vm: &Vm, creation_time: f64, dropped_video_frames: u32, total_video_frames: u32) -> Ref<Self> {
        allocate(vm, |_| VideoPlaybackQuality {
            creation_time,
            dropped_video_frames,
            total_video_frames,
        })
    }

    // https://w3c.github.io/media-playback-quality/#dom-videoplaybackquality-creationtime
    pub(crate) fn creation_time(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.creation_time)
    }

    // https://w3c.github.io/media-playback-quality/#dom-videoplaybackquality-droppedvideoframes
    pub(crate) fn dropped_video_frames(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(self.dropped_video_frames)
    }

    // https://w3c.github.io/media-playback-quality/#dom-videoplaybackquality-totalvideoframes
    pub(crate) fn total_video_frames(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(self.total_video_frames)
    }

    // https://w3c.github.io/media-playback-quality/#dom-videoplaybackquality-corruptedvideoframes
    pub(crate) fn corrupted_video_frames(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(0)
    }
}
