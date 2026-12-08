/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

pub const MIN_AUDIO_SAMPLE_RATE: u32 = 3000;
pub const MAX_AUDIO_SAMPLE_RATE: u32 = 768000;

pub const fn audio_sample_rate_is_outside_limits(sample_rate: u64) -> bool {
    sample_rate < MIN_AUDIO_SAMPLE_RATE as u64 || sample_rate > MAX_AUDIO_SAMPLE_RATE as u64
}
