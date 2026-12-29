/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libmedia_rust::codec_parameters::codec_parameters_string;
use libmedia_rust::color::color_metadata::format_f32_with_precision;
use libmedia_rust::demuxer_scan_state::DemuxerScanState;
use libmedia_rust::playback_debug_info::{PlaybackDebugInfo, TrackDecodingDebugInfo, VideoFrameDebugInfo};
use libmedia_rust::track::Track;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaStatisticsRow {
    pub label: String,
    pub value: String,
}

impl MediaStatisticsRow {
    pub fn new(label: &str, value: String) -> Self {
        Self {
            label: label.to_owned(),
            value,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaStatisticsGroup {
    pub title: String,
    pub rows: Vec<MediaStatisticsRow>,
}

// A titled part of the statistics, such as a source of the media, with the tracks read from it grouped under it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaStatisticsSection {
    pub title: String,
    pub rows: Vec<MediaStatisticsRow>,
    pub groups: Vec<MediaStatisticsGroup>,
}

fn add_buffered_ranges(rows: &mut Vec<MediaStatisticsRow>, scan_state: &DemuxerScanState, track: &Track) {
    for ranges in &scan_state.track_buffered_ranges {
        if usize::try_from(ranges.track_identifier) != Ok(track.identifier()) {
            continue;
        }
        let mut value = format!("{}", ranges.time_ranges);
        if ranges.reached_end_of_stream {
            value = format!("{value}, at end");
        }
        rows.push(MediaStatisticsRow::new("Buffered", value));
        return;
    }
}

fn add_decoding(rows: &mut Vec<MediaStatisticsRow>, decoding: &TrackDecodingDebugInfo) {
    if let Some(codec) = &decoding.codec {
        rows.push(MediaStatisticsRow::new("Codec", codec_parameters_string(codec)));
    }
    let mut decoder_name = if decoding.is_suspended { "suspended" } else { "none" }.to_owned();
    if let Some(name) = &decoding.decoder_name {
        decoder_name = name.clone();
    }
    rows.push(MediaStatisticsRow::new("Decoder", decoder_name));
    for fallback in &decoding.fallbacks {
        rows.push(MediaStatisticsRow::new(
            "Replaced decoder",
            format!("{}: {}", fallback.decoder_name, fallback.error),
        ));
    }
}

fn add_video_frame(rows: &mut Vec<MediaStatisticsRow>, frame: &VideoFrameDebugInfo) {
    let metadata = &frame.metadata;
    rows.push(MediaStatisticsRow::new(
        "Frame",
        format!(
            "{}x{}, {}-bit {}",
            metadata.size.width(),
            metadata.size.height(),
            metadata.bit_depth,
            metadata.subsampling
        ),
    ));

    let cicp = &metadata.color_metadata.cicp;
    rows.push(MediaStatisticsRow::new(
        "Color",
        format!(
            "{} primaries, {} transfer, {} matrix, {} range",
            cicp.color_primaries(),
            cicp.transfer_characteristics(),
            cicp.matrix_coefficients(),
            cicp.video_full_range_flag()
        ),
    ));
    if let Some(volume) = &metadata.color_metadata.mastering_display_color_volume {
        rows.push(MediaStatisticsRow::new("Mastering display", format!("{volume}")));
    }
    if let Some(light_levels) = &metadata.color_metadata.content_light_level_information {
        rows.push(MediaStatisticsRow::new("Light levels", format!("{light_levels}")));
    }
    if let Some(scene_luminance) = metadata.color_metadata.maximum_scene_luminance {
        rows.push(MediaStatisticsRow::new(
            "Scene peak",
            format!("{} cd/m²", format_f32_with_precision(scene_luminance, 1)),
        ));
    }

    rows.push(MediaStatisticsRow::new(
        "Output",
        frame
            .surface_format
            .clone()
            .unwrap_or_else(|| "Shared memory".to_owned()),
    ));
}

pub fn describe_audio_output(info: &PlaybackDebugInfo) -> Option<MediaStatisticsRow> {
    let output = info.audio_output.as_ref()?;
    let value = if let Some(disabled_reason) = &output.disabled_reason {
        format!("Disabled: {disabled_reason}")
    } else if let Some(stream_name) = &output.stream_name {
        let mut value = stream_name.clone();
        if let Some(stream_sample_specification) = &output.stream_sample_specification {
            value = format!("{value}, {stream_sample_specification}");
        }
        value
    } else {
        "Opening".to_owned()
    };
    Some(MediaStatisticsRow::new("Audio output", value))
}

// Describes each source of the media of a playback, with the tracks read from it.
pub fn describe_demuxers(info: &PlaybackDebugInfo) -> Vec<MediaStatisticsSection> {
    let mut sections = Vec::new();
    for demuxer in &info.demuxers {
        let mut section = MediaStatisticsSection {
            title: demuxer.name.clone(),
            rows: Vec::new(),
            groups: Vec::new(),
        };

        for video_track in &demuxer.video_tracks {
            let mut group = MediaStatisticsGroup {
                title: format!("Video track {}", video_track.track.identifier()),
                rows: Vec::new(),
            };
            add_decoding(&mut group.rows, &video_track.decoding);
            if let Some(last_frame) = &video_track.last_frame {
                add_video_frame(&mut group.rows, last_frame);
            }
            add_buffered_ranges(&mut group.rows, &demuxer.scan_state, &video_track.track);
            section.groups.push(group);
        }
        for audio_track in &demuxer.audio_tracks {
            let mut group = MediaStatisticsGroup {
                title: format!("Audio track {}", audio_track.track.identifier()),
                rows: Vec::new(),
            };
            add_decoding(&mut group.rows, &audio_track.decoding);
            if let Some(decoded_sample_specification) = &audio_track.decoded_sample_specification {
                group.rows.push(MediaStatisticsRow::new(
                    "Decoded",
                    format!("{decoded_sample_specification}"),
                ));
            }
            add_buffered_ranges(&mut group.rows, &demuxer.scan_state, &audio_track.track);
            section.groups.push(group);
        }
        sections.push(section);
    }
    sections
}

#[cfg(test)]
mod tests;
