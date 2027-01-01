/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::sync::{Arc, Mutex};

use crate::connection::{Arrival, Connection, DispatchStatus, Dispatcher};
use crate::transport::{Transport, lock};
use crate::transport_handle::TransportHandle;
use crate::wire::{Endpoint, MessageHeader};

enum SlotState<Local: Endpoint, Peer: Endpoint> {
    Idle(Dispatcher<Local, Peer>),
    Dispatching,
    Closed,
}

/// Keeps the dispatcher of a connection for the thread that handles its messages, and asks for a dispatch on that
/// thread whenever something is there to hand out. Dropping the slot closes the connection.
pub struct DispatcherSlot<Local: Endpoint, Peer: Endpoint> {
    connection: Arc<Connection<Local, Peer>>,
    state: Mutex<SlotState<Local, Peer>>,
    request_dispatch: Arc<dyn Fn() + Send + Sync>,
}

impl<Local: Endpoint, Peer: Endpoint> DispatcherSlot<Local, Peer> {
    /// `request_dispatch` must get `dispatch_arrived()` or `take_arrived()` called on the thread that handles the
    /// messages, after it has returned. The IPC IO thread calls it for every arrival, while it holds a lock. The
    /// handling thread calls it when a dispatch leaves something behind. What it captures is dropped with the slot.
    pub fn connect(
        transport: Transport,
        request_dispatch: impl Fn() + Send + Sync + 'static,
    ) -> (Arc<Connection<Local, Peer>>, Self) {
        let request_dispatch: Arc<dyn Fn() + Send + Sync> = Arc::new(request_dispatch);
        let request_of_slot = Arc::downgrade(&request_dispatch);
        let (connection, dispatcher) = Connection::new(transport, move |_| {
            if let Some(request_dispatch) = request_of_slot.upgrade() {
                request_dispatch();
            }
        });
        let slot = Self {
            connection: Arc::clone(&connection),
            state: Mutex::new(SlotState::Idle(dispatcher)),
            request_dispatch,
        };
        (connection, slot)
    }

    /// As `connect()`, for the end of a channel that this process was handed.
    pub fn take_up(
        end: Local::End,
        request_dispatch: impl Fn() + Send + Sync + 'static,
    ) -> std::io::Result<(Arc<Connection<Local, Peer>>, Self)> {
        let handle: TransportHandle = end.into();
        Ok(Self::connect(Transport::from_handle(handle.0)?, request_dispatch))
    }

    /// Hands the handler the messages that had arrived when this was called, in order, and tells it that the peer is
    /// gone once none can come after them. Messages that arrive meanwhile are left for the dispatch this asks for.
    /// Does nothing while another dispatch of the slot is under way, which asks for one in its place.
    pub fn dispatch_arrived(&self, handler: &mut Local::Handler) -> DispatchStatus {
        let mut arrived = self.take_arrived();
        while arrived.dispatch_next(handler) {}
        drop(arrived);
        if matches!(*lock(&self.state), SlotState::Closed) {
            return DispatchStatus::Closed;
        }
        DispatchStatus::Open
    }

    /// As `dispatch_arrived()`, for a caller that acts between messages.
    pub fn take_arrived(&self) -> ArrivedMessages<'_, Local, Peer> {
        let mut remaining = Arrival {
            message_count: 0,
            is_over: false,
        };
        let mut dispatcher = {
            let mut state = lock(&self.state);
            match std::mem::replace(&mut *state, SlotState::Dispatching) {
                SlotState::Idle(dispatcher) => Some(dispatcher),
                busy_or_closed => {
                    *state = busy_or_closed;
                    None
                }
            }
        };
        if let Some(dispatcher) = &mut dispatcher {
            remaining = dispatcher.take_arrived();
        }
        ArrivedMessages {
            slot: self,
            dispatcher,
            remaining,
            leaves_messages: false,
        }
    }

    /// Closes the connection, as `Connection::close()` does. A dispatch that is under way hands out nothing more.
    /// Ends the unanswered requests of both sides here on the dispatch thread before returning.
    pub fn close(&self) {
        self.connection.close();
        let state = std::mem::replace(&mut *lock(&self.state), SlotState::Closed);
        self.connection.end_unanswered_requests();
        drop(state);
    }
}

impl<Local: Endpoint, Peer: Endpoint> Drop for DispatcherSlot<Local, Peer> {
    fn drop(&mut self) {
        // The IO thread is done with the dispatch request once this returns, so it is not the one to drop it.
        self.connection.close();
    }
}

/// The messages that one dispatch hands out. Dropping it gives the dispatcher back to the slot.
pub struct ArrivedMessages<'slot, Local: Endpoint, Peer: Endpoint> {
    slot: &'slot DispatcherSlot<Local, Peer>,
    // None if another dispatch had the dispatcher, or the slot was closed.
    dispatcher: Option<Dispatcher<Local, Peer>>,
    remaining: Arrival,
    leaves_messages: bool,
}

impl<Local: Endpoint, Peer: Endpoint> ArrivedMessages<'_, Local, Peer> {
    /// The header of the message that `dispatch_next()` hands out next, if there is one.
    pub fn next_header(&self) -> Option<MessageHeader> {
        self.dispatcher.as_ref()?.header_of_next_taken_message()
    }

    pub fn peer_is_gone(&self) -> bool {
        self.remaining.is_over
    }

    /// Leaves the messages that remain, without asking for a dispatch that takes them. The caller has one made.
    pub fn leave_messages(&mut self) {
        self.leaves_messages = true;
    }

    /// Hands the handler the next message, and tells it that the peer is gone after the last one, if it is. False
    /// once nothing is left for this dispatch to hand out.
    pub fn dispatch_next(&mut self, handler: &mut Local::Handler) -> bool {
        let Some(dispatcher) = &mut self.dispatcher else {
            return false;
        };
        if dispatcher.is_closed() {
            return false;
        }
        let message_count = if dispatcher.has_taken_messages() {
            self.remaining.message_count.min(1)
        } else {
            0
        };
        self.remaining.message_count = self.remaining.message_count.saturating_sub(1);
        let is_over = self.remaining.is_over && (message_count == 0 || self.remaining.message_count == 0);
        if message_count == 0 && !is_over {
            return false;
        }
        dispatcher.dispatch(Arrival { message_count, is_over }, handler);
        true
    }
}

impl<Local: Endpoint, Peer: Endpoint> Drop for ArrivedMessages<'_, Local, Peer> {
    fn drop(&mut self) {
        let Some(mut dispatcher) = self.dispatcher.take() else {
            return;
        };
        let mut state = lock(&self.slot.state);
        if dispatcher.is_closed() || matches!(*state, SlotState::Closed) {
            *state = SlotState::Closed;
            drop(state);
            return;
        }
        let needs_another_dispatch = dispatcher.has_more_to_dispatch();
        *state = SlotState::Idle(dispatcher);
        drop(state);
        if needs_another_dispatch && !self.leaves_messages {
            (self.slot.request_dispatch)();
        }
    }
}
