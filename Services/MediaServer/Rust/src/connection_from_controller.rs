/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::connection_from_client::{ConnectionFromClient, ProcessHooks, newest_connection};
use crate::ipc_types::media_server_control::{self, messages};
use crate::ipc_types::media_server_control_client::{self, messages as client_messages};
use crate::remote_video_decoder::{CapabilitiesCallback, RemoteVideoDecoder};
use ak::error::Error;
use libaudio_rust::client_connection::AudioServerEnd;
use libcore_rust::event_loop_handle::{EventLoopHandle, LoopBoundWeak};
use libipc_rust::transport::{Transport, TransportCallback};
use libipc_rust::wire::{EndpointMessage, Misbehavior};
use libipc_rust::{ChannelEnd, Connection, DispatcherSlot, Reply};
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::Arc;

pub type ControllerConnection = Connection<media_server_control::Endpoint, media_server_control_client::Endpoint>;
type ControllerDispatcherSlot = DispatcherSlot<media_server_control::Endpoint, media_server_control_client::Endpoint>;

thread_local! {
    pub(crate) static CONTROLLER: RefCell<Option<Rc<ConnectionFromController>>> = const { RefCell::new(None) };
}

pub(crate) fn find_controller() -> Option<Rc<ConnectionFromController>> {
    CONTROLLER.with_borrow(Option::clone)
}

// The Browser's connection, over which it connects renderers to this server and answers the server's requests for
// connections to other services. The server exits when it goes away.
pub struct ConnectionFromController {
    event_loop: EventLoopHandle,
    process_hooks: ProcessHooks,
    connection: Arc<ControllerConnection>,
    dispatcher: ControllerDispatcherSlot,
}

impl ConnectionFromController {
    // The messages of the connection are dispatched on the event loop, whose thread this must be.
    pub fn create(
        transport: Transport,
        event_loop: EventLoopHandle,
        process_hooks: ProcessHooks,
    ) -> Rc<ConnectionFromController> {
        let controller = Rc::new_cyclic(|weak_self: &Weak<ConnectionFromController>| {
            let weak_self = LoopBoundWeak::new(event_loop.clone(), weak_self.clone());
            let (connection, dispatcher) = ControllerDispatcherSlot::connect(transport, move || {
                weak_self.post(|controller| controller.dispatch());
            });
            ConnectionFromController {
                event_loop,
                process_hooks,
                connection,
                dispatcher,
            }
        });
        let replaced_controller = CONTROLLER.replace(Some(controller.clone()));
        assert!(replaced_controller.is_none());
        controller
    }

    fn post<Message: EndpointMessage<Endpoint = media_server_control_client::Endpoint>>(&self, message: Message) {
        let _ = self.connection.post(message);
    }

    fn dispatch(self: &Rc<Self>) {
        let mut handler = Rc::clone(self);
        self.dispatcher.dispatch_arrived(&mut handler);
    }

    fn die(&self) {
        drop(CONTROLLER.take());
        (self.process_hooks.terminate_immediately)(0);
    }

    // Has the Browser hand the client to the AudioServer, or drop it.
    pub fn connect_to_audio_server(&self, client: AudioServerEnd) {
        self.post(client_messages::RequestAudioServerConnection { client });
    }

    // Has the Browser hand a client to this server's VideoDecoderServer, once it has one. The callback gets the transport
    // of the client then, on this thread, so that its user does not count the wait for the server as the server's own.
    pub fn request_video_decoder_server_transport(&self, callback: TransportCallback) {
        let (transport, client) = match ChannelEnd::with_transport_of_peer() {
            Ok(channel) => channel,
            Err(error) => {
                callback(Err(error.into()));
                return;
            }
        };
        let result = self.connection.call(
            client_messages::RequestVideoDecoderServerConnection { client },
            move |response| {
                callback(
                    response
                        .map(|_| transport)
                        .map_err(|_| Error::from_string_literal("The Browser did not connect a video decoder server")),
                );
            },
        );
        if let Err(unsent) = result {
            unsent.fail();
        }
    }

    pub fn report_unresponsive_video_decoder_server(&self) {
        self.post(client_messages::VideoDecoderServerUnresponsive);
    }

    pub fn request_video_decoder_capabilities(&self, callback: CapabilitiesCallback) {
        let result = self
            .connection
            .call(client_messages::RequestVideoDecoderCapabilities, move |response| {
                callback(response.ok().and_then(|response| response.capabilities));
            });
        if let Err(unsent) = result {
            unsent.fail();
        }
    }
}

impl media_server_control::Handler for Rc<ConnectionFromController> {
    fn connect_new_client(
        &mut self,
        message: messages::ConnectNewClient,
        reply: Reply<messages::ConnectNewClientResponse>,
    ) -> Result<(), Misbehavior> {
        match message.client.into_transport() {
            // The connections of this thread own the new one until its peer disconnects.
            Ok(transport) => {
                ConnectionFromClient::create(transport, self.event_loop.clone(), self.process_hooks);
            }
            Err(error) => ak::dbgln!("Failed to connect a media client: {}", error),
        }
        reply.send(messages::ConnectNewClientResponse);
        Ok(())
    }

    fn connect_video_presentation_channel(
        &mut self,
        message: messages::ConnectVideoPresentationChannel,
    ) -> Result<(), Misbehavior> {
        let Some(renderer) = newest_connection() else {
            ak::dbgln!("MediaServer: No renderer connection to take a video presentation channel");
            return Ok(());
        };
        renderer.install_video_presentation_channel(message.client);
        Ok(())
    }

    fn set_video_decoder_capabilities(
        &mut self,
        message: messages::SetVideoDecoderCapabilities,
    ) -> Result<(), Misbehavior> {
        RemoteVideoDecoder::set_capabilities(message.capabilities.as_deref());
        Ok(())
    }

    fn peer_disconnected(&mut self) {
        self.die();
    }
}
