/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::ipc_types::video_decoder_server_control::{self, messages};
use crate::ipc_types::video_decoder_server_control_client;
use crate::video_decoder_server_connection::VideoDecoderServerConnection;
use libcore_rust::event_loop_handle::{EventLoopHandle, LoopBoundWeak};
use libipc_rust::transport::Transport;
use libipc_rust::wire::Misbehavior;
use libipc_rust::{DispatcherSlot, Reply};
use libmedia_rust::decoder_capabilities::{CodecQuery, VideoDecoderCapabilitiesTable};
use libmedia_rust::video_decoder_registry::{VideoDecoderRegistration, video_decoder_set_capabilities};
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::Arc;

// Not 1, which is also the status of a process that Core::Process::terminate() ends on Windows.
const MISBEHAVING_CLIENT_EXIT_STATUS: i32 = 2;

type ControlDispatcherSlot =
    DispatcherSlot<video_decoder_server_control::Endpoint, video_decoder_server_control_client::Endpoint>;

// The control plane of the VideoDecoderServer, spoken only by the Browser over the initial socket. It connects the one
// client the server serves, or only asks what the server can decode; the server exits when either the Browser or that
// client goes away.
pub struct ControlConnection {
    event_loop: EventLoopHandle,
    dispatcher: ControlDispatcherSlot,
    terminate_immediately: fn(status: i32),

    hosted_decoders: &'static [VideoDecoderRegistration],
    client: RefCell<Option<Arc<VideoDecoderServerConnection>>>,
}

impl ControlConnection {
    // The messages of the connection are dispatched on the event loop, whose thread this must be.
    pub fn construct(
        transport: Transport,
        event_loop: EventLoopHandle,
        hosted_decoders: &'static [VideoDecoderRegistration],
        terminate_immediately: fn(status: i32),
    ) -> Rc<ControlConnection> {
        Rc::new_cyclic(|weak_self: &Weak<ControlConnection>| {
            let weak_self = LoopBoundWeak::new(event_loop.clone(), weak_self.clone());
            let (_, dispatcher) = ControlDispatcherSlot::connect(transport, move || {
                weak_self.post(|control_connection| control_connection.dispatch());
            });
            ControlConnection {
                event_loop,
                dispatcher,
                terminate_immediately,
                hosted_decoders,
                client: RefCell::new(None),
            }
        })
    }

    fn dispatch(self: &Rc<Self>) {
        let mut handler = Rc::clone(self);
        self.dispatcher.dispatch_arrived(&mut handler);
    }

    fn die(&self) {
        (self.terminate_immediately)(0);
    }
}

impl video_decoder_server_control::Handler for Rc<ControlConnection> {
    fn connect_new_client(
        &mut self,
        message: messages::ConnectNewClient,
        reply: Reply<messages::ConnectNewClientResponse>,
    ) -> Result<(), Misbehavior> {
        if self.client.borrow().is_some() {
            return Err(Misbehavior("The video decoder server serves only one client"));
        }

        let transport = match message.client.into_transport() {
            Ok(transport) => transport,
            Err(error) => {
                ak::dbgln!("Failed to connect a video decoder client: {}", error);
                return Ok(());
            }
        };

        // Once its client is gone, the server has nothing left to do.
        let client = VideoDecoderServerConnection::construct(transport, self.event_loop.clone(), self.hosted_decoders);
        let terminate_immediately = self.terminate_immediately;
        client.set_on_death(Some(Box::new(move |client_misbehavior| {
            let Some(client_misbehavior) = client_misbehavior else {
                terminate_immediately(0);
                return;
            };
            ak::report_main_returned_error(&format!("The client misbehaved: {client_misbehavior}"));
            terminate_immediately(MISBEHAVING_CLIENT_EXIT_STATUS);
        })));
        *self.client.borrow_mut() = Some(client);
        reply.send(messages::ConnectNewClientResponse);
        Ok(())
    }

    fn decoder_capabilities(
        &mut self,
        _: messages::DecoderCapabilities,
        reply: Reply<messages::DecoderCapabilitiesResponse>,
    ) -> Result<(), Misbehavior> {
        let table = VideoDecoderCapabilitiesTable::create(|codec| {
            video_decoder_set_capabilities(self.hosted_decoders, &CodecQuery::new(codec))
        });
        match table.to_bytes() {
            Ok(capabilities) => reply.send(messages::DecoderCapabilitiesResponse { capabilities }),
            Err(error) => ak::dbgln!("Failed to encode the decoders' capabilities: {:?}", error),
        }
        Ok(())
    }

    fn peer_disconnected(&mut self) {
        self.die();
    }
}
