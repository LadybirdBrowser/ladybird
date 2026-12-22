/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The presentation-client ends of the video presentation channels of WebContent processes, on the event loop of the
//! Compositor.

use ak::error::ErrorOr;
use ak::time::Duration;
use libcore_rust::event_loop_handle::{EventLoop, EventLoopHandle, EventLoopTask, LoopBoundWeak};
use libipc_rust::transport::Transport;
use libmedia_rust::video_presentation::video_presentation_client_connection::{
    SenderIdAllocator, VideoPresentationClientConnection, VideoPresentationClientDispatcherSlot,
    VideoPresentationClientEffect,
};
use libmedia_rust::video_sink_handle::VideoSinkHandle;
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::thread::ThreadId;

/// Takes the effects of the messages that a client dispatched and of the tasks it ran, one at a time, in order, once
/// the client is done with what made them.
pub type EffectReceiver = Box<dyn Fn(VideoPresentationClientEffect)>;

/// Asks the producer-server for an edge for each video sink, and hands over the sink of each edge once it is ready.
pub struct HostedClient {
    connection: RefCell<VideoPresentationClientConnection>,
    dispatcher: VideoPresentationClientDispatcherSlot,
    effect_receiver: EffectReceiver,
}

impl HostedClient {
    /// The messages of the client are dispatched on the event loop, whose thread this must be.
    pub fn create(
        event_loop: &EventLoopHandle,
        transport: Transport,
        allocate_sender_id: SenderIdAllocator,
        effect_receiver: EffectReceiver,
    ) -> Rc<HostedClient> {
        Rc::new_cyclic(|client: &Weak<HostedClient>| {
            let client = LoopBoundWeak::new(event_loop.clone(), client.clone());
            let (connection, dispatcher) = VideoPresentationClientConnection::new(
                transport,
                EventLoopHandle::new(Arc::new(ClientEventLoop {
                    event_loop: event_loop.clone(),
                    client: client.clone(),
                })),
                allocate_sender_id,
                move || client.post(|client| client.dispatch()),
            );
            HostedClient {
                connection: RefCell::new(connection),
                dispatcher,
                effect_receiver,
            }
        })
    }

    // The effects of each message are handed over before the next message is dispatched.
    fn dispatch(&self) {
        let mut arrived = self.dispatcher.take_arrived();
        while arrived.dispatch_next(self.connection.borrow_mut().message_handler()) {
            self.hand_over_effects();
        }
    }

    fn hand_over_effects(&self) {
        let effects = self.connection.borrow_mut().take_effects();
        for effect in effects {
            (self.effect_receiver)(effect);
        }
    }

    /// Fails for a client with as many edges as it may have.
    pub fn create_edge(&self, handle: VideoSinkHandle) -> ErrorOr<()> {
        self.connection.borrow_mut().create_edge(handle)
    }

    pub fn release_edge(&self, handle: VideoSinkHandle) {
        self.connection.borrow_mut().release_edge(handle);
    }
}

// Runs the tasks of one client on the thread's event loop, and hands over the effects of each once it has run.
struct ClientEventLoop {
    event_loop: EventLoopHandle,
    client: LoopBoundWeak<HostedClient>,
}

impl ClientEventLoop {
    fn task_handing_over_effects(&self, task: EventLoopTask) -> EventLoopTask {
        let client = self.client.clone();
        Box::new(move || {
            task();
            if let Some(client) = client.upgrade() {
                client.hand_over_effects();
            }
        })
    }
}

impl EventLoop for ClientEventLoop {
    fn post(&self, task: EventLoopTask) -> bool {
        self.event_loop.post(self.task_handing_over_effects(task))
    }

    fn post_after(&self, delay: Duration, task: EventLoopTask) {
        self.event_loop.post_after(delay, self.task_handing_over_effects(task));
    }

    fn thread(&self) -> ThreadId {
        self.event_loop.thread()
    }
}

#[cfg(test)]
mod tests;
