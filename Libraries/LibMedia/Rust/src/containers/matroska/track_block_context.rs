/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::document::{TrackEntry, codec_id_from_matroska_track_entry};
use crate::codecs::audio_packet_duration_parser::AudioPacketDurationParser;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug)]
pub struct TrackBlockContext {
    pub timestamp_scale: f64,
    pub codec_delay: u64,
    pub seek_pre_roll: u64,
    pub timestamp_offset: i64,
    pub default_duration: u64,
    pub packet_duration_parser: AudioPacketDurationParser,
}

impl Default for TrackBlockContext {
    fn default() -> Self {
        Self {
            timestamp_scale: 1.0,
            codec_delay: 0,
            seek_pre_roll: 0,
            timestamp_offset: 0,
            default_duration: 0,
            packet_duration_parser: AudioPacketDurationParser::default(),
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
            default_duration: entry.default_duration(),
            // Invalid initialization data leaves the durations unknown here, and fails when decoding.
            packet_duration_parser: AudioPacketDurationParser::create(
                codec_id_from_matroska_track_entry(entry),
                entry.codec_private_data(),
            )
            .unwrap_or_default(),
        }
    }
}

pub type TrackBlockContexts = HashMap<u64, TrackBlockContext>;
