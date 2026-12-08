/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::audio_block::AudioBlock;
use crate::media_pipeline_node::MediaPipelineNode;
use crate::pipeline_status::{PipelineCheckpoint, PipelineStatus, PipelineWakeHandler};
use ak::error::ErrorOr;
use ak::time::Duration;
use libaudio_rust::sample_specification::SampleSpecification;

pub struct AudioProducerOutput<'a> {
    pub block: Option<&'a AudioBlock>,
    pub status: PipelineStatus,
    pub checkpoint: PipelineCheckpoint,
}

pub trait AudioProducer: MediaPipelineNode {
    fn start(&self);
    fn set_output_sample_specification(&self, sample_specification: SampleSpecification) -> ErrorOr<()>;

    // The block is lent to the callback, which is called once, before peek() returns. The callback must not call
    // into the producer.
    fn peek(&self, callback: &mut dyn FnMut(AudioProducerOutput<'_>));
    fn consume(&self);
    fn set_wake_handler(&self, handler: Option<PipelineWakeHandler>);

    fn seek(&self, timestamp: Duration);
    fn seek_continuing_at_output_frame(&self, timestamp: Duration, output_frame_index: i64) {
        let _ = output_frame_index;
        self.seek(timestamp);
    }

    fn set_playback_rate(&self, rate: f32) {
        assert!(rate == 1.0);
    }
}
