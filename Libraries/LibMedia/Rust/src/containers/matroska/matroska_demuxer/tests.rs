/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::containers::matroska::document::{
    AudioTrack, VideoTrack, codec_id_from_matroska_track_entry, track_has_alpha_in_block_additions,
};
use crate::frame_flags::{FrameFlags, has_flag};
use crate::incrementally_populated_stream::IncrementallyPopulatedStream;
use crate::test_support::read_test_file;
use crate::test_support::streams::TransientlyAbortingStream;
use libipc_rust::wire::Utf8String;

fn codec_id_for_pcm_track(matroska_codec_id: &str, bit_depth: u64) -> CodecID {
    let mut track_entry = TrackEntry::default();
    track_entry.set_codec_id(Utf8String::from(matroska_codec_id));
    track_entry.set_audio_track(AudioTrack {
        bit_depth,
        ..Default::default()
    });
    codec_id_from_matroska_track_entry(&track_entry)
}

fn create_demuxer(stream: Arc<dyn MediaStream>) -> DecoderErrorOr<Arc<dyn Demuxer>> {
    MatroskaDemuxer::from_stream(&stream)
}

#[test]
fn pcm_codec_ids() {
    assert_eq!(codec_id_for_pcm_track("A_PCM/FLOAT/IEEE", 32), CodecID::F32LE);
    assert_eq!(codec_id_for_pcm_track("A_PCM/FLOAT/IEEE", 64), CodecID::Unknown);

    assert_eq!(codec_id_for_pcm_track("A_PCM/INT/BIG", 8), CodecID::U8);
    assert_eq!(codec_id_for_pcm_track("A_PCM/INT/BIG", 16), CodecID::Unknown);

    assert_eq!(codec_id_for_pcm_track("A_PCM/INT/LIT", 8), CodecID::U8);
    assert_eq!(codec_id_for_pcm_track("A_PCM/INT/LIT", 16), CodecID::S16LE);
    assert_eq!(codec_id_for_pcm_track("A_PCM/INT/LIT", 24), CodecID::S24LE);
    assert_eq!(codec_id_for_pcm_track("A_PCM/INT/LIT", 32), CodecID::S32LE);
    assert_eq!(codec_id_for_pcm_track("A_PCM/INT/LIT", 20), CodecID::Unknown);

    assert_eq!(codec_id_for_pcm_track("A_PCM/FLOAT/IEEE", 0), CodecID::Unknown);
    assert_eq!(codec_id_for_pcm_track("A_PCM/INT/BIG", 0), CodecID::Unknown);
    assert_eq!(codec_id_for_pcm_track("A_PCM/INT/LIT", 0), CodecID::Unknown);
}

// Demuxes a file's video track over and over, each time with a different one of the reads from its first frame onward
// aborted, and hands every frame that comes out to the check. A frame is asked for again after an aborted read.
fn demux_with_each_read_aborted_in_turn(path: &str, expected_frame_count: usize, check_frame: impl Fn(&CodedFrame)) {
    let file_data = read_test_file(path);

    let first_frame_position;
    {
        let stream = IncrementallyPopulatedStream::create_from_data(&file_data);
        let demuxer = create_demuxer(stream).unwrap();
        let track = demuxer.get_preferred_track_for_type(TrackType::Video).unwrap().unwrap();
        let mut context = demuxer.create_context_for_track(&track).unwrap();
        let first_sample = context.get_next_sample_for_track().unwrap();
        first_frame_position = file_data
            .windows(first_sample.data().len())
            .position(|window| window == first_sample.data())
            .unwrap();
    }

    const READS_TO_ABORT_IN_TURN: usize = 400;
    let mut frames_asked_for_again: usize = 0;
    for read_count_before_abort in 0..READS_TO_ABORT_IN_TURN {
        let stream =
            TransientlyAbortingStream::create(file_data.clone(), first_frame_position, read_count_before_abort);
        // Opening the file reads past the first frame too, and a read aborted then leaves nothing to check here.
        let demuxer_or_error = create_demuxer(stream);
        let Ok(demuxer) = demuxer_or_error else {
            continue;
        };
        let track_or_error = demuxer.get_preferred_track_for_type(TrackType::Video);
        let Ok(Some(track)) = track_or_error else {
            continue;
        };
        let Ok(mut context) = demuxer.create_context_for_track(&track) else {
            continue;
        };

        let mut frame_count: usize = 0;
        let mut last_timestamp: Option<Duration> = None;
        loop {
            let sample = context.get_next_sample_for_track();
            let sample = match sample {
                Ok(sample) => sample,
                Err(error) => {
                    if error.category() == DecoderErrorCategory::Aborted {
                        frames_asked_for_again += 1;
                        continue;
                    }
                    assert_eq!(error.category(), DecoderErrorCategory::EndOfStream);
                    break;
                }
            };
            frame_count += 1;
            if let Some(last_timestamp) = last_timestamp {
                assert!(sample.presentation_timestamp() > last_timestamp);
            }
            last_timestamp = Some(sample.presentation_timestamp());
            check_frame(&sample);
        }
        assert_eq!(frame_count, expected_frame_count);
    }
    // The reads that frames are made of were among those aborted.
    assert!(frames_asked_for_again > 0);
}

#[test]
fn a_frame_keeps_what_its_block_additions_say_when_reading_them_is_aborted() {
    let mut frame_count: usize = 0;
    {
        let stream =
            IncrementallyPopulatedStream::create_from_data(&read_test_file("./vp9_hdr10_plus_in_block_additions.webm"));
        let demuxer = create_demuxer(stream).unwrap();
        let track = demuxer.get_preferred_track_for_type(TrackType::Video).unwrap().unwrap();
        let mut context = demuxer.create_context_for_track(&track).unwrap();
        while let Ok(sample) = context.get_next_sample_for_track() {
            assert!(sample.maximum_scene_luminance().is_some());
            frame_count += 1;
        }
    }

    demux_with_each_read_aborted_in_turn("./vp9_hdr10_plus_in_block_additions.webm", frame_count, |frame| {
        assert!(frame.maximum_scene_luminance().is_some());
    });
}

fn first_codec_configuration(path: &str) -> Box<[u8]> {
    let stream = IncrementallyPopulatedStream::create_from_data(&read_test_file(path));
    let demuxer = create_demuxer(stream).unwrap();
    let track = demuxer.get_preferred_track_for_type(TrackType::Audio).unwrap();
    assert!(track.is_some());
    let mut context = demuxer.create_context_for_track(&track.unwrap()).unwrap();

    let sample = context.get_next_sample_for_track().unwrap();
    let configuration = sample.new_codec_configuration();
    assert!(configuration.is_some());
    Box::from(configuration.unwrap())
}

// A track whose codec ID names the profile may carry no CodecPrivate, leaving the configuration to be rebuilt
// from the ID and the track's sample rate and channel count.
#[test]
fn aac_configuration_is_rebuilt_for_tracks_without_codec_private_data() {
    let low_complexity = first_codec_configuration("./aac_lc_legacy_codec_id_in_matroska.mka");
    assert_eq!(low_complexity, first_codec_configuration("./aac_lc_in_matroska.mka"));

    let spectral_band_replication = first_codec_configuration("./he_aac_legacy_codec_id_in_matroska.mka");
    assert_eq!(
        spectral_band_replication,
        first_codec_configuration("./he_aac_in_matroska.mka")
    );
}

#[test]
fn seek_past_eos() {
    let stream = IncrementallyPopulatedStream::create_from_data(&read_test_file("./vfr.mkv"));
    let demuxer = create_demuxer(stream).unwrap();

    let optional_track = demuxer.get_preferred_track_for_type(TrackType::Video).unwrap();
    assert!(optional_track.is_some());
    let track = optional_track.unwrap();
    let mut context = demuxer.create_context_for_track(&track).unwrap();

    let mut last_timestamp = Duration::default();
    loop {
        let sample_result = context.get_next_sample_for_track();
        match sample_result {
            Ok(sample) => last_timestamp = sample.presentation_timestamp(),
            Err(error) => {
                assert_eq!(error.category(), DecoderErrorCategory::EndOfStream);
                break;
            }
        }
    }
    assert_eq!(last_timestamp, Duration::from_milliseconds(30126));

    let seek_time = Duration::from_milliseconds(31000);
    let seek_result = context
        .seek_to_most_recent_keyframe(seek_time, DemuxerSeekOptions::None)
        .unwrap();
    assert_eq!(seek_result, DemuxerSeekResult::KeptCurrentPosition);
    let sample_result_after_seek = context.get_next_sample_for_track();
    assert!(sample_result_after_seek.is_err());
    assert_eq!(
        sample_result_after_seek.err().unwrap().category(),
        DecoderErrorCategory::EndOfStream
    );
}

#[test]
fn the_demuxer_tells_webm_apart_from_other_matroska() {
    let name_of_demuxer_for = |path: &str| {
        let stream = IncrementallyPopulatedStream::create_from_data(&read_test_file(path));
        create_demuxer(stream).unwrap().name()
    };
    assert_eq!(name_of_demuxer_for("./vp9_in_webm.webm"), "WebM Demuxer");
    assert_eq!(name_of_demuxer_for("./avc_in_matroska.mkv"), "Matroska Demuxer");
}

#[test]
fn frames_of_a_track_with_alpha_carry_the_alpha_of_their_block_additions() {
    let stream = IncrementallyPopulatedStream::create_from_data(&read_test_file("./vp9_alpha_ramp.webm"));
    let demuxer = create_demuxer(stream).unwrap();
    let track = demuxer.get_preferred_track_for_type(TrackType::Video).unwrap().unwrap();
    let mut context = demuxer.create_context_for_track(&track).unwrap();

    let mut frame_count: usize = 0;
    while let Ok(sample) = context.get_next_sample_for_track() {
        frame_count += 1;
        assert!(has_flag(sample.flags(), FrameFlags::AlphaIsCodedBesidePictures));
        let alpha_data = sample.alpha_data();
        assert!(alpha_data.is_some());
        // VP9 Bitstream Specification v0.6, 6.2 and 7.2: the alpha is a VP9 frame, whose leading frame_marker is 2.
        if let Some(alpha_data) = alpha_data {
            assert_eq!(alpha_data[0] >> 6, 0b10);
        }
    }
    assert_eq!(frame_count, 10);
}

#[test]
fn a_frame_keeps_its_alpha_when_reading_it_is_aborted() {
    demux_with_each_read_aborted_in_turn("./vp9_alpha_ramp.webm", 10, |frame| {
        assert!(frame.alpha_data().is_some());
    });
}

#[test]
fn only_the_codecs_that_define_alpha_in_block_additions_are_taken_to_have_it() {
    let has_alpha = |matroska_codec_id: &str, says_block_additions_hold_alpha: bool| {
        let mut track_entry = TrackEntry::default();
        track_entry.set_codec_id(Utf8String::from(matroska_codec_id));
        let video_track = VideoTrack {
            says_block_additions_hold_alpha,
            ..Default::default()
        };
        track_entry.set_video_track(video_track);
        track_has_alpha_in_block_additions(&track_entry)
    };
    assert!(has_alpha("V_VP8", true));
    assert!(has_alpha("V_VP9", true));
    assert!(!has_alpha("V_VP9", false));
    assert!(!has_alpha("V_AV1", true));
    assert!(!has_alpha("V_MPEGH/ISO/HEVC", true));
    assert!(!has_alpha("V_MPEG4/ISO/AVC", true));
}

#[test]
fn frames_of_a_track_without_alpha_carry_none_from_their_block_additions() {
    // The track's blocks have additions, but nothing says that they are alpha.
    let stream =
        IncrementallyPopulatedStream::create_from_data(&read_test_file("./vp9_hdr10_plus_in_block_additions.webm"));
    let demuxer = create_demuxer(stream).unwrap();
    let track = demuxer.get_preferred_track_for_type(TrackType::Video).unwrap().unwrap();
    let mut context = demuxer.create_context_for_track(&track).unwrap();
    let sample = context.get_next_sample_for_track().unwrap();
    assert!(!has_flag(sample.flags(), FrameFlags::AlphaIsCodedBesidePictures));
    assert!(sample.alpha_data().is_none());
}

#[test]
fn vp9_in_webm_demuxes_and_seeks_to_the_reference_values() {
    let stream = IncrementallyPopulatedStream::create_from_data(&read_test_file("./vp9_in_webm.webm"));
    let demuxer = create_demuxer(stream).unwrap();
    assert_eq!(demuxer.name(), "WebM Demuxer");
    assert_eq!(
        demuxer.total_duration().unwrap(),
        Duration::from_nanoseconds(1028000000)
    );
    assert_eq!(demuxer.earliest_possible_position(), Duration::from_nanoseconds(500000));

    let video_tracks = demuxer.get_tracks_for_type(TrackType::Video).unwrap();
    assert_eq!(video_tracks.len(), 1);
    let video_track = &video_tracks[0];
    assert_eq!(video_track.identifier(), 1);
    assert_eq!(video_track.kind(), crate::track::Kind::Main);
    assert_eq!(video_track.label().0, Vec::<u16>::new());
    assert_eq!(video_track.language().0, "und".encode_utf16().collect::<Vec<_>>());
    assert_eq!(video_track.parsed_codec().codec_id(), CodecID::VP9);
    assert!(!video_track.parsed_codec().has_parameters());
    assert_eq!(video_track.video_data().pixel_width, 854);
    assert_eq!(video_track.video_data().pixel_height, 480);
    let cicp = video_track.video_data().color_metadata.cicp;
    assert_eq!(cicp.color_primaries() as u8, 2);
    assert_eq!(cicp.transfer_characteristics() as u8, 2);
    assert_eq!(cicp.matrix_coefficients() as u8, 2);
    assert_eq!(cicp.video_full_range_flag() as u8, 0);

    let audio_tracks = demuxer.get_tracks_for_type(TrackType::Audio).unwrap();
    assert_eq!(audio_tracks.len(), 1);
    assert_eq!(audio_tracks[0].identifier(), 2);
    assert_eq!(audio_tracks[0].parsed_codec().codec_id(), CodecID::Opus);
    assert!(demuxer.get_tracks_for_type(TrackType::Subtitles).unwrap().is_empty());

    let mut context = demuxer.create_context_for_track(video_track).unwrap();
    let expected_samples: [(i64, usize, FrameFlags); 3] = [
        (11000000, 87867, FrameFlags::Keyframe),
        (51000000, 56301, FrameFlags::None),
        (91000000, 1982, FrameFlags::None),
    ];
    let expect_samples =
        |context: &mut Box<dyn DemuxerTrackReader>, expected: &[(i64, usize, FrameFlags)], configured: bool| {
            for (index, (pts, size, flags)) in expected.iter().enumerate() {
                let sample = context.get_next_sample_for_track().unwrap();
                assert_eq!(sample.presentation_timestamp(), Duration::from_nanoseconds(*pts));
                assert_eq!(sample.decode_timestamp(), Duration::from_nanoseconds(*pts));
                assert_eq!(sample.duration(), Duration::from_nanoseconds(40000000));
                assert_eq!(sample.flags(), *flags);
                assert_eq!(sample.data().len(), *size);
                assert_eq!(sample.new_codec_configuration().is_some(), configured && index == 0);
                if let Some(configuration) = sample.new_codec_configuration() {
                    assert!(configuration.is_empty());
                }
            }
        };

    let target = Duration::from_seconds(-1);
    assert_eq!(
        demuxer.select_fast_seek_target_for_track(video_track, target, SeekMode::FastBefore),
        Duration::from_nanoseconds(11000000)
    );
    assert_eq!(
        demuxer.select_fast_seek_target_for_track(video_track, target, SeekMode::FastAfter),
        target
    );
    assert_eq!(
        context
            .seek_to_most_recent_keyframe(target, DemuxerSeekOptions::None)
            .unwrap(),
        DemuxerSeekResult::MovedPosition
    );
    expect_samples(&mut context, &expected_samples, true);
    assert_eq!(
        context
            .seek_to_most_recent_keyframe(target, DemuxerSeekOptions::Force)
            .unwrap(),
        DemuxerSeekResult::MovedPosition
    );
    expect_samples(&mut context, &expected_samples, false);
    assert_eq!(
        context
            .seek_to_most_recent_keyframe(target, DemuxerSeekOptions::NeedCodecConfiguration)
            .unwrap(),
        DemuxerSeekResult::KeptCurrentPosition
    );
    expect_samples(
        &mut context,
        &[
            (131000000, 1708, FrameFlags::None),
            (171000000, 3800, FrameFlags::None),
            (211000000, 4039, FrameFlags::None),
        ],
        true,
    );
    assert_eq!(
        context
            .seek_to_most_recent_keyframe(
                target,
                DemuxerSeekOptions::Force | DemuxerSeekOptions::NeedCodecConfiguration
            )
            .unwrap(),
        DemuxerSeekResult::MovedPosition
    );
    expect_samples(&mut context, &expected_samples, true);
    assert_eq!(
        demuxer.select_fast_seek_target_for_track(video_track, Duration::zero(), SeekMode::FastBefore),
        Duration::from_nanoseconds(11000000)
    );
    assert_eq!(
        demuxer.select_fast_seek_target_for_track(video_track, Duration::zero(), SeekMode::FastAfter),
        Duration::zero()
    );
    assert_eq!(
        context
            .seek_to_most_recent_keyframe(Duration::zero(), DemuxerSeekOptions::None)
            .unwrap(),
        DemuxerSeekResult::KeptCurrentPosition
    );
}
