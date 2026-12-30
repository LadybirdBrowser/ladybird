/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The statistics of a media element, which describe how its media is decoded and played, for people diagnosing
//! playback.

use ak::float_format::format_f64;
use libmedia_rust::playback_debug_info::PlaybackDebugInfo;
use libmediaclient_rust::media_statistics::MediaStatisticsRow;
use libmediaclient_rust::media_statistics::MediaStatisticsSection;
use libmediaclient_rust::media_statistics::describe_audio_output;
use libmediaclient_rust::media_statistics::describe_demuxers;
use libmediaclient_rust::remote_playback_manager::RemotePlaybackManager;

use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::html::html_video_element::playback_quality_values;
use crate::html::media::HAVE_CURRENT_DATA;
use crate::html::media::HAVE_ENOUGH_DATA;
use crate::html::media::HAVE_FUTURE_DATA;
use crate::html::media::HAVE_METADATA;
use crate::html::media::HAVE_NOTHING;
use crate::html::media::NETWORK_EMPTY;
use crate::html::media::NETWORK_IDLE;
use crate::html::media::NETWORK_LOADING;
use crate::html::media::NETWORK_NO_SOURCE;
use crate::html::media::media_core;
use crate::html::media::playback_manager;
use crate::html::media_data::ops;
use crate::stage::MainThread;

#[derive(Clone, Debug, PartialEq, Eq)]
struct MediaElementError {
    code: u8,
    message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct VideoFrameCounts {
    presented: u64,
    dropped: u64,
}

// What the statistics read of the media element's state.
#[derive(Clone, Debug, PartialEq)]
struct MediaElementState {
    ready_state: u8,
    network_state: u8,
    error: Option<MediaElementError>,
    playback_rate: f64,
    // Set for a video element.
    video_frame_counts: Option<VideoFrameCounts>,
}

fn ready_state_name(ready_state: u8) -> &'static str {
    match ready_state {
        HAVE_NOTHING => "HAVE_NOTHING",
        HAVE_METADATA => "HAVE_METADATA",
        HAVE_CURRENT_DATA => "HAVE_CURRENT_DATA",
        HAVE_FUTURE_DATA => "HAVE_FUTURE_DATA",
        HAVE_ENOUGH_DATA => "HAVE_ENOUGH_DATA",
        _ => unreachable!(),
    }
}

fn network_state_name(network_state: u8) -> &'static str {
    match network_state {
        NETWORK_EMPTY => "NETWORK_EMPTY",
        NETWORK_IDLE => "NETWORK_IDLE",
        NETWORK_LOADING => "NETWORK_LOADING",
        NETWORK_NO_SOURCE => "NETWORK_NO_SOURCE",
        _ => unreachable!(),
    }
}

fn describe_media_statistics(
    media_element: &MediaElementState,
    info: Option<&PlaybackDebugInfo>,
) -> Vec<MediaStatisticsSection> {
    let no_report = PlaybackDebugInfo::default();
    let info = info.unwrap_or(&no_report);

    let mut element_section = MediaStatisticsSection {
        title: "Element".to_owned(),
        rows: Vec::new(),
        groups: Vec::new(),
    };
    element_section.rows.push(MediaStatisticsRow::new(
        "Ready state",
        ready_state_name(media_element.ready_state).to_owned(),
    ));
    element_section.rows.push(MediaStatisticsRow::new(
        "Network state",
        network_state_name(media_element.network_state).to_owned(),
    ));
    if let Some(error) = &media_element.error {
        element_section.rows.push(MediaStatisticsRow::new(
            "Error",
            format!("{}: {}", error.code, error.message),
        ));
    }
    let playback_rate = media_element.playback_rate;
    if playback_rate != 1.0 {
        element_section
            .rows
            .push(MediaStatisticsRow::new("Playback rate", format_f64(playback_rate)));
    }
    if let Some(frame_counts) = media_element.video_frame_counts {
        element_section.rows.push(MediaStatisticsRow::new(
            "Frames",
            format!(
                "{} total, {} dropped",
                frame_counts.presented.wrapping_add(frame_counts.dropped),
                frame_counts.dropped
            ),
        ));
    }
    element_section.rows.extend(describe_audio_output(info));

    let mut sections = vec![element_section];
    sections.extend(describe_demuxers(info));
    sections
}

/// The statistics of `element`, a media element.
pub(super) fn describe(main_thread: &mut MainThread<'_>, element: NodeRef) -> Vec<MediaStatisticsSection> {
    let core = media_core(&element);
    let error = core.error.get().map(|error| MediaElementError {
        code: core.error_code.get(),
        message: String::from_utf16_lossy(&(ops().media_error_message)(error).to_utf16()),
    });
    let is_video = element.class_id().is_a(NodeClassId::HTMLVideoElement);
    let media_element_state = MediaElementState {
        ready_state: core.ready_state.get(),
        network_state: core.network_state.get(),
        error,
        playback_rate: core.effective_playback_rate(),
        video_frame_counts: is_video.then(|| {
            let values = playback_quality_values(main_thread, element);
            VideoFrameCounts {
                presented: values.presented_frames,
                dropped: values.dropped_frames,
            }
        }),
    };
    let playback_manager = playback_manager(main_thread, element);
    let latest_debug_info = playback_manager
        .as_deref()
        .map(RemotePlaybackManager::latest_debug_info);
    describe_media_statistics(
        &media_element_state,
        latest_debug_info.as_deref().and_then(Option::as_ref),
    )
}

/// The statistics as the text to copy.
pub(super) fn as_text(sections: &[MediaStatisticsSection]) -> String {
    fn push_rows(text: &mut String, indentation: &str, rows: &[MediaStatisticsRow]) {
        for row in rows {
            text.extend([indentation, &row.label, ": ", &row.value, "\n"]);
        }
    }

    let mut text = String::new();
    for section in sections {
        text.extend([&section.title, "\n"]);
        push_rows(&mut text, "  ", &section.rows);
        for group in &section.groups {
            text.extend(["  ", &group.title, "\n"]);
            push_rows(&mut text, "    ", &group.rows);
        }
    }
    text
}

#[cfg(test)]
mod tests;
