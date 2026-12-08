/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::connection::scripted_peer::{take_posted, take_posted_message_ids, with_peer};
use crate::event_loop::testing::pump;
use libaudio_rust::playback_group_id::PlaybackGroupId;
use libmedia_rust::playback_mode::PlaybackMode;
use libmedia_rust::time_ranges::{Range, TimeRanges, TrackBufferedRanges};

fn create_source_buffer() -> (Rc<RemotePlaybackManager>, Rc<RemoteSourceBuffer>) {
    let playback_manager = RemotePlaybackManager::create(PlaybackGroupId::new(1), PlaybackMode::Default);
    let source_buffer = RemoteSourceBuffer::create(&playback_manager);
    take_posted_message_ids();
    (playback_manager, source_buffer)
}

fn append_outcomes(source_buffer: &RemoteSourceBuffer) -> Rc<RefCell<Vec<u64>>> {
    let failures = Rc::new(RefCell::new(Vec::new()));
    let failures_of_callback = Rc::clone(&failures);
    source_buffer.set_on_append_failed(Some(Rc::new(move |append_generation| {
        failures_of_callback.borrow_mut().push(append_generation);
    })));
    failures
}

#[test]
fn an_append_goes_to_the_server_in_pieces_only_once_sent() {
    let (_playback_manager, source_buffer) = create_source_buffer();
    source_buffer.enqueue_append(vec![7; MAX_CODED_BYTES_PER_MESSAGE + 1]);
    assert!(take_posted_message_ids().is_empty());

    source_buffer.send_pending_append(3);
    let pieces = take_posted::<media_server::messages::AddToSourceBufferInput>();
    assert_eq!(
        pieces.iter().map(|piece| piece.data.len()).collect::<Vec<_>>(),
        [MAX_CODED_BYTES_PER_MESSAGE, 1]
    );

    // An abandoned append is never sent.
    source_buffer.enqueue_append(vec![1]);
    source_buffer.abandon_append();
    source_buffer.send_pending_append(4);
    assert!(take_posted_message_ids().is_empty());
}

#[test]
fn an_append_that_awaits_its_outcome_fails_when_the_connection_is_lost() {
    let (playback_manager, source_buffer) = create_source_buffer();
    let failures = append_outcomes(&source_buffer);
    source_buffer.enqueue_append(vec![1, 2, 3]);
    source_buffer.send_pending_append(9);

    with_peer(|peer| peer.is_open = false);
    playback_manager.connection_lost();
    assert_eq!(*failures.borrow(), [9]);

    // Without a server, an append fails from the event loop.
    source_buffer.enqueue_append(vec![4]);
    source_buffer.send_pending_append(10);
    assert_eq!(*failures.borrow(), [9]);
    pump();
    assert_eq!(*failures.borrow(), [9, 10]);
}

#[test]
fn the_end_of_the_stream_is_reflected_in_the_ranges_at_once() {
    let (playback_manager, source_buffer) = create_source_buffer();
    let state = PublishedState {
        track_buffered_ranges: vec![TrackBufferedRanges {
            track_identifier: 1,
            time_ranges: TimeRanges::from_ranges(&[Range {
                start: Duration::from_seconds(0),
                end: Duration::from_seconds(4),
            }]),
            reached_end_of_stream: false,
        }],
        highest_end_time: Duration::from_seconds(4),
        ..PublishedState::default()
    };
    source_buffer.append_completed(1, state);
    assert!(!source_buffer.scan_state().reached_end_of_stream);
    assert_eq!(source_buffer.scan_state().duration, Duration::from_seconds(4));

    let buffered_changes = Rc::new(Cell::new(0));
    let buffered_changes_of_callback = Rc::clone(&buffered_changes);
    playback_manager.set_on_buffered_ranges_change(Some(Rc::new(move || {
        buffered_changes_of_callback.set(buffered_changes_of_callback.get() + 1);
    })));
    source_buffer.set_reached_end_of_stream(true);
    assert!(source_buffer.scan_state().reached_end_of_stream);
    assert_eq!(buffered_changes.get(), 1);
    assert!(take_posted::<media_server::messages::SetSourceBufferReachedEndOfStream>()[0].reached);
}

#[test]
fn eviction_frees_nothing_that_is_not_known_to_be_behind_the_playback_position() {
    let (playback_manager, source_buffer) = create_source_buffer();
    source_buffer.append_completed(
        1,
        PublishedState {
            evictable_bytes: 100,
            evictable_bytes_position: Duration::from_seconds(5),
            ..PublishedState::default()
        },
    );
    playback_manager.duration_changed(Duration::from_seconds(60));
    assert_eq!(source_buffer.evictable_bytes_lower_bound(), 0);

    playback_manager.seek(Duration::from_seconds(10), libmedia_rust::seek_mode::SeekMode::Accurate);
    assert_eq!(source_buffer.evictable_bytes_lower_bound(), 0);
    let seek = take_posted::<media_server::messages::Seek>()[0].seek_request_id;
    playback_manager.state_changed(
        seek,
        libmedia_rust::playback_states::playback_state::PlaybackState::Seeking,
        false,
        libmedia_rust::playback_states::available_data::AvailableData::None,
        false,
        Duration::from_seconds(10),
    );
    assert_eq!(source_buffer.evictable_bytes_lower_bound(), 100);

    drop(playback_manager);
    assert_eq!(source_buffer.evictable_bytes_lower_bound(), 0);
}

#[test]
fn a_synchronous_eviction_publishes_what_the_server_answers() {
    let (_playback_manager, source_buffer) = create_source_buffer();
    with_peer(|peer| {
        peer.sync_responses.push_back(crate::connection::scripted_peer::encode(
            media_server::messages::RunSourceBufferCodedFrameEvictionSynchronouslyResponse {
                state: Some(PublishedState {
                    buffered_bytes: 42,
                    ..PublishedState::default()
                }),
            },
        ));
    });
    source_buffer.run_coded_frame_eviction_synchronously(10);
    assert_eq!(source_buffer.published_state().buffered_bytes, 42);
}
