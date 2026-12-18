/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The rate at which a stream makes frames, which every backend follows, and which the renderer is told as it opens.

use crate::backend::StreamConfiguration;
use ak::time::Duration;

/// The frame rate of a stream whose configuration has none.
pub const DEFAULT_FRAME_RATE: f64 = 30.0;
const MIN_FRAME_RATE: f64 = 1.0;
const MAX_FRAME_RATE: f64 = 60.0;

pub fn frame_rate(configuration: &StreamConfiguration) -> f64 {
    configuration
        .max_frame_rate
        .unwrap_or(DEFAULT_FRAME_RATE)
        .clamp(MIN_FRAME_RATE, MAX_FRAME_RATE)
}

pub fn frame_interval(configuration: &StreamConfiguration) -> Duration {
    Duration::from_seconds_f64(frame_rate(configuration).recip())
}
