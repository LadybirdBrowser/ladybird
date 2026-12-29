/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use libmedia_rust::playback_debug_info::{AudioOutputDebugInfo, DemuxerDebugInfo};

fn idle_element() -> MediaElementState {
    MediaElementState {
        ready_state: HAVE_NOTHING,
        network_state: NETWORK_EMPTY,
        error: None,
        playback_rate: 1.0,
        video_frame_counts: None,
    }
}

#[test]
fn an_element_without_playback_has_only_its_states() {
    let sections = describe_media_statistics(&idle_element(), None);
    assert_eq!(
        sections,
        [MediaStatisticsSection {
            title: "Element".to_owned(),
            rows: vec![
                MediaStatisticsRow::new("Ready state", "HAVE_NOTHING".to_owned()),
                MediaStatisticsRow::new("Network state", "NETWORK_EMPTY".to_owned()),
            ],
            groups: Vec::new(),
        }]
    );
}

#[test]
fn every_state_has_its_name() {
    let states = [
        (HAVE_NOTHING, NETWORK_EMPTY, "HAVE_NOTHING", "NETWORK_EMPTY"),
        (HAVE_METADATA, NETWORK_IDLE, "HAVE_METADATA", "NETWORK_IDLE"),
        (
            HAVE_CURRENT_DATA,
            NETWORK_LOADING,
            "HAVE_CURRENT_DATA",
            "NETWORK_LOADING",
        ),
        (
            HAVE_FUTURE_DATA,
            NETWORK_NO_SOURCE,
            "HAVE_FUTURE_DATA",
            "NETWORK_NO_SOURCE",
        ),
    ];
    for (ready_state, network_state, ready_state_name, network_state_name) in states {
        let element = MediaElementState {
            ready_state,
            network_state,
            ..idle_element()
        };
        let sections = describe_media_statistics(&element, None);
        assert_eq!(sections[0].rows[0].value, ready_state_name);
        assert_eq!(sections[0].rows[1].value, network_state_name);
    }
    let element = MediaElementState {
        ready_state: HAVE_ENOUGH_DATA,
        ..idle_element()
    };
    let sections = describe_media_statistics(&element, None);
    assert_eq!(sections[0].rows[0].value, "HAVE_ENOUGH_DATA");
}

#[test]
fn playback_rates_are_formatted_in_their_shortest_form() {
    for (playback_rate, expected) in [
        (0.5, "0.5"),
        (2.0, "2"),
        (1.25, "1.25"),
        (1.0 / 3.0, "0.3333333333333333"),
        (0.0, "0"),
    ] {
        let element = MediaElementState {
            playback_rate,
            ..idle_element()
        };
        let sections = describe_media_statistics(&element, None);
        assert_eq!(
            sections[0].rows[2],
            MediaStatisticsRow::new("Playback rate", expected.to_owned())
        );
    }
}

#[test]
fn a_playing_video_is_described_by_its_element_its_audio_output_and_its_sources() {
    let element = MediaElementState {
        ready_state: HAVE_ENOUGH_DATA,
        network_state: NETWORK_IDLE,
        error: Some(MediaElementError {
            code: 3,
            message: "Decoding failed".to_owned(),
        }),
        playback_rate: 1.5,
        video_frame_counts: Some(VideoFrameCounts {
            presented: 120,
            dropped: 3,
        }),
    };
    let info = PlaybackDebugInfo {
        demuxers: vec![DemuxerDebugInfo {
            name: "Matroska".to_owned(),
            ..DemuxerDebugInfo::default()
        }],
        audio_output: Some(AudioOutputDebugInfo {
            stream_name: Some("Speakers".to_owned()),
            ..AudioOutputDebugInfo::default()
        }),
    };

    let sections = describe_media_statistics(&element, Some(&info));
    assert_eq!(
        sections[0].rows,
        [
            ("Ready state", "HAVE_ENOUGH_DATA"),
            ("Network state", "NETWORK_IDLE"),
            ("Error", "3: Decoding failed"),
            ("Playback rate", "1.5"),
            ("Frames", "123 total, 3 dropped"),
            ("Audio output", "Speakers"),
        ]
        .map(|(label, value)| MediaStatisticsRow::new(label, value.to_owned()))
    );
    assert_eq!(sections[1..], describe_demuxers(&info));
}
