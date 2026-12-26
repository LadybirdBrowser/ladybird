/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Connections of a thread that runs an event loop of LibCore.

use crate::transport::Transport;
use crate::wire::{Endpoint, EndpointMessage};
use crate::{ArrivedMessages, Connection, DispatcherSlot, TransportHandle};
use libcore_rust::core_event_loop::CoreEventLoop;
use libcore_rust::event_loop_handle::LoopBoundWeak;
use std::io;
use std::rc::{Rc, Weak};
use std::sync::Arc;

type TakeMessages<Local, Peer> = dyn Fn(ArrivedMessages<'_, Local, Peer>);

/// A connection whose messages are taken on turns of the event loop of their own. Dropping it closes the connection.
pub struct HostedConnection<Local: Endpoint, Peer: Endpoint> {
    connection: Arc<Connection<Local, Peer>>,
    dispatcher: DispatcherSlot<Local, Peer>,
    take_messages: Box<TakeMessages<Local, Peer>>,
}

impl<Local: Endpoint, Peer: Endpoint> HostedConnection<Local, Peer> {
    pub fn take_up(
        end: Local::End,
        take_messages: impl Fn(ArrivedMessages<'_, Local, Peer>) + 'static,
    ) -> io::Result<Rc<Self>> {
        let handle: TransportHandle = end.into();
        Ok(Self::new(Transport::from_handle(handle.0)?, take_messages))
    }

    pub fn new(transport: Transport, take_messages: impl Fn(ArrivedMessages<'_, Local, Peer>) + 'static) -> Rc<Self> {
        Rc::new_cyclic(|this: &Weak<Self>| {
            let this = LoopBoundWeak::new(CoreEventLoop::current(), this.clone());
            let (connection, dispatcher) = DispatcherSlot::connect(transport, move || {
                this.post(|this| this.take_arrived());
            });
            Self {
                connection,
                dispatcher,
                take_messages: Box::new(take_messages),
            }
        })
    }

    pub fn connection(&self) -> &Arc<Connection<Local, Peer>> {
        &self.connection
    }

    /// Has the messages that have arrived taken on this turn of the event loop.
    pub fn take_arrived(&self) {
        (self.take_messages)(self.dispatcher.take_arrived());
    }

    /// As `DispatcherSlot::close()`.
    pub fn close(&self) {
        self.dispatcher.close();
    }

    /// A message for a peer that is gone is dropped.
    pub fn post<M: EndpointMessage<Endpoint = Peer>>(&self, message: M) {
        let _ = self.connection.post(message);
    }
}
