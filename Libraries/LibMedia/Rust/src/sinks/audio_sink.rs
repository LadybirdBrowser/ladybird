/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::media_pipeline_node::MediaPipelineNode;
use crate::producers::audio_producer::AudioProducer;
use ak::error::ErrorOr;
use ak::time::Duration;
use std::sync::Arc;

pub trait AudioSink: MediaPipelineNode {
    fn connect_input(&self, input: &Arc<dyn AudioProducer>) -> ErrorOr<()>;
    fn disconnect_input(&self, input: &Arc<dyn AudioProducer>);

    fn seek(&self, timestamp: Duration);
}
