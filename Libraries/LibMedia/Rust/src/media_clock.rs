/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::media_pipeline_node::MediaPipelineNode;
use crate::media_time::MediaTimeReader;
use ak::time::Duration;

pub trait MediaClock: MediaPipelineNode {
    fn time_reader(&self) -> MediaTimeReader;
    fn resume(&self);
    fn pause(&self);
    fn seek(&self, timestamp: Duration);
    fn set_playback_rate(&self, rate: f32);
}
