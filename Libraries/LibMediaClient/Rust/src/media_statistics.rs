/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::float_format::format_f64;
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaStatisticsGroup {
    pub title: String,
    pub rows: Vec<MediaStatisticsRow>,
}

// The element, or one source of its media, with the tracks read from that source grouped under it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaStatisticsSection {
    pub title: String,
    pub rows: Vec<MediaStatisticsRow>,
    pub groups: Vec<MediaStatisticsGroup>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadyState {
    HaveNothing,
    HaveMetadata,
    HaveCurrentData,
    HaveFutureData,
    HaveEnoughData,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetworkState {
    Empty,
    Idle,
    Loading,
    NoSource,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaElementError {
    pub code: u16,
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoFrameCounts {
    pub presented: u64,
    pub dropped: u64,
}

// What the statistics read of the media element's own state.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaElementState {
    pub ready_state: ReadyState,
    pub network_state: NetworkState,
    pub error: Option<MediaElementError>,
    pub playback_rate: f64,
    // Set for a video element.
    pub video_frame_counts: Option<VideoFrameCounts>,
}

fn row(label: &str, value: String) -> MediaStatisticsRow {
    MediaStatisticsRow {
        label: label.to_owned(),
        value,
    }
}

fn ready_state_name(ready_state: ReadyState) -> &'static str {
    match ready_state {
        ReadyState::HaveNothing => "HAVE_NOTHING",
        ReadyState::HaveMetadata => "HAVE_METADATA",
        ReadyState::HaveCurrentData => "HAVE_CURRENT_DATA",
        ReadyState::HaveFutureData => "HAVE_FUTURE_DATA",
        ReadyState::HaveEnoughData => "HAVE_ENOUGH_DATA",
    }
}

fn network_state_name(network_state: NetworkState) -> &'static str {
    match network_state {
        NetworkState::Empty => "NETWORK_EMPTY",
        NetworkState::Idle => "NETWORK_IDLE",
        NetworkState::Loading => "NETWORK_LOADING",
        NetworkState::NoSource => "NETWORK_NO_SOURCE",
    }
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
        rows.push(row("Buffered", value));
        return;
    }
}

fn add_decoding(rows: &mut Vec<MediaStatisticsRow>, decoding: &TrackDecodingDebugInfo) {
    if let Some(codec) = &decoding.codec {
        rows.push(row("Codec", codec_parameters_string(codec)));
    }
    let mut decoder_name = if decoding.is_suspended { "suspended" } else { "none" }.to_owned();
    if let Some(name) = &decoding.decoder_name {
        decoder_name = name.clone();
    }
    rows.push(row("Decoder", decoder_name));
    for fallback in &decoding.fallbacks {
        rows.push(row(
            "Replaced decoder",
            format!("{}: {}", fallback.decoder_name, fallback.error),
        ));
    }
}

fn add_video_frame(rows: &mut Vec<MediaStatisticsRow>, frame: &VideoFrameDebugInfo) {
    let metadata = &frame.metadata;
    rows.push(row(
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
    rows.push(row(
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
        rows.push(row("Mastering display", format!("{volume}")));
    }
    if let Some(light_levels) = &metadata.color_metadata.content_light_level_information {
        rows.push(row("Light levels", format!("{light_levels}")));
    }
    if let Some(scene_luminance) = metadata.color_metadata.maximum_scene_luminance {
        rows.push(row(
            "Scene peak",
            format!("{} cd/m²", format_f32_with_precision(scene_luminance, 1)),
        ));
    }

    rows.push(row(
        "Output",
        frame
            .surface_format
            .clone()
            .unwrap_or_else(|| "Shared memory".to_owned()),
    ));
}

// Describes how a media element's media is decoded and played, from the element's own state and its playback's
// description of itself.
pub fn describe_media_statistics(
    media_element: &MediaElementState,
    info: &PlaybackDebugInfo,
) -> Vec<MediaStatisticsSection> {
    let mut sections = Vec::new();

    let mut element_section = MediaStatisticsSection {
        title: "Element".to_owned(),
        rows: Vec::new(),
        groups: Vec::new(),
    };
    element_section.rows.push(row(
        "Ready state",
        ready_state_name(media_element.ready_state).to_owned(),
    ));
    element_section.rows.push(row(
        "Network state",
        network_state_name(media_element.network_state).to_owned(),
    ));
    if let Some(error) = &media_element.error {
        element_section
            .rows
            .push(row("Error", format!("{}: {}", error.code, error.message)));
    }
    let playback_rate = media_element.playback_rate;
    if playback_rate != 1.0 {
        element_section
            .rows
            .push(row("Playback rate", format_f64(playback_rate)));
    }
    if let Some(frame_counts) = media_element.video_frame_counts {
        element_section.rows.push(row(
            "Frames",
            format!(
                "{} total, {} dropped",
                frame_counts.presented.wrapping_add(frame_counts.dropped),
                frame_counts.dropped
            ),
        ));
    }
    if let Some(output) = &info.audio_output {
        if let Some(disabled_reason) = &output.disabled_reason {
            element_section
                .rows
                .push(row("Audio output", format!("Disabled: {disabled_reason}")));
        } else if let Some(stream_name) = &output.stream_name {
            let mut value = stream_name.clone();
            if let Some(stream_sample_specification) = &output.stream_sample_specification {
                value = format!("{value}, {stream_sample_specification}");
            }
            element_section.rows.push(row("Audio output", value));
        } else {
            element_section.rows.push(row("Audio output", "Opening".to_owned()));
        }
    }
    sections.push(element_section);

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
                group
                    .rows
                    .push(row("Decoded", format!("{decoded_sample_specification}")));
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
