/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::client::Client;
use crate::connection::scripted_peer::{
    ScriptedCanceller, answer_next_request, close_connection_unnoticed, send_from_server, send_response_from_server,
    take_posted, take_posted_message_ids,
};
use crate::event_loop::testing::{pump, pump_until};
use crate::ipc_types::media_client;
use libaudio_rust::playback_group_id::PlaybackGroupId;
use libmedia_rust::playback_mode::PlaybackMode;
use libmedia_rust::time_ranges::{Range, TimeRanges, TrackBufferedRanges};
use std::sync::Arc;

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

    close_connection_unnoticed();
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
fn an_evictable_count_above_the_buffered_count_estimates_only_the_append() {
    let (playback_manager, source_buffer) = create_source_buffer();
    source_buffer.append_completed(
        1,
        PublishedState {
            buffered_bytes: 50,
            evictable_bytes: 100,
            evictable_bytes_position: Duration::from_seconds(5),
            ..PublishedState::default()
        },
    );
    playback_manager.duration_changed(Duration::from_seconds(60));
    playback_manager.seek(Duration::from_seconds(10), libmedia_rust::seek_mode::SeekMode::Accurate);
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
    assert_eq!(source_buffer.buffered_bytes_upper_bound_after_append(10), 10);
}

#[test]
fn a_synchronous_eviction_publishes_what_the_server_answers() {
    let (_playback_manager, source_buffer) = create_source_buffer();
    let server = answer_next_request::<media_server::messages::RunSourceBufferCodedFrameEvictionSynchronously>(
        media_server::messages::RunSourceBufferCodedFrameEvictionSynchronouslyResponse {
            state: Some(PublishedState {
                buffered_bytes: 42,
                ..PublishedState::default()
            }),
        },
    );
    source_buffer.run_coded_frame_eviction_synchronously(10);
    assert_eq!(source_buffer.published_state().buffered_bytes, 42);
    assert_eq!(server.join().unwrap().new_data_size, 10);
}

fn eviction_response(
    buffered_bytes: u64,
) -> media_server::messages::RunSourceBufferCodedFrameEvictionSynchronouslyResponse {
    media_server::messages::RunSourceBufferCodedFrameEvictionSynchronouslyResponse {
        state: Some(PublishedState {
            buffered_bytes,
            ..PublishedState::default()
        }),
    }
}

#[test]
fn a_synchronous_eviction_that_is_cancelled_publishes_nothing_and_keeps_the_connection() {
    let (playback_manager, source_buffer) = create_source_buffer();
    let client = Client::current_client_of_this_thread().unwrap();
    source_buffer.append_completed(
        1,
        PublishedState {
            buffered_bytes: 7,
            ..PublishedState::default()
        },
    );

    let canceller = ScriptedCanceller::install_on_this_thread();
    let cancelling_thread = std::thread::spawn({
        let canceller = Arc::clone(&canceller);
        move || {
            while !canceller.has_registered_wait() {
                std::thread::yield_now();
            }
            canceller.cancel();
        }
    });
    source_buffer.run_coded_frame_eviction_synchronously(10);
    cancelling_thread.join().unwrap();
    assert!(!canceller.has_registered_wait());
    assert_eq!(source_buffer.published_state().buffered_bytes, 7);
    assert!(client.is_open());
    assert!(Client::current_client_of_this_thread().is_some_and(|current| Rc::ptr_eq(&current, &client)));
    assert!(playback_manager.client().is_some());
    let requests = take_posted::<media_server::messages::RunSourceBufferCodedFrameEvictionSynchronously>();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].new_data_size, 10);

    // The answer that comes too late is dropped, and what the server sends after it is handled.
    send_response_from_server(1, eviction_response(42));
    send_from_server(media_client::messages::PlaybackSessionDurationChanged {
        session_id: playback_manager.session_id(),
        duration: Duration::from_seconds(12),
    });
    assert!(pump_until(|| playback_manager.duration() == Duration::from_seconds(12)));
    assert_eq!(source_buffer.published_state().buffered_bytes, 7);
    assert!(client.is_open());

    // A thread whose requests were cancelled sends the next one without waiting for its answer.
    source_buffer.run_coded_frame_eviction_synchronously(11);
    assert!(!canceller.has_registered_wait());
    assert_eq!(source_buffer.published_state().buffered_bytes, 7);
    let requests = take_posted::<media_server::messages::RunSourceBufferCodedFrameEvictionSynchronously>();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].new_data_size, 11);
    assert!(client.is_open());
}

#[test]
fn a_synchronous_eviction_waits_for_its_answer_until_it_is_cancelled() {
    let (_playback_manager, source_buffer) = create_source_buffer();
    let canceller = ScriptedCanceller::install_on_this_thread();
    let server = answer_next_request::<media_server::messages::RunSourceBufferCodedFrameEvictionSynchronously>(
        eviction_response(42),
    );
    source_buffer.run_coded_frame_eviction_synchronously(10);
    assert_eq!(source_buffer.published_state().buffered_bytes, 42);
    assert_eq!(server.join().unwrap().new_data_size, 10);
    assert!(!canceller.has_registered_wait());
}
