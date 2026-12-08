/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::client_connection::ClientConnection;
use crate::control_loop::run_on_control_loop;
use crate::ipc_types::audio_server::messages;
use crate::playback_group_id::PlaybackGroupId;
use libcore_rust::event_loop_handle::EventLoopHandle;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(1);

struct State {
    group: PlaybackGroupId,
    // A connection that replaces this one hears of the session when the session's first stream on it is created.
    declared_connection: Weak<ClientConnection>,
}

// The streams of one source of sound, such as a media element or an audio context, which the AudioServer plays as part
// of the session's group. Streams follow the session when its group changes, including those still being created.
pub struct OutputSession {
    id: u64,
    control_loop: EventLoopHandle,
    state: Mutex<State>,
}

impl OutputSession {
    // Everything but the destructor runs on the creating thread, which is the thread of the process's connection.
    pub fn create(event_loop: EventLoopHandle, group: PlaybackGroupId) -> Arc<OutputSession> {
        Arc::new(OutputSession {
            id: NEXT_SESSION_ID.fetch_add(1, Ordering::Relaxed),
            control_loop: event_loop,
            state: Mutex::new(State {
                group,
                declared_connection: Weak::new(),
            }),
        })
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn set_group(&self, group: PlaybackGroupId) {
        let connection = {
            let mut state = self.state.lock().unwrap();
            if state.group == group {
                return;
            }
            state.group = group;
            state.declared_connection.upgrade()
        };
        if let Some(connection) = connection {
            connection.session_rebound(self.id, group);
        }
    }

    // Unless the connection already knows of the session, tells it of the session and its current group.
    pub(crate) fn declare_on(&self, connection: &Arc<ClientConnection>) {
        let group = {
            let mut state = self.state.lock().unwrap();
            if std::ptr::eq(state.declared_connection.as_ptr(), Arc::as_ptr(connection)) {
                return;
            }
            state.declared_connection = Arc::downgrade(connection);
            state.group
        };
        connection.post(messages::DeclareSession {
            session_id: self.id,
            group,
        });
    }
}

impl Drop for OutputSession {
    fn drop(&mut self) {
        // The last reference may go on a stream's pump or audio thread, and the connection is only used on its own.
        let connection = std::mem::take(&mut self.state.get_mut().unwrap().declared_connection);
        let session_id = self.id;
        run_on_control_loop(&self.control_loop, move || {
            if let Some(strong_connection) = connection.upgrade() {
                strong_connection.session_destroyed(session_id);
            }
        });
    }
}
