/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use ak::time::Duration;
use libaudio_rust::channel_map::ChannelMap;
use libaudio_rust::sample_specification::SampleSpecification;
use libipc_rust::wire::Utf16String;
use libmedia_rust::codec_parameters::parse_codec_parameters_string;
use libmedia_rust::color::coding_independent_code_points::{
    CodingIndependentCodePoints, ColorPrimaries, MatrixCoefficients, TransferCharacteristics, VideoFullRangeFlag,
};
use libmedia_rust::color::color_metadata::{Chromaticity, ContentLightLevelInformation, MasteringDisplayColorVolume};
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory};
use libmedia_rust::gfx::IntSize;
use libmedia_rust::playback_debug_info::{
    AudioOutputDebugInfo, AudioTrackDebugInfo, DemuxerDebugInfo, VideoTrackDebugInfo,
};
use libmedia_rust::subsampling::Subsampling;
use libmedia_rust::time_ranges::{Range, TimeRanges, TrackBufferedRanges};
use libmedia_rust::track::Kind;
use libmedia_rust::track_type::TrackType;

fn track(r#type: TrackType, identifier: usize) -> Track {
    Track::new(
        r#type,
        identifier,
        Kind::Main,
        Utf16String::from(""),
        Utf16String::from(""),
    )
}

fn time_ranges(ranges: &[(i64, i64)]) -> TimeRanges {
    TimeRanges::from_ranges(
        &ranges
            .iter()
            .map(|(start, end)| Range {
                start: Duration::from_microseconds(*start),
                end: Duration::from_microseconds(*end),
            })
            .collect::<Vec<_>>(),
    )
}

fn as_text(sections: &[MediaStatisticsSection]) -> String {
    let mut text = String::new();
    for section in sections {
        text.push_str(&format!("{}\n", section.title));
        for row in &section.rows {
            text.push_str(&format!("  {}: {}\n", row.label, row.value));
        }
        for group in &section.groups {
            text.push_str(&format!("  {}\n", group.title));
            for row in &group.rows {
                text.push_str(&format!("    {}: {}\n", row.label, row.value));
            }
        }
    }
    text
}

fn idle_element() -> MediaElementState {
    MediaElementState {
        ready_state: ReadyState::HaveNothing,
        network_state: NetworkState::Empty,
        error: None,
        playback_rate: 1.0,
        video_frame_counts: None,
    }
}

#[test]
fn an_element_without_playback_has_only_its_states() {
    let sections = describe_media_statistics(&idle_element(), &PlaybackDebugInfo::default());
    assert_eq!(
        sections,
        [MediaStatisticsSection {
            title: "Element".to_owned(),
            rows: vec![
                MediaStatisticsRow {
                    label: "Ready state".to_owned(),
                    value: "HAVE_NOTHING".to_owned(),
                },
                MediaStatisticsRow {
                    label: "Network state".to_owned(),
                    value: "NETWORK_EMPTY".to_owned(),
                },
            ],
            groups: Vec::new(),
        }]
    );
}

#[test]
fn every_state_has_its_name() {
    let states = [
        (
            ReadyState::HaveNothing,
            NetworkState::Empty,
            "HAVE_NOTHING",
            "NETWORK_EMPTY",
        ),
        (
            ReadyState::HaveMetadata,
            NetworkState::Idle,
            "HAVE_METADATA",
            "NETWORK_IDLE",
        ),
        (
            ReadyState::HaveCurrentData,
            NetworkState::Loading,
            "HAVE_CURRENT_DATA",
            "NETWORK_LOADING",
        ),
        (
            ReadyState::HaveFutureData,
            NetworkState::NoSource,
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
        let sections = describe_media_statistics(&element, &PlaybackDebugInfo::default());
        assert_eq!(sections[0].rows[0].value, ready_state_name);
        assert_eq!(sections[0].rows[1].value, network_state_name);
    }
    let element = MediaElementState {
        ready_state: ReadyState::HaveEnoughData,
        ..idle_element()
    };
    let sections = describe_media_statistics(&element, &PlaybackDebugInfo::default());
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
        let sections = describe_media_statistics(&element, &PlaybackDebugInfo::default());
        assert_eq!(
            sections[0].rows[2],
            MediaStatisticsRow {
                label: "Playback rate".to_owned(),
                value: expected.to_owned(),
            }
        );
    }
}

#[test]
fn the_audio_output_is_described_by_its_state() {
    let describe_output = |output: AudioOutputDebugInfo| {
        let info = PlaybackDebugInfo {
            demuxers: Vec::new(),
            audio_output: Some(output),
        };
        let sections = describe_media_statistics(&idle_element(), &info);
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].rows.len(), 3);
        assert_eq!(sections[0].rows[2].label, "Audio output");
        sections[0].rows[2].value.clone()
    };
    assert_eq!(describe_output(AudioOutputDebugInfo::default()), "Opening");
    assert_eq!(
        describe_output(AudioOutputDebugInfo {
            stream_name: Some("Speakers".to_owned()),
            stream_sample_specification: None,
            disabled_reason: None,
        }),
        "Speakers"
    );
    assert_eq!(
        describe_output(AudioOutputDebugInfo {
            stream_name: Some("Speakers".to_owned()),
            stream_sample_specification: Some(SampleSpecification::new(44100, ChannelMap::stereo())),
            disabled_reason: None,
        }),
        "Speakers, 44.1 kHz, stereo"
    );
    assert_eq!(
        describe_output(AudioOutputDebugInfo {
            stream_name: Some("Speakers".to_owned()),
            stream_sample_specification: None,
            disabled_reason: Some("No device".to_owned()),
        }),
        "Disabled: No device"
    );
}

#[test]
fn a_playing_video_is_described_by_its_element_its_sources_and_their_tracks() {
    let element = MediaElementState {
        ready_state: ReadyState::HaveEnoughData,
        network_state: NetworkState::Idle,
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

    let scan_state = DemuxerScanState {
        track_buffered_ranges: vec![
            TrackBufferedRanges {
                track_identifier: 2,
                time_ranges: time_ranges(&[(0, 20_000_000)]),
                reached_end_of_stream: false,
            },
            TrackBufferedRanges {
                track_identifier: 1,
                time_ranges: time_ranges(&[(0, 10_500_000), (12_000_000, 20_033_333)]),
                reached_end_of_stream: true,
            },
        ],
        ..DemuxerScanState::default()
    };

    let mut video_decoding = TrackDecodingDebugInfo {
        codec: parse_codec_parameters_string("vp09.02.10.10.01.09.16.09.00"),
        decoder_name: Some("libvpx".to_owned()),
        fallbacks: Vec::new(),
        is_suspended: false,
    };
    video_decoding.record_fallback(
        "VideoToolbox".to_owned(),
        DecoderError::with_description(DecoderErrorCategory::NotImplemented, "Unsupported profile"),
    );
    let mut last_frame = VideoFrameDebugInfo::default();
    last_frame.metadata.size = IntSize::new(1920, 1080);
    last_frame.metadata.bit_depth = 10;
    last_frame.metadata.subsampling = Subsampling::new(true, true);
    last_frame.metadata.color_metadata.cicp = CodingIndependentCodePoints::new(
        ColorPrimaries::BT2020,
        TransferCharacteristics::SMPTE2084,
        MatrixCoefficients::BT2020NonConstantLuminance,
        VideoFullRangeFlag::Studio,
    );
    last_frame.metadata.color_metadata.mastering_display_color_volume = Some(MasteringDisplayColorVolume {
        red: Chromaticity { x: 0.708, y: 0.292 },
        green: Chromaticity { x: 0.17, y: 0.797 },
        blue: Chromaticity { x: 0.131, y: 0.046 },
        white_point: Chromaticity { x: 0.3127, y: 0.329 },
        maximum_luminance: 1000.0,
        minimum_luminance: 0.0001,
    });
    last_frame.metadata.color_metadata.content_light_level_information = Some(ContentLightLevelInformation {
        maximum_content_light_level: 1000,
        maximum_frame_average_light_level: 0,
    });
    last_frame.metadata.color_metadata.maximum_scene_luminance = Some(203.45);
    last_frame.surface_format = Some("IOSurface x420".to_owned());

    let info = PlaybackDebugInfo {
        demuxers: vec![
            DemuxerDebugInfo {
                name: "Matroska".to_owned(),
                scan_state,
                video_tracks: vec![VideoTrackDebugInfo {
                    track: track(TrackType::Video, 1),
                    decoding: video_decoding,
                    last_frame: Some(last_frame),
                }],
                audio_tracks: vec![AudioTrackDebugInfo {
                    track: track(TrackType::Audio, 2),
                    decoding: TrackDecodingDebugInfo {
                        codec: parse_codec_parameters_string("opus"),
                        decoder_name: None,
                        fallbacks: Vec::new(),
                        is_suspended: true,
                    },
                    decoded_sample_specification: Some(SampleSpecification::new(48000, ChannelMap::surround_5_1())),
                }],
            },
            DemuxerDebugInfo {
                name: "MP4".to_owned(),
                scan_state: DemuxerScanState::default(),
                video_tracks: vec![VideoTrackDebugInfo {
                    track: track(TrackType::Video, 3),
                    decoding: TrackDecodingDebugInfo::default(),
                    last_frame: Some(VideoFrameDebugInfo::default()),
                }],
                audio_tracks: Vec::new(),
            },
        ],
        audio_output: Some(AudioOutputDebugInfo {
            stream_name: Some("Speakers".to_owned()),
            stream_sample_specification: Some(SampleSpecification::new(48000, ChannelMap::stereo())),
            disabled_reason: None,
        }),
    };

    let sections = describe_media_statistics(&element, &info);
    assert_eq!(sections.len(), 3);
    assert_eq!(as_text(&sections), EXPECTED_PLAYING_VIDEO);
}

const EXPECTED_PLAYING_VIDEO: &str = concat!(
    "Element\n",
    "  Ready state: HAVE_ENOUGH_DATA\n",
    "  Network state: NETWORK_IDLE\n",
    "  Error: 3: Decoding failed\n",
    "  Playback rate: 1.5\n",
    "  Frames: 123 total, 3 dropped\n",
    "  Audio output: Speakers, 48 kHz, stereo\n",
    "Matroska\n",
    "  Video track 1\n",
    "    Codec: vp09.02.10.10.01.09.16.09.00\n",
    "    Decoder: libvpx\n",
    "    Replaced decoder: VideoToolbox: [DecoderError] (NotImplemented): Unsupported profile\n",
    "    Frame: 1920x1080, 10-bit 4:2:0\n",
    "    Color: BT.2020 primaries, PQ transfer, BT.2020 (NCL) matrix, Studio range\n",
    "    Mastering display: R (0.708, 0.292) G (0.17, 0.797) B (0.131, 0.046) WP (0.3127, 0.329), 0.0001-1000 cd/m²\n",
    "    Light levels: MaxCLL 1000 cd/m², MaxFALL unknown\n",
    "    Scene peak: 203.4 cd/m²\n",
    "    Output: IOSurface x420\n",
    "    Buffered: [0-10.5, 12-20.033333], at end\n",
    "  Audio track 2\n",
    "    Codec: opus\n",
    "    Decoder: suspended\n",
    "    Decoded: 48 kHz, 5.1\n",
    "    Buffered: [0-20]\n",
    "MP4\n",
    "  Video track 3\n",
    "    Decoder: none\n",
    "    Frame: 0x0, 0-bit 4:4:4\n",
    "    Color: Unspecified primaries, Unspecified transfer, Unspecified matrix, Unspecified range\n",
    "    Output: Shared memory\n",
);
