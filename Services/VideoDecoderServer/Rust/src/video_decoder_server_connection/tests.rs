/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use libcore_rust::anonymous_buffer::AnonymousBuffer;
use libcore_rust::test_support::ManuallyPumpedEventLoop;
use libmedia_rust::gfx::Size;
use libmedia_rust::subsampling::Subsampling;
use libmedia_rust::video_frame::VideoFramePixels;
use libmedia_rust::video_frame_pool::VideoFrameStorage;

#[test]
fn a_decoder_session_drops_the_commands_it_did_not_run_when_it_exits() {
    let session = DecoderSession {
        wait_state: Arc::new(WaitState::default()),
        thread: Mutex::new(None),
    };
    // The decoder's callbacks keep the wait state alive while the client holds the decoder's frames.
    let wait_state_of_decoder_callbacks = session.wait_state.clone();

    let ring = AnonymousBuffer::create(4096).unwrap().map_read_only().unwrap();
    session.enqueue(Command::ReplaceRing { ring: Some(ring) });
    session.enqueue(Command::Flush { generation: 1 });
    session.exit_and_detach();
    drop(session);

    let wait_state = wait_state_of_decoder_callbacks.mutex.lock().unwrap();
    assert!(wait_state.exit_requested);
    assert!(wait_state.commands.is_empty());
}

#[test]
fn a_frame_that_cannot_be_sent_is_not_held() {
    let (transport, _peer_handle) = Transport::create_paired().unwrap();
    let event_loop = ManuallyPumpedEventLoop::create();
    let connection = VideoDecoderServerConnection::construct(transport, event_loop.handle(), &[]);
    connection.connection.close();

    let frame_was_released = Arc::new(AtomicBool::new(false));
    let storage = VideoFrameStorage::new(
        VideoFramePixels::SharedMemory(AnonymousBuffer::create(4096).unwrap()),
        0,
        Some(Box::new({
            let frame_was_released = frame_was_released.clone();
            move || frame_was_released.store(true, Ordering::SeqCst)
        })),
    );
    let frame = Arc::new(VideoFrame::new(
        Duration::zero(),
        Duration::from_milliseconds(40),
        Size::new(16, 16),
        8,
        Subsampling::yuv420(),
        ColorMetadata::default(),
        Arc::new(storage),
        None,
    ));
    let metadata = VideoFrameMetadata::for_frame(&frame);
    let pixels = frame.storage().pixels().duplicate().unwrap();

    let frame_was_sent =
        connection.send_frame_held_until_released(frame, |frame_id| video_decoder_client::messages::FrameDecoded {
            decoder_id: 1,
            generation: 0,
            frame_id,
            metadata,
            pixels,
        });
    assert!(!frame_was_sent);
    assert!(connection.held_frames.lock().unwrap().frames.is_empty());
    assert!(frame_was_released.load(Ordering::SeqCst));
    connection.shutdown();
}
