/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The statistics of a media element, which describe how its media is decoded and played, for people diagnosing
//! playback.

use core::ffi::c_void;

use ak::float_format::format_f64;
use libmedia_rust::playback_debug_info::PlaybackDebugInfo;
use libmediaclient_rust::media_statistics::MediaStatisticsRow;
use libmediaclient_rust::media_statistics::MediaStatisticsSection;
use libmediaclient_rust::media_statistics::describe_audio_output;
use libmediaclient_rust::media_statistics::describe_demuxers;
use libmediaclient_rust::remote_playback_manager::RemotePlaybackManager;

use crate::dom::bindings::MediaNumber;
use crate::dom::bindings::media_number;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::html::media::HAVE_CURRENT_DATA;
use crate::html::media::HAVE_ENOUGH_DATA;
use crate::html::media::HAVE_FUTURE_DATA;
use crate::html::media::HAVE_METADATA;
use crate::html::media::HAVE_NOTHING;
use crate::html::media::MEDIA_ERROR_NONE;
use crate::html::media::NETWORK_EMPTY;
use crate::html::media::NETWORK_IDLE;
use crate::html::media::NETWORK_LOADING;
use crate::html::media::NETWORK_NO_SOURCE;
use crate::html::media::media_core;
use crate::html::media::media_element;
use crate::html::media::playback_manager;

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

fn row(label: &str, value: String) -> MediaStatisticsRow {
    MediaStatisticsRow {
        label: label.to_owned(),
        value,
    }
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
    element_section.rows.extend(describe_audio_output(info));

    let mut sections = vec![element_section];
    sections.extend(describe_demuxers(info));
    sections
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaStatisticsEntry {
    // The title of a section, whose rows and groups follow it.
    Section,
    // The title of a group of the latest section, whose rows follow it.
    Group,
    // A label and its value, in the latest group, or in the latest section if it has no group yet.
    Row,
}

// Hands C++ the statistics of `element`, a media element, an entry at a time, in order. The error message is read while
// the element has an error, and the frame counts for a video element only. The element must be live, the error message
// a live string, and the call made on the main thread.
#[allow(clippy::missing_safety_doc)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_media_describe_statistics(
    element: &NodeCell,
    error_message: usize,
    presented_video_frame_count: u64,
    dropped_video_frame_count: u64,
    context: *mut c_void,
    receive: unsafe extern "C" fn(*mut c_void, MediaStatisticsEntry, ak::Span<'_, u8>, ak::Span<'_, u8>),
) {
    // SAFETY: Guaranteed by the caller.
    let playback_rate = unsafe { media_number(element, MediaNumber::PlaybackRate) };
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { media_element(element) };
    let core = media_core(&element);

    let error_code = core.error_code.get();
    let error = (error_code != MEDIA_ERROR_NONE).then(|| {
        // SAFETY: Guaranteed by the caller.
        let message = unsafe { ak::Utf16String::from_raw_borrowed(error_message) };
        MediaElementError {
            code: error_code,
            message: String::from_utf16_lossy(&message.to_utf16()),
        }
    });
    let is_video = element.class_id().is_a(NodeClassId::HTMLVideoElement);
    let media_element_state = MediaElementState {
        ready_state: core.ready_state.get(),
        network_state: core.network_state.get(),
        error,
        playback_rate,
        video_frame_counts: is_video.then_some(VideoFrameCounts {
            presented: presented_video_frame_count,
            dropped: dropped_video_frame_count,
        }),
    };
    let playback_manager = playback_manager(&mut main_thread, element);
    let latest_debug_info = playback_manager
        .as_deref()
        .map(RemotePlaybackManager::latest_debug_info);
    let sections = describe_media_statistics(
        &media_element_state,
        latest_debug_info.as_deref().and_then(Option::as_ref),
    );

    let hand_over = |entry: MediaStatisticsEntry, first: &str, second: &str| {
        // SAFETY: The caller keeps the context alive for the call, and the strings outlive each call of the receiver.
        unsafe {
            receive(
                context,
                entry,
                ak::Span::new(first.as_bytes()),
                ak::Span::new(second.as_bytes()),
            );
        }
    };
    for section in &sections {
        hand_over(MediaStatisticsEntry::Section, &section.title, "");
        for row in &section.rows {
            hand_over(MediaStatisticsEntry::Row, &row.label, &row.value);
        }
        for group in &section.groups {
            hand_over(MediaStatisticsEntry::Group, &group.title, "");
            for row in &group.rows {
                hand_over(MediaStatisticsEntry::Row, &row.label, &row.value);
            }
        }
    }
}

#[cfg(test)]
mod tests;
