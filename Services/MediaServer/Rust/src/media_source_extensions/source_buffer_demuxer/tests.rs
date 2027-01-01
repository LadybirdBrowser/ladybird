/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::tests::ManuallyPumpedEventLoop;
use libipc_rust::wire::Utf16String;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::frame_flags::FrameFlags;
use libmedia_rust::track::Kind;

const FRAME_STORAGE: usize = SourceBufferDemuxer::BUFFERED_BYTES_PER_FRAME;

fn track_of_type(track_type: TrackType, identifier: usize) -> Track {
    Track::new(
        track_type,
        identifier,
        Kind::Main,
        Utf16String::default(),
        Utf16String::default(),
    )
}

fn coded_frame_at(seconds: u64, new_codec_configuration: Option<&[u8]>, codec_id: CodecID) -> CodedFrame {
    let data: Box<[u8]> = Box::new([seconds as u8]);

    let configuration = new_codec_configuration.map(Box::from);

    let timestamp = Duration::from_seconds(seconds as i64);
    CodedFrame::new(
        codec_id,
        timestamp,
        timestamp,
        Duration::from_seconds(1),
        FrameFlags::Keyframe,
        data,
        configuration,
    )
}

fn frame_at(seconds: u64) -> CodedFrame {
    coded_frame_at(seconds, None, CodecID::H264)
}

// Frames at 60 fps whose timestamps are rounded to whole milliseconds while their duration isn't, as in a WebM stream,
// with a keyframe every 120 frames.
// A reader always seeks before its first read.
fn seek_to_start(demuxer: &Arc<SourceBufferDemuxer>, track: &Track) {
    demuxer
        .seek_to_most_recent_keyframe(track, Duration::zero(), DemuxerSeekOptions::None)
        .unwrap();
}

fn rounded_frame_start(index: i64) -> Duration {
    Duration::from_milliseconds((index * 1000 + 30) / 60)
}

const ROUNDED_FRAME_DURATION: Duration = Duration::from_nanoseconds(16_666_667);

fn frame_with_rounded_timestamp(index: i64) -> CodedFrame {
    let data: Box<[u8]> = Box::new([0]);
    let timestamp = rounded_frame_start(index);
    let flags = if index % 120 == 0 {
        FrameFlags::Keyframe
    } else {
        FrameFlags::None
    };
    CodedFrame::new(
        CodecID::VP9,
        timestamp,
        timestamp,
        ROUNDED_FRAME_DURATION,
        flags,
        data,
        None,
    )
}

#[test]
fn clipping_audio_does_not_break_a_contiguous_decode_run() {
    let track = track_of_type(TrackType::Audio, 1);
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));
    let duration = Duration::from_seconds(1);
    let mut first = coded_frame_at(0, Some(&[]), CodecID::AAC);
    first.constrain_output(Duration::from_milliseconds(900)..Duration::max());
    demuxer.add_coded_frame(&track, first);
    let next = CodedFrame::new(
        CodecID::AAC,
        duration,
        duration,
        duration,
        FrameFlags::None,
        Box::new([1]),
        None,
    );
    demuxer.add_coded_frame(&track, next);

    seek_to_start(&demuxer, &track);
    let first = demuxer.get_next_sample_for_track(&track).unwrap();
    assert_eq!(first.presented_duration(), Duration::from_milliseconds(100));
    assert_eq!(
        demuxer.get_next_sample_for_track(&track).unwrap().decode_timestamp(),
        duration
    );
}

#[test]
fn seek_provides_the_active_codec_configuration() {
    let track = track_of_type(TrackType::Video, 1);
    let initial_configuration = [1u8];
    let changed_configuration = [2u8];
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    demuxer.add_coded_frame(&track, coded_frame_at(0, Some(&initial_configuration), CodecID::H264));
    demuxer.add_coded_frame(&track, coded_frame_at(1, Some(&changed_configuration), CodecID::H264));
    demuxer.add_coded_frame(&track, frame_at(10));
    demuxer.add_coded_frame(&track, frame_at(11));

    demuxer
        .seek_to_most_recent_keyframe(&track, Duration::from_milliseconds(11_500), DemuxerSeekOptions::None)
        .unwrap();
    let forward_sample = demuxer.get_next_sample_for_track(&track).unwrap();
    assert_eq!(forward_sample.presentation_timestamp(), Duration::from_seconds(11));
    assert_eq!(
        forward_sample.new_codec_configuration(),
        Some(&changed_configuration[..])
    );

    demuxer
        .seek_to_most_recent_keyframe(&track, Duration::from_milliseconds(500), DemuxerSeekOptions::None)
        .unwrap();
    let backward_sample = demuxer.get_next_sample_for_track(&track).unwrap();
    assert_eq!(backward_sample.presentation_timestamp(), Duration::zero());
    assert_eq!(
        backward_sample.new_codec_configuration(),
        Some(&initial_configuration[..])
    );
}

#[test]
fn the_first_frame_after_a_seek_keeps_its_alpha_discard_and_scene_luminance() {
    let track = track_of_type(TrackType::Video, 1);
    let configuration = [1u8];
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    let mut frame = coded_frame_at(0, Some(&configuration), CodecID::VP9);
    frame.set_alpha_data(Box::new([9, 9]));
    frame.constrain_output(Duration::from_milliseconds(5)..Duration::from_milliseconds(998));
    frame.set_maximum_scene_luminance(Some(400.0));
    demuxer.add_coded_frame(&track, frame);

    seek_to_start(&demuxer, &track);
    let after_seek = demuxer.get_next_sample_for_track(&track).unwrap();
    assert_eq!(after_seek.new_codec_configuration(), Some(&configuration[..]));
    assert_eq!(after_seek.alpha_data(), Some(&[9u8, 9][..]));
    assert_eq!(after_seek.presented_start_timestamp(), Duration::from_milliseconds(5));
    assert_eq!(after_seek.presented_end_timestamp(), Duration::from_milliseconds(998));
    assert_eq!(after_seek.maximum_scene_luminance(), Some(400.0));
}

// Frames one second apart coalesce into a run, so a three second gap starts a new one that is still close
// enough for playback to continue across.
#[test]
fn crossing_into_a_run_with_an_unchanged_configuration_does_not_resend_it() {
    let track = track_of_type(TrackType::Video, 1);
    let initial_configuration = [1u8];
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    demuxer.add_coded_frame(&track, coded_frame_at(0, Some(&initial_configuration), CodecID::H264));
    demuxer.add_coded_frame(&track, frame_at(1));
    demuxer.add_coded_frame(&track, frame_at(4));
    demuxer.add_coded_frame(&track, frame_at(5));

    seek_to_start(&demuxer, &track);
    let first = demuxer.get_next_sample_for_track(&track).unwrap();
    assert_eq!(first.presentation_timestamp(), Duration::zero());
    assert_eq!(first.new_codec_configuration(), Some(&initial_configuration[..]));

    assert_eq!(
        demuxer
            .get_next_sample_for_track(&track)
            .unwrap()
            .presentation_timestamp(),
        Duration::from_seconds(1)
    );

    let across_the_gap = demuxer.get_next_sample_for_track(&track).unwrap();
    assert_eq!(across_the_gap.presentation_timestamp(), Duration::from_seconds(4));
    assert!(across_the_gap.new_codec_configuration().is_none());
}

#[test]
fn crossing_into_a_run_with_a_changed_configuration_sends_it() {
    let track = track_of_type(TrackType::Video, 1);
    let initial_configuration = [1u8];
    let changed_configuration = [2u8];
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    demuxer.add_coded_frame(&track, coded_frame_at(0, Some(&initial_configuration), CodecID::H264));
    demuxer.add_coded_frame(&track, frame_at(1));
    demuxer.add_coded_frame(&track, coded_frame_at(4, Some(&changed_configuration), CodecID::H264));
    demuxer.add_coded_frame(&track, frame_at(5));

    seek_to_start(&demuxer, &track);
    assert_eq!(
        demuxer
            .get_next_sample_for_track(&track)
            .unwrap()
            .new_codec_configuration(),
        Some(&initial_configuration[..])
    );
    assert_eq!(
        demuxer
            .get_next_sample_for_track(&track)
            .unwrap()
            .presentation_timestamp(),
        Duration::from_seconds(1)
    );

    let across_the_gap = demuxer.get_next_sample_for_track(&track).unwrap();
    assert_eq!(across_the_gap.presentation_timestamp(), Duration::from_seconds(4));
    assert_eq!(
        across_the_gap.new_codec_configuration(),
        Some(&changed_configuration[..])
    );
}

#[test]
fn seeking_within_one_configuration_does_not_resend_it() {
    let track = track_of_type(TrackType::Video, 1);
    let initial_configuration = [1u8];
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    demuxer.add_coded_frame(&track, coded_frame_at(0, Some(&initial_configuration), CodecID::H264));
    for second in 1..4 {
        demuxer.add_coded_frame(&track, frame_at(second));
    }

    seek_to_start(&demuxer, &track);
    assert_eq!(
        demuxer
            .get_next_sample_for_track(&track)
            .unwrap()
            .new_codec_configuration(),
        Some(&initial_configuration[..])
    );

    demuxer
        .seek_to_most_recent_keyframe(&track, Duration::from_milliseconds(2_500), DemuxerSeekOptions::None)
        .unwrap();
    let after_seek = demuxer.get_next_sample_for_track(&track).unwrap();
    assert_eq!(after_seek.presentation_timestamp(), Duration::from_seconds(2));
    assert!(after_seek.new_codec_configuration().is_none());
}

#[test]
fn seeking_onto_a_run_head_does_not_resend_its_configuration() {
    let track = track_of_type(TrackType::Video, 1);
    let initial_configuration = [1u8];
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    demuxer.add_coded_frame(&track, coded_frame_at(0, Some(&initial_configuration), CodecID::H264));
    demuxer.add_coded_frame(&track, frame_at(1));
    demuxer.add_coded_frame(&track, frame_at(4));
    demuxer.add_coded_frame(&track, frame_at(5));

    seek_to_start(&demuxer, &track);
    assert_eq!(
        demuxer
            .get_next_sample_for_track(&track)
            .unwrap()
            .new_codec_configuration(),
        Some(&initial_configuration[..])
    );

    demuxer
        .seek_to_most_recent_keyframe(&track, Duration::from_milliseconds(4_500), DemuxerSeekOptions::None)
        .unwrap();
    let at_run_head = demuxer.get_next_sample_for_track(&track).unwrap();
    assert_eq!(at_run_head.presentation_timestamp(), Duration::from_seconds(4));
    assert!(at_run_head.new_codec_configuration().is_none());
}

// A codec that needs no initialization data still announces where a decode sequence begins, so an empty
// configuration has to be told apart from none at all.
#[test]
fn an_empty_configuration_is_delivered_rather_than_treated_as_absent() {
    let track = track_of_type(TrackType::Video, 1);
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    demuxer.add_coded_frame(&track, coded_frame_at(0, Some(&[]), CodecID::H264));
    demuxer.add_coded_frame(&track, frame_at(1));

    demuxer
        .seek_to_most_recent_keyframe(&track, Duration::zero(), DemuxerSeekOptions::None)
        .unwrap();
    let sample = demuxer.get_next_sample_for_track(&track).unwrap();
    assert_eq!(sample.presentation_timestamp(), Duration::zero());
    assert_eq!(sample.new_codec_configuration(), Some(&[][..]));
}

// A consumer that discarded its decoder has no way to ask for the configuration in effect other than this.
#[test]
fn seeking_with_need_codec_configuration_resends_an_unchanged_configuration() {
    let track = track_of_type(TrackType::Video, 1);
    let initial_configuration = [1u8];
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    demuxer.add_coded_frame(&track, coded_frame_at(0, Some(&initial_configuration), CodecID::H264));
    for second in 1..4 {
        demuxer.add_coded_frame(&track, frame_at(second));
    }

    seek_to_start(&demuxer, &track);
    assert_eq!(
        demuxer
            .get_next_sample_for_track(&track)
            .unwrap()
            .new_codec_configuration(),
        Some(&initial_configuration[..])
    );

    demuxer
        .seek_to_most_recent_keyframe(
            &track,
            Duration::from_milliseconds(2_500),
            DemuxerSeekOptions::NeedCodecConfiguration,
        )
        .unwrap();
    let sample = demuxer.get_next_sample_for_track(&track).unwrap();
    assert_eq!(sample.presentation_timestamp(), Duration::from_seconds(2));
    assert_eq!(sample.new_codec_configuration(), Some(&initial_configuration[..]));
}

#[test]
fn evicting_the_first_frame_of_a_run_preserves_its_configuration() {
    let track = track_of_type(TrackType::Video, 1);
    let initial_configuration = [1u8];
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    demuxer.add_coded_frame(&track, coded_frame_at(0, Some(&initial_configuration), CodecID::H264));
    for second in 1..3 {
        demuxer.add_coded_frame(&track, frame_at(second));
    }

    demuxer.take_earliest_groups(&track, 1);

    seek_to_start(&demuxer, &track);
    let sample = demuxer.get_next_sample_for_track(&track).unwrap();
    assert_eq!(sample.presentation_timestamp(), Duration::from_seconds(1));
    assert_eq!(sample.new_codec_configuration(), Some(&initial_configuration[..]));
}

#[test]
fn buffered_bytes_include_the_codec_configurations_that_frames_carry() {
    let track = track_of_type(TrackType::Video, 1);
    let configuration = [0u8; 100];
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    // Each switch of configuration is charged, and so is the copy that starts a new run.
    demuxer.add_coded_frame(&track, coded_frame_at(0, Some(&configuration), CodecID::H264));
    demuxer.add_coded_frame(&track, frame_at(1));
    demuxer.add_coded_frame(&track, coded_frame_at(2, Some(&configuration), CodecID::H264));
    demuxer.add_coded_frame(&track, frame_at(10));
    assert_eq!(demuxer.total_bytes(&track), 4 * (FRAME_STORAGE + 1) + 300);

    // The next frame carries the evicted frame's configuration forward, so the configuration isn't freed.
    assert_eq!(demuxer.take_earliest_groups(&track, 1), FRAME_STORAGE + 1);
    assert_eq!(demuxer.total_bytes(&track), 3 * (FRAME_STORAGE + 1) + 300);

    assert_eq!(demuxer.take_latest_frames(&track, 1), FRAME_STORAGE + 101);
    assert_eq!(demuxer.take_earliest_groups(&track, 1), FRAME_STORAGE + 101);
    assert_eq!(demuxer.take_earliest_groups(&track, 1), FRAME_STORAGE + 101);
    assert_eq!(demuxer.total_bytes(&track), 0);
}

#[test]
fn evictable_bytes_leave_out_the_configuration_that_eviction_moves_forward() {
    let track = track_of_type(TrackType::Video, 1);
    let initial_configuration = [0u8; 100];
    let changed_configuration = [0u8; 50];
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    demuxer.add_coded_frame(&track, coded_frame_at(0, Some(&initial_configuration), CodecID::H264));
    demuxer.add_coded_frame(&track, frame_at(1));
    demuxer.add_coded_frame(&track, coded_frame_at(2, Some(&changed_configuration), CodecID::H264));
    demuxer.add_coded_frame(&track, frame_at(3));
    demuxer.add_coded_frame(&track, frame_at(10));

    // Eviction stops at the frame at 3 seconds, which receives the changed configuration.
    let current_time = Duration::from_seconds(3);
    let evictable_bytes = demuxer.evictable_bytes_when_taking_all_earliest_frames(&track, current_time);
    assert_eq!(evictable_bytes, 3 * (FRAME_STORAGE + 1) + 100);

    let evictable_groups = demuxer.earliest_evictable_groups(&track, current_time, usize::MAX);
    assert_eq!(evictable_groups.len(), 3);
    assert_eq!(
        evictable_groups
            .last()
            .unwrap()
            .bytes_freed_by_evicting_through_this_group,
        evictable_bytes
    );
    assert_eq!(
        demuxer.take_earliest_groups(&track, evictable_groups.len()),
        evictable_bytes
    );
}

// The renderer relies on a count made at an earlier position never exceeding what eviction can free at a later one.
#[test]
fn evictable_bytes_never_shrink_as_the_position_advances() {
    let track = track_of_type(TrackType::Video, 1);
    let initial_configuration = [0u8; 100];
    let changed_configuration = [0u8; 50];
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    demuxer.add_coded_frame(&track, coded_frame_at(0, Some(&initial_configuration), CodecID::H264));
    for seconds in 1..=5 {
        demuxer.add_coded_frame(&track, frame_at(seconds));
    }
    demuxer.add_coded_frame(&track, coded_frame_at(10, Some(&changed_configuration), CodecID::H264));
    for seconds in 11..=13 {
        demuxer.add_coded_frame(&track, frame_at(seconds));
    }

    let mut previous_evictable_bytes: usize = 0;
    for milliseconds in (0..=15_000).step_by(250) {
        let evictable_bytes =
            demuxer.evictable_bytes_when_taking_all_earliest_frames(&track, Duration::from_milliseconds(milliseconds));
        assert!(evictable_bytes >= previous_evictable_bytes);
        previous_evictable_bytes = evictable_bytes;
    }
    assert!(previous_evictable_bytes > 0);
}

#[test]
fn a_reader_seeking_to_the_position_leaves_the_evictable_bytes_unchanged() {
    let track = track_of_type(TrackType::Video, 1);
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));
    for seconds in 0..=3 {
        demuxer.add_coded_frame(&track, frame_at(seconds));
    }
    for seconds in 5..=7 {
        demuxer.add_coded_frame(&track, frame_at(seconds));
    }

    // The position lies in a hole narrow enough that a seek to it plays from the frame at 3 seconds, before the hole.
    let current_time = Duration::from_milliseconds(4_500);
    let evictable_bytes_without_a_reader =
        demuxer.evictable_bytes_when_taking_all_earliest_frames(&track, current_time);
    assert_eq!(evictable_bytes_without_a_reader, 3 * (FRAME_STORAGE + 1));

    demuxer
        .seek_to_most_recent_keyframe(&track, current_time, DemuxerSeekOptions::None)
        .unwrap();
    assert_eq!(
        demuxer.evictable_bytes_when_taking_all_earliest_frames(&track, current_time),
        evictable_bytes_without_a_reader
    );
}

#[test]
fn a_forward_seek_within_a_hole_leaves_the_evictable_bytes_unchanged() {
    let track = track_of_type(TrackType::Video, 1);
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));
    for seconds in 0..=3 {
        demuxer.add_coded_frame(&track, frame_at(seconds));
    }
    for seconds in 5..=7 {
        demuxer.add_coded_frame(&track, frame_at(seconds));
    }

    // The reader has already crossed the hole, so its cursor lies ahead of the position within the hole.
    seek_to_start(&demuxer, &track);
    for seconds in [0, 1, 2, 3, 5] {
        assert_eq!(
            demuxer
                .get_next_sample_for_track(&track)
                .unwrap()
                .presentation_timestamp(),
            Duration::from_seconds(seconds)
        );
    }

    let evictable_bytes_before_the_seek =
        demuxer.evictable_bytes_when_taking_all_earliest_frames(&track, Duration::from_milliseconds(4_200));
    assert_eq!(evictable_bytes_before_the_seek, 3 * (FRAME_STORAGE + 1));

    // A seek further into the hole plays from the frame at 3 seconds again, which eviction must not have counted.
    let seek_target = Duration::from_milliseconds(4_500);
    demuxer
        .seek_to_most_recent_keyframe(&track, seek_target, DemuxerSeekOptions::None)
        .unwrap();
    assert_eq!(
        demuxer.evictable_bytes_when_taking_all_earliest_frames(&track, seek_target),
        evictable_bytes_before_the_seek
    );
}

// Removing the run that the cursor sits in leaves it with no position to jump from, so a later removal that
// would otherwise displace it must not discard that.
#[test]
fn a_pending_reanchor_outranks_a_later_jump() {
    let track = track_of_type(TrackType::Video, 1);
    let initial_configuration = [1u8];
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    demuxer.add_coded_frame(&track, coded_frame_at(0, Some(&initial_configuration), CodecID::H264));
    demuxer.add_coded_frame(&track, frame_at(1));
    for second in 4..7 {
        demuxer.add_coded_frame(&track, frame_at(second));
    }

    seek_to_start(&demuxer, &track);
    assert_eq!(
        demuxer
            .get_next_sample_for_track(&track)
            .unwrap()
            .presentation_timestamp(),
        Duration::zero()
    );

    // The cursor's own run disappears, so it has to be reanchored to where playback had reached.
    demuxer.remove_coded_frames_and_dependants_in_range(&track, Duration::zero(), Duration::from_seconds(2));
    demuxer.add_coded_frame(&track, frame_at(0));

    // A removal that displaces the cursor within the run it now indexes must not cancel that reanchoring.
    demuxer.remove_coded_frames_and_dependants_in_range(&track, Duration::from_seconds(4), Duration::from_seconds(5));

    let sample = demuxer.get_next_sample_for_track(&track).unwrap();
    assert_eq!(sample.presentation_timestamp(), Duration::zero());
}

#[test]
fn removing_a_configuration_change_preserves_it_for_the_remaining_run() {
    let track = track_of_type(TrackType::Video, 1);
    let initial_configuration = [1u8];
    let changed_configuration = [2u8];
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    demuxer.add_coded_frame(&track, coded_frame_at(0, Some(&initial_configuration), CodecID::H264));
    demuxer.add_coded_frame(&track, coded_frame_at(1, Some(&changed_configuration), CodecID::H264));
    demuxer.add_coded_frame(&track, frame_at(2));
    demuxer.add_coded_frame(&track, frame_at(3));

    demuxer.remove_coded_frames_and_dependants_in_range(&track, Duration::from_seconds(1), Duration::from_seconds(2));
    demuxer
        .seek_to_most_recent_keyframe(&track, Duration::from_milliseconds(2_500), DemuxerSeekOptions::None)
        .unwrap();
    let sample = demuxer.get_next_sample_for_track(&track).unwrap();
    assert_eq!(sample.presentation_timestamp(), Duration::from_seconds(2));
    assert_eq!(sample.new_codec_configuration(), Some(&changed_configuration[..]));
}

// A track may only play through the times in which every audio and video track of the SourceBuffer has data.
#[test]
fn a_track_stops_where_another_tracks_data_ends() {
    let video_track = track_of_type(TrackType::Video, 1);
    let audio_track = track_of_type(TrackType::Audio, 2);
    let demuxer = SourceBufferDemuxer::new(&[video_track.clone(), audio_track.clone()]);

    for second in 0..6 {
        demuxer.add_coded_frame(&video_track, frame_at(second));
    }
    for second in 0..3 {
        demuxer.add_coded_frame(&audio_track, coded_frame_at(second, None, CodecID::Opus));
    }

    let buffered = demuxer.buffered_ranges();
    assert_eq!(buffered.size(), 1);
    assert_eq!(buffered[0].end, Duration::from_seconds(3));

    seek_to_start(&demuxer, &video_track);
    for second in 0..3 {
        assert_eq!(
            demuxer
                .get_next_sample_for_track(&video_track)
                .unwrap()
                .presentation_timestamp(),
            Duration::from_seconds(second)
        );
    }

    // The next video frame lies past the audio data, so the read would wait; aborting it shows that it did not
    // deliver the frame.
    demuxer.set_blocking_reads_aborted_for_track(&video_track);
    let blocked_read = demuxer.get_next_sample_for_track(&video_track);
    assert!(blocked_read.is_err());
    assert_eq!(blocked_read.unwrap_err().category(), DecoderErrorCategory::Aborted);
    demuxer.reset_blocking_reads_aborted_for_track(&video_track);

    demuxer.add_coded_frame(&audio_track, coded_frame_at(3, None, CodecID::Opus));
    assert_eq!(
        demuxer
            .get_next_sample_for_track(&video_track)
            .unwrap()
            .presentation_timestamp(),
        Duration::from_seconds(3)
    );
}

#[test]
fn track_buffer_ranges_are_published_once_the_change_batch_ends() {
    let track = track_of_type(TrackType::Video, 1);
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    {
        let _change_batch = ChangeBatch::new(Some(demuxer.clone()));
        for second in [6, 5, 1, 0] {
            demuxer.add_coded_frame(&track, frame_at(second));
        }
        assert!(demuxer.track_buffer_ranges(&track).is_empty());
        assert!(demuxer.buffered_ranges().is_empty());
    }

    let expected_ranges = TimeRanges::from_ranges(&[
        Range {
            start: Duration::from_seconds(0),
            end: Duration::from_seconds(2),
        },
        Range {
            start: Duration::from_seconds(5),
            end: Duration::from_seconds(7),
        },
    ]);
    assert_eq!(demuxer.track_buffer_ranges(&track), expected_ranges);
    assert_eq!(demuxer.buffered_ranges(), expected_ranges);
}

fn keyframe_at(seconds: u64, duration_in_seconds: u64) -> CodedFrame {
    let data: Box<[u8]> = Box::new([0]);
    let timestamp = Duration::from_seconds(seconds as i64);
    CodedFrame::new(
        CodecID::H264,
        timestamp,
        timestamp,
        Duration::from_seconds(duration_in_seconds as i64),
        FrameFlags::Keyframe,
        data,
        None,
    )
}

fn seconds_range(start: u64, end: u64) -> Range {
    Range {
        start: Duration::from_seconds(start as i64),
        end: Duration::from_seconds(end as i64),
    }
}

#[test]
fn removing_a_frame_keeps_the_range_that_an_overlapping_frame_covers() {
    let track = track_of_type(TrackType::Video, 1);
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    demuxer.add_coded_frame(&track, keyframe_at(0, 2));
    demuxer.add_coded_frame(&track, keyframe_at(1, 2));

    demuxer.remove_coded_frames_and_dependants_in_range(&track, Duration::zero(), Duration::from_seconds(1));
    assert_eq!(
        demuxer.track_buffer_ranges(&track),
        TimeRanges::from_ranges(&[seconds_range(1, 3)])
    );
}

#[test]
fn a_longer_frame_bridges_the_gaps_before_it() {
    let track = track_of_type(TrackType::Video, 1);
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    demuxer.add_coded_frame(&track, keyframe_at(0, 1));
    demuxer.add_coded_frame(&track, keyframe_at(5, 1));
    assert_eq!(
        demuxer.track_buffer_ranges(&track),
        TimeRanges::from_ranges(&[seconds_range(0, 1), seconds_range(5, 6)])
    );

    demuxer.add_coded_frame(&track, keyframe_at(20, 3));
    assert_eq!(
        demuxer.track_buffer_ranges(&track),
        TimeRanges::from_ranges(&[seconds_range(0, 6), seconds_range(20, 23)])
    );
}

#[test]
fn removing_the_longest_frame_stops_bridging_the_gaps_it_allowed() {
    let track = track_of_type(TrackType::Video, 1);
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    demuxer.add_coded_frame(&track, keyframe_at(0, 3));
    demuxer.add_coded_frame(&track, keyframe_at(10, 1));
    demuxer.add_coded_frame(&track, keyframe_at(15, 1));
    assert_eq!(
        demuxer.track_buffer_ranges(&track),
        TimeRanges::from_ranges(&[seconds_range(0, 3), seconds_range(10, 16)])
    );

    demuxer.remove_coded_frames_and_dependants_in_range(&track, Duration::zero(), Duration::from_seconds(3));
    assert_eq!(
        demuxer.track_buffer_ranges(&track),
        TimeRanges::from_ranges(&[seconds_range(10, 11), seconds_range(15, 16)])
    );
}

fn one_second_frame_at(presentation_seconds: u64, decode_seconds: u64, flags: FrameFlags) -> CodedFrame {
    let data: Box<[u8]> = Box::new([presentation_seconds as u8]);
    CodedFrame::new(
        CodecID::H264,
        Duration::from_seconds(presentation_seconds as i64),
        Duration::from_seconds(decode_seconds as i64),
        Duration::from_seconds(1),
        flags,
        data,
        None,
    )
}

#[test]
fn frames_sharing_a_decode_timestamp_share_one_copy_of_the_codec_configuration() {
    let track = track_of_type(TrackType::Video, 1);
    let configuration = [1u8, 2, 3, 4];
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    for index in 0..4 {
        let data: Box<[u8]> = Box::new([0]);
        let mut new_configuration = None;
        if index == 0 {
            new_configuration = Some(Box::from(&configuration[..]));
        }
        demuxer.add_coded_frame(
            &track,
            CodedFrame::new(
                CodecID::H264,
                Duration::zero(),
                Duration::zero(),
                Duration::zero(),
                FrameFlags::Keyframe,
                data,
                new_configuration,
            ),
        );
    }
    assert_eq!(
        demuxer.total_bytes(&track),
        4 * (FRAME_STORAGE + 1) + configuration.len()
    );
}

#[test]
fn removing_the_last_appended_frame_drops_the_frames_that_would_follow_it() {
    let track = track_of_type(TrackType::Video, 1);
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    demuxer.add_coded_frame(&track, one_second_frame_at(0, 0, FrameFlags::Keyframe));
    demuxer.add_coded_frame(&track, one_second_frame_at(1, 1, FrameFlags::None));
    demuxer.remove_coded_frames_and_dependants_in_range(&track, Duration::from_seconds(1), Duration::from_seconds(2));

    demuxer.add_coded_frame(&track, one_second_frame_at(2, 2, FrameFlags::None));
    assert_eq!(demuxer.total_bytes(&track), FRAME_STORAGE + 1);
}

#[test]
fn removing_an_earlier_run_keeps_appending_to_the_last_appended_run() {
    let track = track_of_type(TrackType::Video, 1);
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    demuxer.add_coded_frame(&track, one_second_frame_at(0, 0, FrameFlags::Keyframe));
    demuxer.add_coded_frame(&track, one_second_frame_at(10, 10, FrameFlags::Keyframe));
    demuxer.remove_coded_frames_and_dependants_in_range(&track, Duration::zero(), Duration::from_seconds(1));

    demuxer.add_coded_frame(&track, one_second_frame_at(11, 11, FrameFlags::None));
    assert_eq!(demuxer.total_bytes(&track), 2 * (FRAME_STORAGE + 1));
}

#[test]
fn splitting_the_last_appended_run_keeps_appending_to_its_tail() {
    let track = track_of_type(TrackType::Video, 1);
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    for seconds in 0..4 {
        demuxer.add_coded_frame(&track, one_second_frame_at(seconds, seconds, FrameFlags::Keyframe));
    }
    demuxer.remove_coded_frames_and_dependants_in_range(&track, Duration::from_seconds(1), Duration::from_seconds(2));

    demuxer.add_coded_frame(&track, one_second_frame_at(4, 4, FrameFlags::None));
    assert_eq!(demuxer.total_bytes(&track), 4 * (FRAME_STORAGE + 1));
}

#[test]
fn a_frame_presenting_before_earlier_runs_keeps_the_runs_ordered() {
    let track = track_of_type(TrackType::Video, 1);
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    for seconds in [5, 6, 7] {
        demuxer.add_coded_frame(&track, one_second_frame_at(seconds, seconds - 5, FrameFlags::Keyframe));
    }
    demuxer.add_coded_frame(&track, one_second_frame_at(20, 20, FrameFlags::Keyframe));
    demuxer.add_coded_frame(&track, one_second_frame_at(0, 21, FrameFlags::Keyframe));

    // Splitting the run at five seconds checks its order against the run that now starts at zero.
    demuxer.remove_coded_frames_and_dependants_in_range(&track, Duration::from_seconds(6), Duration::from_seconds(7));
    assert_eq!(
        demuxer.track_buffer_ranges(&track),
        TimeRanges::from_ranges(&[seconds_range(0, 1), seconds_range(5, 8), seconds_range(20, 21)])
    );

    // A seek to the start finds the run that starts there, although it was appended after the run at five seconds.
    assert_eq!(
        demuxer
            .seek_to_most_recent_keyframe(&track, Duration::zero(), DemuxerSeekOptions::None)
            .unwrap(),
        DemuxerSeekResult::MovedPosition
    );
}

#[test]
fn splitting_a_run_whose_tail_presents_first_keeps_the_runs_ordered() {
    let track = track_of_type(TrackType::Video, 1);
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    for seconds in [5, 6, 0] {
        demuxer.add_coded_frame(&track, one_second_frame_at(seconds, 0, FrameFlags::Keyframe));
    }

    // The frame at zero decodes after the removed frame, so it stays and starts a run before the one it split from.
    demuxer.remove_coded_frames_and_dependants_in_range(&track, Duration::from_seconds(6), Duration::from_seconds(7));
    assert_eq!(
        demuxer.track_buffer_ranges(&track),
        TimeRanges::from_ranges(&[seconds_range(0, 1), seconds_range(5, 6)])
    );
}

#[test]
fn removing_the_start_of_a_run_keeps_the_runs_ordered() {
    let track = track_of_type(TrackType::Video, 1);
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    demuxer.add_coded_frame(&track, one_second_frame_at(0, 0, FrameFlags::Keyframe));
    demuxer.add_coded_frame(&track, one_second_frame_at(5, 1, FrameFlags::Keyframe));
    demuxer.add_coded_frame(&track, one_second_frame_at(3, 10, FrameFlags::Keyframe));
    demuxer.add_coded_frame(&track, one_second_frame_at(4, 11, FrameFlags::Keyframe));

    // The first run now starts at five seconds, after the run at three seconds.
    demuxer.remove_coded_frames_and_dependants_in_range(&track, Duration::zero(), Duration::from_seconds(1));

    demuxer
        .seek_to_most_recent_keyframe(&track, Duration::from_seconds(3), DemuxerSeekOptions::None)
        .unwrap();
    assert_eq!(
        demuxer
            .get_next_sample_for_track(&track)
            .unwrap()
            .presentation_timestamp(),
        Duration::from_seconds(3)
    );
}

#[test]
fn evicting_the_earliest_groups_continues_into_the_next_run() {
    let track = track_of_type(TrackType::Video, 1);
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    for seconds in [0, 1, 10, 11] {
        demuxer.add_coded_frame(&track, one_second_frame_at(seconds, seconds, FrameFlags::Keyframe));
    }

    // The group being appended to is never evicted.
    let groups = demuxer.earliest_evictable_groups(&track, Duration::from_seconds(20), usize::MAX);
    assert_eq!(groups.len(), 3);
    assert_eq!(
        groups.last().unwrap().presentation_timestamp,
        Duration::from_seconds(10)
    );
    assert_eq!(
        groups.last().unwrap().bytes_freed_by_evicting_through_this_group,
        3 * (FRAME_STORAGE + 1)
    );

    assert_eq!(
        demuxer.take_earliest_groups(&track, groups.len()),
        3 * (FRAME_STORAGE + 1)
    );
    assert_eq!(
        demuxer.track_buffer_ranges(&track),
        TimeRanges::from_ranges(&[seconds_range(11, 12)])
    );
}

#[test]
fn evicting_the_latest_frames_continues_into_the_previous_run() {
    let track = track_of_type(TrackType::Video, 1);
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    // Each pair of frames decodes before the last, so the earliest run is the one being appended to.
    for seconds in [20, 21, 10, 11, 0, 1] {
        demuxer.add_coded_frame(&track, one_second_frame_at(seconds, seconds, FrameFlags::Keyframe));
    }

    let frames = demuxer.latest_evictable_frames(&track, Duration::zero(), 3 * (FRAME_STORAGE + 1));
    assert_eq!(frames.len(), 3);
    assert_eq!(
        frames.last().unwrap().presentation_timestamp,
        Duration::from_seconds(11)
    );

    assert_eq!(
        demuxer.take_latest_frames(&track, frames.len()),
        3 * (FRAME_STORAGE + 1)
    );
    assert_eq!(
        demuxer.track_buffer_ranges(&track),
        TimeRanges::from_ranges(&[seconds_range(0, 2), seconds_range(10, 11)])
    );
}

fn read_through(demuxer: &Arc<SourceBufferDemuxer>, track: &Track, seconds: std::ops::RangeInclusive<i64>) {
    demuxer
        .seek_to_most_recent_keyframe(
            track,
            Duration::from_seconds(*seconds.start()),
            DemuxerSeekOptions::None,
        )
        .unwrap();
    for second in seconds {
        assert_eq!(
            demuxer
                .get_next_sample_for_track(track)
                .unwrap()
                .presentation_timestamp(),
            Duration::from_seconds(second)
        );
    }
}

#[test]
fn a_run_read_to_its_end_is_evictable_while_a_seek_awaits_data() {
    let track = track_of_type(TrackType::Audio, 1);
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));
    for seconds in 10..20 {
        demuxer.add_coded_frame(&track, frame_at(seconds));
    }
    read_through(&demuxer, &track, 10..=19);

    let frames = demuxer.latest_evictable_frames(&track, Duration::zero(), 2 * (FRAME_STORAGE + 1));
    assert_eq!(frames.len(), 2);
    demuxer.take_latest_frames(&track, frames.len());
    demuxer.add_coded_frame(&track, frame_at(0));
    assert_eq!(
        demuxer.track_buffer_ranges(&track),
        TimeRanges::from_ranges(&[seconds_range(0, 1), seconds_range(10, 18)])
    );
    read_through(&demuxer, &track, 0..=0);
}

#[test]
fn the_last_appended_run_is_evictable_after_a_seek_to_another_range() {
    let track = track_of_type(TrackType::Audio, 1);
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));
    for seconds in (0..3).chain(10..20) {
        demuxer.add_coded_frame(&track, frame_at(seconds));
    }
    read_through(&demuxer, &track, 10..=19);
    seek_to_start(&demuxer, &track);

    let frames = demuxer.latest_evictable_frames(&track, Duration::zero(), 10 * (FRAME_STORAGE + 1));
    assert_eq!(frames.len(), 10);
    assert_eq!(
        frames.last().unwrap().presentation_timestamp,
        Duration::from_seconds(10)
    );
}

#[test]
fn the_last_appended_run_is_unevictable_after_a_seek_within_it() {
    let track = track_of_type(TrackType::Audio, 1);
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));
    for seconds in 0..10 {
        demuxer.add_coded_frame(&track, frame_at(seconds));
    }
    read_through(&demuxer, &track, 0..=9);

    let position = Duration::from_seconds(2);
    assert!(demuxer.latest_evictable_frames(&track, position, usize::MAX).is_empty());
    read_through(&demuxer, &track, 2..=2);
    assert!(demuxer.latest_evictable_frames(&track, position, usize::MAX).is_empty());
}

#[test]
fn a_run_appended_ahead_of_a_seek_is_unevictable() {
    let track = track_of_type(TrackType::Audio, 1);
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));
    for seconds in 0..3 {
        demuxer.add_coded_frame(&track, frame_at(seconds));
    }
    read_through(&demuxer, &track, 0..=1);
    for seconds in 10..20 {
        demuxer.add_coded_frame(&track, frame_at(seconds));
    }

    assert!(
        demuxer
            .latest_evictable_frames(&track, Duration::from_seconds(1), usize::MAX)
            .is_empty()
    );
}

#[test]
fn the_last_appended_run_is_unevictable_while_playback_is_stalled_before_a_gap() {
    let track = track_of_type(TrackType::Audio, 1);
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));
    for seconds in 0..3 {
        demuxer.add_coded_frame(&track, frame_at(seconds));
    }
    read_through(&demuxer, &track, 0..=2);
    for seconds in 10..20 {
        demuxer.add_coded_frame(&track, frame_at(seconds));
    }

    assert!(
        demuxer
            .latest_evictable_frames(&track, Duration::from_seconds(3), usize::MAX)
            .is_empty()
    );
}

#[test]
fn the_frame_at_the_cursor_is_unevictable_in_a_run_of_several_ranges() {
    let track = track_of_type(TrackType::Video, 1);
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));
    for (presentation_seconds, decode_seconds, flags) in [
        (10, 10, FrameFlags::Keyframe),
        (30, 11, FrameFlags::None),
        (20, 12, FrameFlags::Keyframe),
        (21, 13, FrameFlags::Keyframe),
        (0, 0, FrameFlags::Keyframe),
    ] {
        demuxer.add_coded_frame(&track, one_second_frame_at(presentation_seconds, decode_seconds, flags));
    }
    read_through(&demuxer, &track, 20..=21);

    assert!(
        demuxer
            .latest_evictable_frames(&track, Duration::from_milliseconds(20_500), usize::MAX)
            .is_empty()
    );
}

fn tenth_of_a_second_frame_at(milliseconds: u64, codec_id: CodecID) -> CodedFrame {
    let data: Box<[u8]> = Box::new([0]);
    let timestamp = Duration::from_milliseconds(milliseconds as i64);
    CodedFrame::new(
        codec_id,
        timestamp,
        timestamp,
        Duration::from_milliseconds(100),
        FrameFlags::Keyframe,
        data,
        None,
    )
}

#[test]
fn a_seek_into_a_gap_after_the_first_range_does_not_play_across_it() {
    let video_track = track_of_type(TrackType::Video, 1);
    let audio_track = track_of_type(TrackType::Audio, 2);
    let demuxer = SourceBufferDemuxer::new(&[video_track.clone(), audio_track.clone()]);

    for milliseconds in (0..1_000).step_by(100) {
        demuxer.add_coded_frame(&video_track, tenth_of_a_second_frame_at(milliseconds, CodecID::H264));
    }
    for milliseconds in [0, 100, 800, 900] {
        demuxer.add_coded_frame(&audio_track, tenth_of_a_second_frame_at(milliseconds, CodecID::Opus));
    }

    // The range after the gap starts within the allowance for playing from the start, but a gap between ranges is
    // not the start.
    let buffered = demuxer.buffered_ranges();
    assert_eq!(buffered.size(), 2);
    assert_eq!(buffered[1].start, Duration::from_milliseconds(800));

    demuxer
        .seek_to_most_recent_keyframe(&video_track, Duration::from_milliseconds(400), DemuxerSeekOptions::None)
        .unwrap();
    assert_eq!(
        demuxer
            .get_next_sample_for_track(&video_track)
            .unwrap()
            .presentation_timestamp(),
        Duration::from_milliseconds(400)
    );

    // The next video frame lies in the gap, so the read would wait; aborting it shows that it did not deliver the
    // frame.
    demuxer.set_blocking_reads_aborted_for_track(&video_track);
    let blocked_read = demuxer.get_next_sample_for_track(&video_track);
    assert!(blocked_read.is_err());
    assert_eq!(blocked_read.unwrap_err().category(), DecoderErrorCategory::Aborted);
}

#[test]
fn the_end_of_the_stream_lets_the_longer_track_play_out() {
    let video_track = track_of_type(TrackType::Video, 1);
    let audio_track = track_of_type(TrackType::Audio, 2);
    let demuxer = SourceBufferDemuxer::new(&[video_track.clone(), audio_track.clone()]);

    for second in 0..6 {
        demuxer.add_coded_frame(&video_track, frame_at(second));
    }
    for second in 0..3 {
        demuxer.add_coded_frame(&audio_track, coded_frame_at(second, None, CodecID::Opus));
    }
    demuxer.set_reached_end_of_stream();

    let buffered = demuxer.buffered_ranges();
    assert_eq!(buffered.size(), 1);
    assert_eq!(buffered[0].end, Duration::from_seconds(6));

    seek_to_start(&demuxer, &video_track);
    for second in 0..6 {
        assert_eq!(
            demuxer
                .get_next_sample_for_track(&video_track)
                .unwrap()
                .presentation_timestamp(),
            Duration::from_seconds(second)
        );
    }
    let end_of_stream = demuxer.get_next_sample_for_track(&video_track);
    assert!(end_of_stream.is_err());
    assert_eq!(end_of_stream.unwrap_err().category(), DecoderErrorCategory::EndOfStream);
}

// Frames whose first byte identifies the append they came from, so that replacements can be told apart.
fn frame_from_source_at(source: u8, seconds: u64, flags: FrameFlags) -> CodedFrame {
    let data: Box<[u8]> = Box::new([source, seconds as u8]);

    let timestamp = Duration::from_seconds(seconds as i64);
    CodedFrame::new(
        CodecID::H264,
        timestamp,
        timestamp,
        Duration::from_seconds(1),
        flags,
        data,
        None,
    )
}

fn keyframe_from_source_at(source: u8, seconds: u64) -> CodedFrame {
    frame_from_source_at(source, seconds, FrameFlags::Keyframe)
}

// Like coded frame processing, each appended frame first removes the frames it overlaps.
fn replace_with_frame(demuxer: &SourceBufferDemuxer, track: &Track, frame: CodedFrame) {
    let start = frame.presentation_timestamp();
    demuxer.remove_coded_frames_and_dependants_in_range(track, start, start + frame.duration());
    demuxer.add_coded_frame(track, frame);
}

fn expect_next_sample(demuxer: &SourceBufferDemuxer, track: &Track, source: u8, seconds: u64) {
    let sample = demuxer.get_next_sample_for_track(track).unwrap();
    assert_eq!(sample.data()[0], source);
    assert_eq!(sample.presentation_timestamp(), Duration::from_seconds(seconds as i64));
}

#[test]
fn replacing_frames_at_the_cursor_continues_reading_from_the_replacement() {
    let track = track_of_type(TrackType::Video, 1);
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    for second in 0..10 {
        demuxer.add_coded_frame(&track, keyframe_from_source_at(b'A', second));
    }
    seek_to_start(&demuxer, &track);
    for second in 0..3 {
        expect_next_sample(&demuxer, &track, b'A', second);
    }

    // The replacement continues the run before the cursor, so reads have to find it by time.
    for second in 2..6 {
        replace_with_frame(&demuxer, &track, keyframe_from_source_at(b'B', second));
    }

    expect_next_sample(&demuxer, &track, b'B', 2);
    expect_next_sample(&demuxer, &track, b'B', 3);
}

fn every_third_frame_is_a_keyframe(second: u64) -> FrameFlags {
    if second.is_multiple_of(3) {
        FrameFlags::Keyframe
    } else {
        FrameFlags::None
    }
}

#[test]
fn replacing_a_frame_in_the_cursors_group_of_pictures_reads_the_group_again() {
    let track = track_of_type(TrackType::Video, 1);
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    for second in 0..9 {
        demuxer.add_coded_frame(
            &track,
            frame_from_source_at(b'A', second, every_third_frame_is_a_keyframe(second)),
        );
    }
    seek_to_start(&demuxer, &track);
    expect_next_sample(&demuxer, &track, b'A', 0);
    expect_next_sample(&demuxer, &track, b'A', 1);

    replace_with_frame(&demuxer, &track, keyframe_from_source_at(b'B', 2));

    expect_next_sample(&demuxer, &track, b'A', 0);
    expect_next_sample(&demuxer, &track, b'A', 1);
    expect_next_sample(&demuxer, &track, b'B', 2);
    expect_next_sample(&demuxer, &track, b'A', 3);
}

#[test]
fn replacing_a_later_group_of_pictures_does_not_move_the_cursor() {
    let track = track_of_type(TrackType::Video, 1);
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    for second in 0..9 {
        demuxer.add_coded_frame(
            &track,
            frame_from_source_at(b'A', second, every_third_frame_is_a_keyframe(second)),
        );
    }
    seek_to_start(&demuxer, &track);
    expect_next_sample(&demuxer, &track, b'A', 0);
    expect_next_sample(&demuxer, &track, b'A', 1);

    for second in 3..6 {
        replace_with_frame(&demuxer, &track, keyframe_from_source_at(b'B', second));
    }

    expect_next_sample(&demuxer, &track, b'A', 2);
    expect_next_sample(&demuxer, &track, b'B', 3);
    expect_next_sample(&demuxer, &track, b'B', 4);
    expect_next_sample(&demuxer, &track, b'B', 5);
    expect_next_sample(&demuxer, &track, b'A', 6);
}

thread_local! {
    static NEVER_DESTROYED_EVENT_LOOP: Arc<ManuallyPumpedEventLoop> = ManuallyPumpedEventLoop::create();
}

fn ranges_reported_as_invalidated_after(demuxer: &SourceBufferDemuxer, change: impl FnOnce()) -> TimeRanges {
    let event_loop = NEVER_DESTROYED_EVENT_LOOP.with(Arc::clone);
    let reported = Arc::new(Mutex::new(TimeRanges::default()));
    let reported_by_handler = reported.clone();
    demuxer.set_scan_state_change_handler(
        event_loop.handle(),
        Some(Box::new(move |ranges: &TimeRanges| {
            for range in ranges {
                reported_by_handler
                    .lock()
                    .unwrap()
                    .add_range(range.start, range.end, Duration::zero());
            }
        })),
    );
    event_loop.pump();
    *reported.lock().unwrap() = TimeRanges::default();

    change();
    event_loop.pump();
    demuxer.set_scan_state_change_handler(event_loop.handle(), None);
    reported.lock().unwrap().clone()
}

#[test]
fn replacing_delivered_frames_reports_their_ranges_as_invalidated() {
    let track = track_of_type(TrackType::Video, 1);
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    for second in 0..10 {
        demuxer.add_coded_frame(&track, keyframe_from_source_at(b'A', second));
    }
    seek_to_start(&demuxer, &track);
    for second in 0..5 {
        expect_next_sample(&demuxer, &track, b'A', second);
    }

    // The consumer may still hold these, though the cursor has moved past them.
    let reported_behind_the_cursor = ranges_reported_as_invalidated_after(&demuxer, || {
        replace_with_frame(&demuxer, &track, keyframe_from_source_at(b'B', 2));
    });
    assert_eq!(
        reported_behind_the_cursor,
        TimeRanges::from_ranges(&[seconds_range(2, 3)])
    );

    let reported_ahead_of_the_cursor = ranges_reported_as_invalidated_after(&demuxer, || {
        replace_with_frame(&demuxer, &track, keyframe_from_source_at(b'B', 7));
    });
    assert!(reported_ahead_of_the_cursor.is_empty());
}

#[test]
fn reordered_frames_delivered_earlier_are_reported_as_invalidated() {
    let track = track_of_type(TrackType::Video, 1);
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    // Decode order I0 P3 B1 B2, which presents in the order 0 1 2 3.
    let frame = |presentation: u64, decode: u64, flags: FrameFlags| {
        let data: Box<[u8]> = Box::new([presentation as u8]);
        CodedFrame::new(
            CodecID::H264,
            Duration::from_seconds(presentation as i64),
            Duration::from_seconds(decode as i64),
            Duration::from_seconds(1),
            flags,
            data,
            None,
        )
    };
    demuxer.add_coded_frame(&track, frame(0, 0, FrameFlags::Keyframe));
    demuxer.add_coded_frame(&track, frame(3, 1, FrameFlags::None));
    demuxer.add_coded_frame(&track, frame(1, 2, FrameFlags::None));
    demuxer.add_coded_frame(&track, frame(2, 3, FrameFlags::None));
    seek_to_start(&demuxer, &track);
    for presentation in [0, 3, 1] {
        assert_eq!(
            demuxer
                .get_next_sample_for_track(&track)
                .unwrap()
                .presentation_timestamp(),
            Duration::from_seconds(presentation)
        );
    }

    // The last delivered frame presents at 1, but the one presenting at 3 was delivered before it.
    let reported = ranges_reported_as_invalidated_after(&demuxer, || {
        demuxer.remove_coded_frames_and_dependants_in_range(
            &track,
            Duration::from_seconds(3),
            Duration::from_seconds(4),
        );
    });
    assert_eq!(reported, TimeRanges::from_ranges(&[seconds_range(1, 4)]));
}

#[test]
fn a_seek_forgets_what_was_delivered() {
    let track = track_of_type(TrackType::Video, 1);
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    for second in 0..10 {
        demuxer.add_coded_frame(&track, keyframe_from_source_at(b'A', second));
    }
    seek_to_start(&demuxer, &track);
    for second in 0..5 {
        expect_next_sample(&demuxer, &track, b'A', second);
    }

    demuxer
        .seek_to_most_recent_keyframe(&track, Duration::from_seconds(8), DemuxerSeekOptions::None)
        .unwrap();
    let reported_after_seeking = ranges_reported_as_invalidated_after(&demuxer, || {
        replace_with_frame(&demuxer, &track, keyframe_from_source_at(b'B', 2));
    });
    assert!(reported_after_seeking.is_empty());
}

#[test]
fn retracting_a_delivered_end_of_stream_reports_what_follows_as_invalidated() {
    let track = track_of_type(TrackType::Video, 1);
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    demuxer.add_coded_frame(&track, keyframe_from_source_at(b'A', 0));
    demuxer.set_reached_end_of_stream();
    seek_to_start(&demuxer, &track);
    expect_next_sample(&demuxer, &track, b'A', 0);

    // Until a read reports the end, nothing that was delivered depends on it.
    let reported_before_delivering_the_end = ranges_reported_as_invalidated_after(&demuxer, || {
        demuxer.clear_reached_end_of_stream();
    });
    assert!(reported_before_delivering_the_end.is_empty());

    demuxer.set_reached_end_of_stream();
    let end_of_stream = demuxer.get_next_sample_for_track(&track);
    assert!(matches!(&end_of_stream, Err(error) if error.category() == DecoderErrorCategory::EndOfStream));

    let reported_after_delivering_the_end = ranges_reported_as_invalidated_after(&demuxer, || {
        demuxer.clear_reached_end_of_stream();
    });
    assert_eq!(
        reported_after_delivering_the_end,
        TimeRanges::from_ranges(&[Range {
            start: Duration::from_seconds(1),
            end: Duration::max(),
        }])
    );
}

#[test]
fn buffered_ranges_bridge_the_rounding_gaps_between_frames() {
    let track = track_of_type(TrackType::Video, 1);
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    for index in 0..600 {
        demuxer.add_coded_frame(&track, frame_with_rounded_timestamp(index));
    }

    let end = rounded_frame_start(599) + ROUNDED_FRAME_DURATION;
    assert_eq!(
        demuxer.track_buffer_ranges(&track),
        TimeRanges::from_ranges(&[Range {
            start: Duration::zero(),
            end,
        }])
    );
}

#[test]
fn evicting_a_group_of_frames_starts_the_buffered_ranges_at_the_next_group() {
    let track = track_of_type(TrackType::Video, 1);
    let demuxer = SourceBufferDemuxer::new(std::slice::from_ref(&track));

    for index in 0..600 {
        demuxer.add_coded_frame(&track, frame_with_rounded_timestamp(index));
    }
    demuxer.take_earliest_groups(&track, 1);

    let end = rounded_frame_start(599) + ROUNDED_FRAME_DURATION;
    assert_eq!(
        demuxer.track_buffer_ranges(&track),
        TimeRanges::from_ranges(&[Range {
            start: rounded_frame_start(120),
            end,
        }])
    );
}
