/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::invalidate_held_data::InvalidateHeldData;
use crate::media_pipeline_node::MediaPipelineNode;
use crate::media_time::MediaTimeReader;
use crate::pipeline_status::{PipelineResizeHandler, PipelineStateChangeHandler};
use crate::producers::video_producer::VideoProducer;
use ak::error::ErrorOr;
use ak::time::Duration;
use std::sync::Arc;

// A consumer to be attached to a VideoProducer in order to receive video frames from a decoding thread.
pub trait VideoSink: MediaPipelineNode {
    fn connect_input(&self, input: &Arc<dyn VideoProducer>) -> ErrorOr<()>;
    fn disconnect_input(&self, input: &Arc<dyn VideoProducer>);

    fn seek(&self, timestamp: Duration, invalidate_held_data: InvalidateHeldData);
    fn notify_clock_resumed(&self);
    // Whether the sink follows the clock. Until its owner first decides, the sink leaves its input unstarted.
    fn set_ticking(&self, ticking: bool);

    fn set_time_reader(&self, time_reader: MediaTimeReader);
    fn set_state_change_handler(&self, handler: Option<PipelineStateChangeHandler>);
    fn set_resize_handler(&self, handler: Option<PipelineResizeHandler>);
}
