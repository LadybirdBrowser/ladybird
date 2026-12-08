/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::time_ranges::Range;
use ak::time::Duration;

#[derive(Clone, Copy, Debug, Default)]
pub struct MediaTimeline {
    // AK::Duration::max() means the duration is unbounded, as a live stream's is.
    pub duration: Duration,
    pub live_seekable_range: Option<Range>,
    pub earliest_possible_position: Duration,
}
