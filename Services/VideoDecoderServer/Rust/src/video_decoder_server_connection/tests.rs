/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use libcore_rust::anonymous_buffer::AnonymousBuffer;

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
