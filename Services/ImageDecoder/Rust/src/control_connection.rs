/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::ipc_types::image_decoder_control::{self, messages};
use crate::ipc_types::image_decoder_control_client;
use crate::server::Server;
use libcore_rust::event_loop_handle::LoopBoundWeak;
use libipc_rust::DispatcherSlot;
use libipc_rust::transport::Transport;
use libipc_rust::wire::Misbehavior;
use std::rc::{Rc, Weak};

/// What only the Browser speaks, over the initial socket. It connects the clients, and keeps the decoder running while it
/// lasts.
pub struct ControlConnection {
    server: Rc<Server>,
    dispatcher: DispatcherSlot<image_decoder_control::Endpoint, image_decoder_control_client::Endpoint>,
}

impl ControlConnection {
    pub fn construct(server: Rc<Server>, transport: Transport) -> Rc<Self> {
        Rc::new_cyclic(|weak_self: &Weak<Self>| {
            let weak_self = LoopBoundWeak::new(server.event_loop.clone(), weak_self.clone());
            let (_, dispatcher) = DispatcherSlot::connect(transport, move || {
                weak_self.post(|connection| connection.dispatch());
            });
            Self { server, dispatcher }
        })
    }

    fn dispatch(self: &Rc<Self>) {
        let mut handler = Rc::clone(self);
        self.dispatcher.dispatch_arrived(&mut handler);
    }
}

impl image_decoder_control::Handler for Rc<ControlConnection> {
    fn connect_new_client(&mut self, message: messages::ConnectNewClient) -> Result<(), Misbehavior> {
        match message.client.into_transport() {
            Ok(transport) => self.server.serve(transport),
            Err(error) => ak::dbgln!("ImageDecoder: Could not take up a client: {error}"),
        }
        Ok(())
    }

    fn peer_disconnected(&mut self) {
        self.server.browser_let_go();
    }
}
