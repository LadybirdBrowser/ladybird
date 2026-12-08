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
use libipc_rust::{Connection, DispatcherSlot};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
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

    transport_requests: RefCell<HashMap<u64, TransportRequest>>,
    next_transport_request_id: Cell<u64>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RequestedServer {
    AudioServer,
    VideoDecoderServer,
}

struct TransportRequest {
    server: RequestedServer,
    callback: TransportCallback,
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
                transport_requests: RefCell::new(HashMap::new()),
                next_transport_request_id: Cell::new(1),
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
        let transport_requests = self.transport_requests.take();
        for (_, request) in transport_requests {
            (request.callback)(Err(Error::from_string_literal("The Browser's connection is gone")));
        }
        drop(CONTROLLER.take());
        (self.process_hooks.terminate_immediately)(0);
    }

    // Asks the Browser for this server's connection to the AudioServer. The callback runs on this thread when the
    // answer arrives.
    pub fn request_audio_server_transport(&self, callback: TransportCallback) {
        let request_id = self.add_transport_request(RequestedServer::AudioServer, callback);
        self.post(client_messages::RequestAudioServerConnection { request_id });
    }

    // Asks the Browser for this server's connection to its VideoDecoderServer. The Browser answers once it has one,
    // and the callback runs on this thread when the answer arrives.
    pub fn request_video_decoder_server_transport(&self, callback: TransportCallback) {
        let request_id = self.add_transport_request(RequestedServer::VideoDecoderServer, callback);
        self.post(client_messages::RequestVideoDecoderServerConnection { request_id });
    }

    fn add_transport_request(&self, server: RequestedServer, callback: TransportCallback) -> u64 {
        let request_id = self.next_transport_request_id.get();
        self.next_transport_request_id.set(request_id.wrapping_add(1));
        self.transport_requests
            .borrow_mut()
            .insert(request_id, TransportRequest { server, callback });
        request_id
    }

    // Takes the request only if it was made for the given server.
    fn take_transport_request(&self, request_id: u64, server: RequestedServer) -> Option<TransportCallback> {
        let mut transport_requests = self.transport_requests.borrow_mut();
        if transport_requests.get(&request_id)?.server != server {
            return None;
        }
        transport_requests.remove(&request_id).map(|request| request.callback)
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

    fn audio_server_connection_ready(
        &mut self,
        message: messages::AudioServerConnectionReady,
    ) -> Result<(), Misbehavior> {
        let callback = self.take_transport_request(message.request_id, RequestedServer::AudioServer);
        let Some(callback) = callback else {
            return Err(Misbehavior("An audio server connection answered no request"));
        };
        let Some(handle) = message.handle else {
            callback(Err(Error::from_string_literal(
                "The Browser did not connect an audio server",
            )));
            return Ok(());
        };
        callback(Transport::from_handle(handle.0).map_err(Error::from));
        Ok(())
    }

    fn video_decoder_server_connection_ready(
        &mut self,
        message: messages::VideoDecoderServerConnectionReady,
    ) -> Result<(), Misbehavior> {
        let callback = self.take_transport_request(message.request_id, RequestedServer::VideoDecoderServer);
        let Some(callback) = callback else {
            return Err(Misbehavior("A video decoder server connection answered no request"));
        };
        let Some(handle) = message.handle else {
            callback(Err(Error::from_string_literal(
                "The Browser did not connect a video decoder server",
            )));
            return Ok(());
        };
        callback(Transport::from_handle(handle.0).map_err(Error::from));
        Ok(())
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
