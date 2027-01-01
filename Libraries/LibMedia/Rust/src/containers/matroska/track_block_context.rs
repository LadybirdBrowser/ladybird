/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::document::TrackEntry;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug)]
pub struct TrackBlockContext {
    pub timestamp_scale: f64,
    pub codec_delay: u64,
    pub seek_pre_roll: u64,
    pub timestamp_offset: i64,
}

impl Default for TrackBlockContext {
    fn default() -> Self {
        Self {
            timestamp_scale: 1.0,
            codec_delay: 0,
            seek_pre_roll: 0,
            timestamp_offset: 0,
        }
    }
}

impl TrackBlockContext {
    pub fn from_track_entry(entry: &TrackEntry) -> TrackBlockContext {
        TrackBlockContext {
            timestamp_scale: entry.timestamp_scale(),
            codec_delay: entry.codec_delay(),
            seek_pre_roll: entry.seek_pre_roll(),
            timestamp_offset: entry.timestamp_offset(),
        }
    }
}

pub type TrackBlockContexts = HashMap<u64, TrackBlockContext>;
