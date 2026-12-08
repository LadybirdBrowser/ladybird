/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::invalidate_held_data::InvalidateHeldData;
use crate::media_pipeline_node::MediaPipelineNode;
use crate::pipeline_status::{PipelineCheckpoint, PipelineStatus, PipelineWakeHandler};
use crate::video_frame::VideoFrame;
use ak::time::Duration;
use std::sync::Arc;

#[derive(Clone)]
pub struct VideoProducerOutput {
    pub frame: Option<Arc<VideoFrame>>,
    pub status: PipelineStatus,
    pub checkpoint: PipelineCheckpoint,
}

pub trait VideoProducer: MediaPipelineNode {
    fn start(&self);
    // Drops any decoded output and reports Suspended until the next seek, starting the producer if it hasn't started.
    fn suspend(&self);

    fn peek(&self) -> VideoProducerOutput;
    fn consume(&self);
    fn set_wake_handler(&self, handler: Option<PipelineWakeHandler>);

    fn seek(&self, timestamp: Duration, invalidate_held_data: InvalidateHeldData);
}
