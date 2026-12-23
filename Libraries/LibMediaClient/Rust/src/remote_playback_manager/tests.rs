/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::connection::scripted_peer::{
    close_connection_unnoticed, send_from_server, send_response_from_server, take_posted, take_posted_message_ids,
    take_request_ids,
};
use crate::event_loop::testing::{pump, pump_until};
use crate::remote_live_audio_source::RemoteLiveAudioSource;
use libipc_rust::wire::Utf16String;
use libmedia_rust::decoder_error::DecoderErrorCategory;
use libmedia_rust::media_time::MediaTimeProgression;
use libmedia_rust::test_support::AnchoredClock;
use libmedia_rust::time_ranges::{TimeRanges, TrackBufferedRanges};
use libmedia_rust::track::Kind;

fn track(r#type: TrackType, identifier: usize) -> Track {
    Track::new(
        r#type,
        identifier,
        Kind::Main,
        Utf16String::from("label"),
        Utf16String::from("en"),
    )
}

fn seconds(seconds: i64) -> Duration {
    Duration::from_seconds(seconds)
}

fn ranges(ranges: &[(i64, i64)]) -> TimeRanges {
    TimeRanges::from_ranges(
        &ranges
            .iter()
            .map(|(start, end)| Range {
                start: seconds(*start),
                end: seconds(*end),
            })
            .collect::<Vec<_>>(),
    )
}

fn create_playback_manager() -> Rc<RemotePlaybackManager> {
    let playback_manager = RemotePlaybackManager::create(PlaybackGroupId::new(1), PlaybackMode::Default);
    take_posted_message_ids();
    playback_manager
}

fn counter() -> (Rc<Cell<u32>>, PlaybackManagerCallback) {
    let count = Rc::new(Cell::new(0));
    let count_of_callback = Rc::clone(&count);
    (
        count,
        Rc::new(move || count_of_callback.set(count_of_callback.get() + 1)),
    )
}

#[test]
fn state_reported_before_the_latest_request_is_dropped() {
    let playback_manager = create_playback_manager();
    playback_manager.duration_changed(seconds(60));
    let (state_changes, on_state_change) = counter();
    playback_manager.set_on_playback_state_change(Some(on_state_change));

    playback_manager.seek(seconds(10), SeekMode::Accurate);
    let seek = &take_posted::<media_server::messages::Seek>()[0];
    assert_eq!(playback_manager.state(), PlaybackState::BeginningSeek);
    assert_eq!(state_changes.get(), 1);

    // The server reports the state it was in before it applied the seek.
    playback_manager.state_changed(
        seek.seek_request_id.wrapping_sub(1),
        PlaybackState::Playing,
        true,
        AvailableData::Future,
        true,
        seconds(3),
    );
    assert_eq!(playback_manager.state(), PlaybackState::BeginningSeek);
    assert!(!playback_manager.is_playing());
    assert_eq!(state_changes.get(), 1);

    playback_manager.state_changed(
        seek.seek_request_id,
        PlaybackState::Seeking,
        false,
        AvailableData::None,
        false,
        seconds(9),
    );
    assert_eq!(playback_manager.state(), PlaybackState::Seeking);
    // The server chose where the seek lands, which the clock override reports until the seek is done.
    assert_eq!(playback_manager.current_time(), seconds(9));
    assert!(playback_manager.knows_where_latest_seek_landed());
    assert_eq!(state_changes.get(), 2);
}

#[test]
fn every_request_unsettles_the_playback_state_until_the_server_reports_it_applied() {
    let playback_manager = create_playback_manager();
    let (settled_changes, on_settled_change) = counter();
    playback_manager.set_on_playback_state_settled_change(Some(on_settled_change));
    assert!(playback_manager.playback_state_is_settled());

    playback_manager.start();
    let start = &take_posted::<media_server::messages::StartPlayback>()[0];
    assert!(!playback_manager.playback_state_is_settled());
    assert_eq!(settled_changes.get(), 1);

    let audio_track = track(TrackType::Audio, 1);
    playback_manager.enable_an_audio_track(audio_track.identifier() as u64);
    let enabled = &take_posted::<media_server::messages::SetAudioTrackEnabled>()[0];
    assert_eq!(enabled.seek_request_id, start.seek_request_id.wrapping_add(1));
    assert_eq!(settled_changes.get(), 1);

    playback_manager.state_changed(
        start.seek_request_id,
        PlaybackState::Paused,
        false,
        AvailableData::Current,
        true,
        seconds(0),
    );
    assert!(!playback_manager.playback_state_is_settled());

    playback_manager.state_changed(
        enabled.seek_request_id,
        PlaybackState::Paused,
        false,
        AvailableData::Current,
        false,
        seconds(0),
    );
    assert!(!playback_manager.playback_state_is_settled());
    assert_eq!(settled_changes.get(), 1);

    playback_manager.state_changed(
        enabled.seek_request_id,
        PlaybackState::Paused,
        false,
        AvailableData::Future,
        true,
        seconds(0),
    );
    assert!(playback_manager.playback_state_is_settled());
    assert_eq!(settled_changes.get(), 2);
}

#[test]
fn a_skipped_seek_leaves_the_state_the_server_was_in() {
    let playback_manager = create_playback_manager();
    let decisions = Rc::new(RefCell::new(Vec::new()));
    let decisions_of_callback = Rc::clone(&decisions);
    playback_manager.set_on_seek_decided(Some(Rc::new(move |decision| {
        decisions_of_callback.borrow_mut().push(decision);
    })));

    playback_manager.seek(seconds(4), SeekMode::FastBefore);
    let first_seek = take_request_ids::<media_server::messages::Seek>()[0];
    playback_manager.seek(seconds(5), SeekMode::Accurate);
    let second_seek = take_request_ids::<media_server::messages::Seek>()[0];

    // Only the decision for the latest seek counts.
    let skipped = || media_server::messages::SeekResponse {
        decision: SeekDecision::Skip,
    };
    send_response_from_server(first_seek, skipped());
    // The duration change tells us that the client has handled the first reply.
    send_from_server(media_client::messages::PlaybackSessionDurationChanged {
        session_id: playback_manager.session_id(),
        duration: seconds(60),
    });
    assert!(pump_until(|| playback_manager.duration() == seconds(60)));
    assert!(decisions.borrow().is_empty());
    assert_eq!(playback_manager.state(), PlaybackState::BeginningSeek);

    send_response_from_server(second_seek, skipped());
    assert!(pump_until(|| !decisions.borrow().is_empty()));
    assert_eq!(*decisions.borrow(), [SeekDecision::Skip]);
    assert_eq!(playback_manager.state(), PlaybackState::Starting);
}

#[test]
fn the_clock_reads_the_shared_time_except_where_the_state_overrides_it() {
    let playback_manager = create_playback_manager();
    playback_manager.duration_changed(seconds(20));
    assert_eq!(playback_manager.current_time(), Duration::zero());

    playback_manager.clock_changed(AnchoredClock::new(seconds(7), MediaTimeProgression::Stopped).reader());
    playback_manager.state_changed(0, PlaybackState::Paused, false, AvailableData::Future, true, seconds(7));
    assert_eq!(playback_manager.current_time(), seconds(7));

    playback_manager.seek(seconds(12), SeekMode::Accurate);
    assert_eq!(playback_manager.current_time(), seconds(12));
    let seek = take_posted::<media_server::messages::Seek>()[0].seek_request_id;
    playback_manager.state_changed(
        seek,
        PlaybackState::Ended,
        false,
        AvailableData::None,
        true,
        seconds(20),
    );
    assert_eq!(playback_manager.current_time(), seconds(20));

    // A clock past the duration reads as the duration.
    playback_manager.clock_changed(AnchoredClock::new(seconds(30), MediaTimeProgression::Stopped).reader());
    playback_manager.state_changed(
        seek,
        PlaybackState::Paused,
        false,
        AvailableData::Future,
        true,
        seconds(20),
    );
    assert_eq!(playback_manager.current_time(), seconds(20));
}

#[test]
fn ranges_follow_the_enabled_tracks_of_each_source() {
    let playback_manager = create_playback_manager();
    playback_manager.duration_changed(seconds(30));
    let (buffered_changes, on_buffered_change) = counter();
    playback_manager.set_on_buffered_ranges_change(Some(on_buffered_change));

    let audio_track = track(TrackType::Audio, 1);
    let video_track = track(TrackType::Video, 2);
    let scan_state = DemuxerScanState {
        track_buffered_ranges: vec![
            TrackBufferedRanges {
                track_identifier: 1,
                time_ranges: ranges(&[(0, 10)]),
                reached_end_of_stream: false,
            },
            TrackBufferedRanges {
                track_identifier: 2,
                time_ranges: ranges(&[(2, 8)]),
                reached_end_of_stream: false,
            },
        ],
        duration: seconds(30),
        ..DemuxerScanState::default()
    };
    playback_manager.media_source_added(media_client::messages::PlaybackSessionMediaSourceAdded {
        session_id: playback_manager.session_id(),
        stream_id: 5,
        audio_tracks: vec![audio_track.clone()],
        video_tracks: vec![video_track.clone()],
        preferred_audio_track: Some(audio_track.clone()),
        preferred_video_track: Some(video_track.clone()),
        start_time_realtime: None,
        earliest_possible_position: Duration::zero(),
        scan_state,
    });
    assert_eq!(playback_manager.preferred_audio_track(), Some(audio_track.clone()));
    assert!(playback_manager.buffered_time_ranges().time_ranges.is_empty());

    playback_manager.enable_an_audio_track(audio_track.identifier() as u64);
    assert_eq!(buffered_changes.get(), 1);
    assert_eq!(playback_manager.buffered_time_ranges().time_ranges, ranges(&[(0, 10)]));

    let handle = playback_manager.reserve_video_sink_handle(video_track.identifier() as u64);
    assert_eq!(playback_manager.buffered_time_ranges().time_ranges, ranges(&[(2, 8)]));
    assert_eq!(
        playback_manager.seekable_time_ranges(),
        Some(Range {
            start: Duration::zero(),
            end: seconds(30),
        })
    );

    playback_manager.disable_video_sink_by_handle(handle);
    assert_eq!(playback_manager.buffered_time_ranges().time_ranges, ranges(&[(0, 10)]));

    let live_scan_state = DemuxerScanState {
        track_buffered_ranges: vec![TrackBufferedRanges {
            track_identifier: 1,
            time_ranges: ranges(&[(0, 15)]),
            reached_end_of_stream: false,
        }],
        duration: seconds(30),
        ..DemuxerScanState::default()
    };
    playback_manager.media_stream_scan_state_changed(5, live_scan_state);
    assert_eq!(playback_manager.buffered_time_ranges().time_ranges, ranges(&[(0, 15)]));
    assert_eq!(buffered_changes.get(), 4);
}

#[test]
fn an_unbounded_duration_takes_the_seekable_range_from_the_live_range_and_the_buffered_ranges() {
    let playback_manager = RemotePlaybackManager::create(PlaybackGroupId::new(1), PlaybackMode::Live);
    assert_eq!(
        take_posted::<media_server::messages::SetDuration>()[0].duration,
        Duration::max()
    );
    assert_eq!(playback_manager.seekable_time_ranges(), None);
    playback_manager.set_live_seekable_range(Some(Range {
        start: seconds(3),
        end: seconds(6),
    }));
    assert_eq!(
        playback_manager.seekable_time_ranges(),
        Some(Range {
            start: seconds(3),
            end: seconds(6),
        })
    );
}

#[test]
fn a_playback_without_a_media_server_fails_from_the_event_loop() {
    let playback_manager = RemotePlaybackManager::create_without_media_server();
    let errors = Rc::new(Cell::new(0));
    let errors_of_handler = Rc::clone(&errors);
    playback_manager.set_on_error(Some(Rc::new(move |_| {
        errors_of_handler.set(errors_of_handler.get() + 1);
    })));
    assert_eq!(errors.get(), 0);
    pump();
    assert_eq!(errors.get(), 1);

    let stream = RemoteMediaStream::create();
    assert!(playback_manager.add_media_source(&stream).is_rejected());
    assert!(playback_manager.playback_state_is_settled());
}

#[test]
fn a_lost_connection_rejects_the_media_sources_being_added() {
    let playback_manager = create_playback_manager();
    let stream = RemoteMediaStream::create();
    let promise = playback_manager.add_media_source(&stream);
    close_connection_unnoticed();
    playback_manager.connection_lost();
    assert!(promise.is_rejected());
}

#[test]
fn a_refused_session_fails_what_waits_on_it() {
    let playback_manager = create_playback_manager();
    let errors = Rc::new(RefCell::new(Vec::new()));
    let errors_of_handler = Rc::clone(&errors);
    playback_manager.set_on_error(Some(Rc::new(move |error: DecoderError| {
        errors_of_handler.borrow_mut().push(error.description().to_string());
    })));
    let stream = RemoteMediaStream::create();
    let media_source = playback_manager.add_media_source(&stream);
    let live_source = RemoteLiveSource::create_for_video(&playback_manager, Utf16String::from("label"));
    take_posted_message_ids();

    send_from_server(media_client::messages::PlaybackSessionRefused {
        session_id: playback_manager.session_id(),
        error: DecoderError::with_description(DecoderErrorCategory::Memory, "Too many playback sessions"),
    });
    assert!(pump_until(|| media_source.is_rejected()));
    assert!(live_source.added().is_rejected());
    assert_eq!(*errors.borrow(), ["Too many playback sessions"]);

    drop(live_source);
    drop(playback_manager);
    assert!(take_posted_message_ids().is_empty());
}

#[test]
fn ending_a_live_source_settles_its_addition_only_if_the_server_never_heard_of_it() {
    let playback_manager = RemotePlaybackManager::create(PlaybackGroupId::new(1), PlaybackMode::Live);
    let audio_source = RemoteLiveAudioSource::create(playback_manager.client().unwrap(), Box::new(|| {})).unwrap();
    let never_played = RemoteLiveSource::create(&playback_manager);
    let played = RemoteLiveSource::create(&playback_manager);
    played.play_audio_source(&audio_source, 48000, 2, Utf16String::from("label"));
    let video = RemoteLiveSource::create_for_video(&playback_manager, Utf16String::from("label"));
    take_posted_message_ids();

    never_played.end();
    assert!(never_played.added().is_rejected());
    assert!(take_posted_message_ids().is_empty());

    for (source, r#type) in [(&played, TrackType::Audio), (&video, TrackType::Video)] {
        source.end();
        assert!(!source.added().is_rejected());
        assert_eq!(
            take_posted::<media_server::messages::EndLiveSource>()[0].source_id,
            source.id()
        );
        playback_manager.live_source_added(source.id(), track(r#type, 0));
        assert!(source.added().is_resolved());
        source.end();
        assert!(!source.added().is_rejected());
        take_posted_message_ids();
    }
}

#[test]
fn an_ended_live_playback_reads_as_playing_once_played() {
    let playback_manager = RemotePlaybackManager::create(PlaybackGroupId::new(1), PlaybackMode::Live);
    playback_manager.start();
    let start = take_posted::<media_server::messages::StartPlayback>()[0].seek_request_id;
    playback_manager.state_changed(
        start,
        PlaybackState::Ended,
        false,
        AvailableData::None,
        true,
        seconds(1),
    );
    assert_eq!(playback_manager.state(), PlaybackState::Ended);

    let (state_changes, on_state_change) = counter();
    playback_manager.set_on_playback_state_change(Some(on_state_change));
    playback_manager.play();
    assert_eq!(playback_manager.state(), PlaybackState::Playing);
    assert_eq!(state_changes.get(), 1);

    // An end reported again before the server resumed still reads as playing.
    playback_manager.state_changed(
        start,
        PlaybackState::Ended,
        false,
        AvailableData::None,
        true,
        seconds(1),
    );
    assert_eq!(playback_manager.state(), PlaybackState::Playing);
    playback_manager.state_changed(
        start,
        PlaybackState::Playing,
        true,
        AvailableData::Future,
        true,
        seconds(1),
    );
    assert_eq!(playback_manager.state(), PlaybackState::Playing);
    assert_eq!(state_changes.get(), 1);
}
