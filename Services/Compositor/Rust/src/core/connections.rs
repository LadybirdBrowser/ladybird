/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The connections that the core owns, and takes the messages of.

use super::CompositorCore;
use super::messages::{MessagesFromPresentation, MessagesFromWebContent};
use super::presenting::PresentationCapabilities;
use crate::host::{PresentationId, WebContentClientId};
use crate::hosted_connection::HostedConnection;
use ak::time::MonotonicTime;
use libcompositing_rust::ipc_types::{compositor_presentation_server, render_clock_server};
use libipc_rust::Endpoint;

impl CompositorCore {
    /// Has `take_next` take one message after another, each at its own time, until it answers that none is left.
    fn take_messages(&self, mut take_next: impl FnMut(MonotonicTime) -> bool) {
        loop {
            let now = MonotonicTime::now();
            if !take_next(now) {
                return;
            }
            self.finish_message(now);
        }
    }

    /// A new channel replaces the one before it, whose requests were for the contexts the process armed then.
    pub(super) fn connect_render_clock(
        &self,
        client_id: WebContentClientId,
        end: <render_clock_server::Endpoint as Endpoint>::End,
    ) {
        if !self.display_list_chunk_stores.has_client(client_id) {
            return;
        }
        let core: *const Self = self;
        let connection = HostedConnection::<render_clock_server::Endpoint, _>::take_up(end, move |mut messages| {
            // SAFETY: The core keeps the connection, whose messages are no longer taken once it is gone.
            let core = unsafe { &*core };
            core.take_messages(|now| messages.dispatch_next(&mut MessagesFromWebContent { core, client_id, now }));
        });
        match connection {
            Ok(connection) => self.host.set_render_clock_of_web_content(client_id, connection),
            Err(error) => ak::dbgln!("Compositor: Could not take up a render clock channel: {error}"),
        }
    }

    /// The capabilities come with the connection, so the first backing stores of a context bound to it match them.
    pub(super) fn create_presentation_connection(
        &self,
        end: <compositor_presentation_server::Endpoint as Endpoint>::End,
        capabilities: PresentationCapabilities,
    ) -> PresentationId {
        let presentation_id = PresentationId(self.last_presentation_id.get() + 1);
        self.last_presentation_id.set(presentation_id.0);
        let core: *const Self = self;
        let connection =
            HostedConnection::<compositor_presentation_server::Endpoint, _>::take_up(end, move |mut messages| {
                // SAFETY: As for a render clock.
                let core = unsafe { &*core };
                core.take_messages(|now| {
                    messages.dispatch_next(&mut MessagesFromPresentation {
                        core,
                        presentation_id,
                        now,
                    })
                });
            });
        self.host.add_presentation(
            presentation_id,
            connection.expect("the Browser hands over the end of a channel"),
        );
        self.register_presentation(presentation_id, capabilities);
        presentation_id
    }

    pub fn forget_render_clock_of_client(&self, client_id: WebContentClientId) {
        self.host.forget_render_clock_of_web_content(client_id);
    }
}
