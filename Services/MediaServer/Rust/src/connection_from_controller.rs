/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::connection_from_client::{ConnectionFromClient, ProcessHooks, find_connection};
use crate::ipc_types::media_server_control::{self, messages};
use crate::ipc_types::media_server_control_client::{self, messages as client_messages};
use ak::error::Error;
use libcore_rust::event_loop_handle::{EventLoopHandle, LoopBoundWeak};
use libipc_rust::transport::{Transport, TransportCallback};
use libipc_rust::wire::{EndpointMessage, Misbehavior};
use libipc_rust::{Connection, DispatcherSlot, TransportHandle};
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

fn transport_from(handle: Option<TransportHandle>, failure: &'static str) -> Result<Transport, Error> {
    let handle = handle.ok_or_else(|| Error::from_string_literal(failure))?;
    Transport::from_handle(handle.0).map_err(Error::from)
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

    // Asks the Browser for this server's connection to the AudioServer. The callback runs on this thread when the
    // answer arrives.
    pub fn request_audio_server_transport(&self, callback: TransportCallback) {
        let result = self
            .connection
            .call(client_messages::RequestAudioServerConnection, move |response| {
                let handle = response.ok().and_then(|response| response.handle);
                callback(transport_from(handle, "The Browser did not connect an audio server"));
            });
        if let Err(unsent) = result {
            unsent.fail();
        }
    }

    // Asks the Browser for this server's connection to its VideoDecoderServer. The Browser answers once it has one,
    // and the callback runs on this thread when the answer arrives.
    pub fn request_video_decoder_server_transport(&self, callback: TransportCallback) {
        let result = self
            .connection
            .call(client_messages::RequestVideoDecoderServerConnection, move |response| {
                let handle = response.ok().and_then(|response| response.handle);
                callback(transport_from(
                    handle,
                    "The Browser did not connect a video decoder server",
                ));
            });
        if let Err(unsent) = result {
            unsent.fail();
        }
    }

    pub fn report_unresponsive_video_decoder_server(&self) {
        self.post(client_messages::VideoDecoderServerUnresponsive);
    }
}

impl media_server_control::Handler for Rc<ConnectionFromController> {
    fn connect_new_client(
        &mut self,
        _: messages::ConnectNewClient,
    ) -> Result<messages::ConnectNewClientResponse, Misbehavior> {
        let connection = match ConnectionFromClient::create_renderer_connection(&self.event_loop, self.process_hooks) {
            Ok(connection) => connection,
            Err(error) => {
                ak::dbgln!("Failed to connect a media client: {}", error);
                return Ok(messages::ConnectNewClientResponse {
                    handle: None,
                    client_id: -1,
                });
            }
        };
        Ok(messages::ConnectNewClientResponse {
            handle: Some(connection.handle),
            client_id: connection.client_id,
        })
    }

    fn connect_video_presentation_channel(
        &mut self,
        message: messages::ConnectVideoPresentationChannel,
    ) -> Result<(), Misbehavior> {
        let Some(renderer) = find_connection(message.client_id) else {
            ak::dbgln!(
                "MediaServer: No renderer connection {} to take a video presentation channel",
                message.client_id
            );
            return Ok(());
        };
        renderer.install_video_presentation_channel(message.handle);
        Ok(())
    }

    fn peer_disconnected(&mut self) {
        self.die();
    }
}
