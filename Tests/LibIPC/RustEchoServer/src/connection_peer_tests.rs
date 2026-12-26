/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use ak::time::MonotonicTime;
use libipc_rust::transport::{OutgoingPayload, ReceivedMessage, Transport};
use libipc_rust::{
    Arrival, Connection, ConnectionClosed, DecodeError, DispatchError, DispatchStatus, Dispatcher, EncodeError,
    EncodedMessage, Encoder, Endpoint, EndpointMessage, MessageHeader, Misbehavior, ReplyTo, RequestError,
};

use crate::connection_peer::{Event, Server};
use crate::ipc_types::rust_connection_client::messages::{DidDoubleThroughClient, DoubleNumber, DoubleNumberResponse};
use crate::ipc_types::rust_connection_server::messages::{
    Add, AddAfterDoubling, AddAfterDoublingResponse, AddResponse, DoubleThroughClient, Note, OpenFiles,
    OpenFilesResponse, Stop,
};
use crate::ipc_types::{rust_connection_client, rust_connection_server};

type ClientConnection = Connection<rust_connection_client::Endpoint, rust_connection_server::Endpoint>;

struct End<Local: Endpoint, Peer: Endpoint> {
    connection: Arc<Connection<Local, Peer>>,
    dispatcher: Dispatcher<Local, Peer>,
    arrivals: Receiver<Arrival>,
}

impl<Local: Endpoint, Peer: Endpoint> End<Local, Peer> {
    fn new(transport: Transport) -> Self {
        let (arrival_sender, arrivals) = mpsc::channel();
        let (connection, dispatcher) = Connection::new(transport, move |arrival| {
            let _ = arrival_sender.send(arrival);
        });
        Self {
            connection,
            dispatcher,
            arrivals,
        }
    }

    fn dispatch_next_arrival(&mut self, handler: &mut Local::Handler) -> DispatchStatus {
        let arrival = self.arrivals.recv().unwrap();
        self.dispatcher.dispatch(arrival, handler)
    }

    fn dispatch_until_closed(&mut self, handler: &mut Local::Handler) {
        while self.dispatch_next_arrival(handler) == DispatchStatus::Open {}
    }

    fn dispatch_while_running<Result>(&mut self, handler: &mut Local::Handler, thread: JoinHandle<Result>) -> Result {
        while !thread.is_finished() {
            if let Ok(arrival) = self.arrivals.recv_timeout(Duration::from_millis(1)) {
                self.dispatcher.dispatch(arrival, handler);
            }
        }
        thread.join().unwrap()
    }
}

type ServerEnd = End<rust_connection_server::Endpoint, rust_connection_client::Endpoint>;
type ClientEnd = End<rust_connection_client::Endpoint, rust_connection_server::Endpoint>;

pub(crate) fn transports() -> (Transport, Transport) {
    let (server, handle) = Transport::create_paired().unwrap();
    (server, Transport::from_handle(handle).unwrap())
}

fn ends() -> (ServerEnd, ClientEnd) {
    let (server, client) = transports();
    (End::new(server), End::new(client))
}

fn serve_on_a_thread(mut end: ServerEnd) -> JoinHandle<Vec<Event>> {
    thread::spawn(move || {
        let mut server = Server::new(Arc::clone(&end.connection));
        end.dispatch_until_closed(&mut server);
        server.events
    })
}

struct Client {
    connection: Arc<ClientConnection>,
    notes_to_post_before_doubling: Vec<u32>,
    doubled_through_client: Vec<(u32, u32)>,
    peer_disconnected_count: usize,
}

impl Client {
    fn new(connection: &Arc<ClientConnection>) -> Self {
        Self {
            connection: Arc::clone(connection),
            notes_to_post_before_doubling: Vec::new(),
            doubled_through_client: Vec::new(),
            peer_disconnected_count: 0,
        }
    }
}

impl rust_connection_client::Handler for Client {
    fn double_number(&mut self, message: DoubleNumber) -> Result<DoubleNumberResponse, Misbehavior> {
        for number in self.notes_to_post_before_doubling.drain(..) {
            self.connection.post(Note { number }).unwrap();
        }
        Ok(DoubleNumberResponse {
            doubled: message.number * 2,
        })
    }

    fn did_double_through_client(&mut self, message: DidDoubleThroughClient) -> Result<(), Misbehavior> {
        self.doubled_through_client.push((message.number, message.doubled));
        Ok(())
    }

    fn peer_disconnected(&mut self) {
        self.peer_disconnected_count += 1;
    }
}

#[test]
fn posted_messages_are_dispatched_in_order() {
    let (server, client) = ends();
    let server = serve_on_a_thread(server);
    for number in 0..100 {
        client.connection.post(Note { number }).unwrap();
    }
    client.connection.post(Stop).unwrap();
    let mut expected: Vec<Event> = (0..100).map(Event::Note).collect();
    expected.push(Event::PeerDisconnected);
    assert_eq!(server.join().unwrap(), expected);
}

#[test]
fn pre_encoded_messages_go_in_the_same_queue() {
    let (server, client) = ends();
    let server = serve_on_a_thread(server);
    let (bytes, attachments) = Note { number: 2 }.encode_message().unwrap();
    let payload = OutgoingPayload::Lent {
        bytes: &bytes,
        hand_over: &mut || panic!("An immediate send should leave the bytes with the caller"),
    };
    client.connection.post(Note { number: 1 }).unwrap();
    client.connection.post_encoded(payload, attachments).unwrap();
    client.connection.post(Stop).unwrap();
    assert_eq!(
        server.join().unwrap(),
        [Event::Note(1), Event::Note(2), Event::PeerDisconnected]
    );
}

#[test]
fn a_queued_message_takes_over_its_lent_bytes() {
    // Keep the peer from reading until the transport has to queue messages.
    let (transport, handle) = Transport::create_paired().unwrap();
    let mut expected = Vec::new();
    while transport.pending_message_count() == 0 {
        let (bytes, attachments) = Note { number: 1 }.encode_message().unwrap();
        transport.post_message(bytes, attachments).unwrap();
        expected.push(Event::Note(1));
    }

    let client = ClientEnd::new(transport);
    let (mut bytes, attachments) = Note { number: 2 }.encode_message().unwrap();
    let mut handed_over = false;
    let payload = OutgoingPayload::Lent {
        bytes: &bytes,
        hand_over: &mut || {
            assert!(!handed_over);
            handed_over = true;
            Box::new(bytes.clone())
        },
    };
    client.connection.post_encoded(payload, attachments).unwrap();
    assert!(handed_over);
    bytes.fill(0);

    let server = serve_on_a_thread(ServerEnd::new(Transport::from_handle(handle).unwrap()));
    client.connection.post(Stop).unwrap();
    expected.extend([Event::Note(2), Event::PeerDisconnected]);
    assert_eq!(server.join().unwrap(), expected);
}

#[test]
fn a_thread_requests_while_the_dispatcher_keeps_dispatching() {
    let (server, mut client) = ends();
    let server = serve_on_a_thread(server);
    let mut handler = Client::new(&client.connection);
    let requester = thread::spawn({
        let connection = Arc::clone(&client.connection);
        move || connection.request(AddAfterDoubling { a: 1, b: 2 }).unwrap().sum
    });
    assert_eq!(client.dispatch_while_running(&mut handler, requester), 6);
    client.connection.post(Stop).unwrap();
    assert_eq!(server.join().unwrap(), [Event::PeerDisconnected]);
}

#[test]
fn messages_that_arrive_while_the_dispatcher_requests_are_dispatched_afterwards() {
    let (server, mut client) = ends();
    let server = serve_on_a_thread(server);
    let mut handler = Client::new(&client.connection);
    handler.notes_to_post_before_doubling = vec![10, 11, 12];
    client.connection.post(Note { number: 1 }).unwrap();
    client.connection.post(DoubleThroughClient { number: 5 }).unwrap();
    while handler.doubled_through_client.is_empty() {
        assert_eq!(client.dispatch_next_arrival(&mut handler), DispatchStatus::Open);
    }
    assert_eq!(handler.doubled_through_client, [(5, 10)]);
    client.connection.post(Stop).unwrap();
    assert_eq!(
        server.join().unwrap(),
        [
            Event::Note(1),
            Event::DoubledThroughClient { number: 5, doubled: 10 },
            Event::Note(10),
            Event::Note(11),
            Event::Note(12),
            Event::PeerDisconnected,
        ]
    );
    client.dispatch_until_closed(&mut handler);
    assert_eq!(handler.peer_disconnected_count, 1);
}

/// The endpoint of a server whose responses never encode. Notes do nothing.
struct EndpointWithResponsesThatDoNotEncode;

impl Endpoint for EndpointWithResponsesThatDoNotEncode {
    const MAGIC: u32 = rust_connection_server::Endpoint::MAGIC;
    type End = <rust_connection_server::Endpoint as Endpoint>::End;
    type Message = <rust_connection_server::Endpoint as Endpoint>::Message;
    type Handler = usize;

    fn decode(message: ReceivedMessage) -> Result<Self::Message, DecodeError> {
        rust_connection_server::Endpoint::decode(message)
    }

    fn handle(_: &mut usize, _: Self::Message, _: ReplyTo) -> Result<Option<EncodedMessage>, DispatchError> {
        Err(EncodeError::SizeTooLarge(usize::MAX).into())
    }

    fn peer_disconnected(disconnection_count: &mut usize) {
        *disconnection_count += 1;
    }
}

#[test]
fn a_response_that_does_not_encode_lets_go_of_only_its_request() {
    let (server, client) = transports();
    let mut server = End::<EndpointWithResponsesThatDoNotEncode, rust_connection_client::Endpoint>::new(server);
    let client = ClientEnd::new(client);
    let server = thread::spawn(move || {
        let mut disconnection_count = 0;
        server.dispatch_until_closed(&mut disconnection_count);
        disconnection_count
    });
    for _ in 0..2 {
        assert!(matches!(
            client.connection.request(Add { a: 1, b: 2 }),
            Err(RequestError::Abandoned)
        ));
    }
    client.connection.close();
    assert_eq!(server.join().unwrap(), 1);
}

#[test]
fn requests_of_one_type_from_two_threads_get_their_own_responses() {
    let (server, client) = ends();
    let _server = serve_on_a_thread(server);
    let requesters = [1000, 2000].map(|a| {
        let connection = Arc::clone(&client.connection);
        thread::spawn(move || {
            for b in 0..500 {
                assert_eq!(connection.request(Add { a, b }).unwrap().sum, a + b);
            }
        })
    });
    for requester in requesters {
        requester.join().unwrap();
    }
}

#[test]
fn the_response_to_a_request_that_gave_up_is_dropped() {
    let (mut server, mut client) = ends();
    assert!(matches!(
        client
            .connection
            .request_cancellable(Add { a: 1, b: 2 }, |_| None::<()>),
        Err(RequestError::Cancelled)
    ));
    let gave_up = client
        .connection
        .request_cancellable(Add { a: 3, b: 4 }, |cancellation| {
            cancellation.cancel();
            Some(())
        });
    assert!(matches!(gave_up, Err(RequestError::Cancelled)));
    let requester = thread::spawn({
        let connection = Arc::clone(&client.connection);
        move || connection.request(Add { a: 10, b: 20 }).unwrap().sum
    });
    let mut handler = Server::new(Arc::clone(&server.connection));
    assert_eq!(server.dispatch_while_running(&mut handler, requester), 30);
    assert!(matches!(client.dispatcher.next_message(), Ok(None)));
}

#[test]
fn the_peer_leaving_fails_a_request_that_waits() {
    let (server, client) = ends();
    let requester = thread::spawn({
        let connection = Arc::clone(&client.connection);
        move || connection.request(Add { a: 1, b: 2 })
    });
    assert_eq!(server.arrivals.recv().unwrap().message_count, 1);
    server.connection.close();
    assert!(matches!(requester.join().unwrap(), Err(RequestError::Disconnected)));
    assert!(matches!(
        client.connection.request(Add { a: 1, b: 2 }),
        Err(RequestError::Disconnected | RequestError::Transport(_))
    ));
}

#[test]
fn a_response_that_the_peer_sends_as_it_leaves_is_received() {
    let (mut server, client) = ends();
    let requester = thread::spawn({
        let connection = Arc::clone(&client.connection);
        move || connection.request(Add { a: 1, b: 2 }).unwrap().sum
    });
    let mut handler = Server::new(Arc::clone(&server.connection));
    assert_eq!(server.dispatch_next_arrival(&mut handler), DispatchStatus::Open);
    server.connection.close_after_sending_all_pending_messages();
    assert_eq!(requester.join().unwrap(), 3);
}

fn encoded_header(header: MessageHeader) -> Vec<u8> {
    let mut encoder = Encoder::new();
    encoder.encode(&header).unwrap();
    encoder.finish().0
}

#[test]
fn a_message_the_server_cannot_take_closes_the_connection() {
    let truncated_add = encoded_header(MessageHeader::of::<Add>());
    let unknown_message = encoded_header(MessageHeader {
        message_id: 1000,
        ..MessageHeader::of::<Add>()
    });
    let unknown_endpoint = encoded_header(MessageHeader {
        endpoint_magic: u32::MAX,
        ..MessageHeader::of::<Note>()
    });
    let response = AddResponse { sum: 1 }.encode_message().unwrap().0;
    let refused_note = Note {
        number: Server::REFUSED_NOTE,
    };
    let refused_note = refused_note.encode_message().unwrap().0;
    for bytes in [
        vec![0],
        truncated_add,
        unknown_message,
        unknown_endpoint,
        response,
        refused_note,
    ] {
        let (server, client) = transports();
        let mut server = ServerEnd::new(server);
        let mut handler = Server::new(Arc::clone(&server.connection));
        client.post_message(bytes, vec![]).unwrap();
        client
            .post_message(Note { number: 1 }.encode_message().unwrap().0, vec![])
            .unwrap();
        server.dispatch_until_closed(&mut handler);
        assert_eq!(handler.events, [Event::PeerDisconnected]);
        assert!(!server.connection.is_open());
        assert!(server.connection.peer_misbehavior().is_some());
        assert!(client.receive().is_none());
    }
}

#[test]
fn the_connection_tells_what_the_peer_did_to_close_it() {
    let (server, client) = transports();
    let mut server = ServerEnd::new(server);
    let mut handler = Server::new(Arc::clone(&server.connection));
    assert_eq!(server.connection.peer_misbehavior(), None);
    let refused_note = Note {
        number: Server::REFUSED_NOTE,
    };
    client
        .post_message(refused_note.encode_message().unwrap().0, vec![])
        .unwrap();
    server.dispatch_until_closed(&mut handler);
    assert_eq!(
        server.connection.peer_misbehavior().as_deref(),
        Some("a note the server refuses")
    );
}

#[test]
fn a_message_of_the_peer_endpoint_is_dropped() {
    let (server, client) = transports();
    let mut server = ServerEnd::new(server);
    let mut handler = Server::new(Arc::clone(&server.connection));
    let stray = DidDoubleThroughClient { number: 1, doubled: 2 };
    client.post_message(stray.encode_message().unwrap().0, vec![]).unwrap();
    client
        .post_message(Note { number: 7 }.encode_message().unwrap().0, vec![])
        .unwrap();
    while handler.events.is_empty() {
        assert_eq!(server.dispatch_next_arrival(&mut handler), DispatchStatus::Open);
    }
    assert_eq!(handler.events, [Event::Note(7)]);
    assert!(server.connection.is_open());
}

#[test]
fn the_peer_leaving_is_told_to_the_handler_once() {
    let (server, mut client) = ends();
    let mut handler = Client::new(&client.connection);
    drop(server);
    client.dispatch_until_closed(&mut handler);
    assert_eq!(
        client.dispatcher.dispatch(
            Arrival {
                message_count: 0,
                is_over: true
            },
            &mut handler
        ),
        DispatchStatus::Closed
    );
    assert_eq!(handler.peer_disconnected_count, 1);
    assert!(!client.connection.is_open());
    assert_eq!(client.connection.peer_misbehavior(), None);
}

fn dispatch_until_noted(end: &mut ServerEnd, handler: &mut Server, note_count: usize) {
    let note_count_of = |handler: &Server| {
        handler
            .events
            .iter()
            .filter(|event| matches!(event, Event::Note(_)))
            .count()
    };
    while note_count_of(handler) < note_count {
        end.dispatch_next_arrival(handler);
    }
}

#[test]
fn a_message_waited_for_is_taken_out_of_turn_and_the_others_are_dispatched_in_order() {
    let (mut server, client) = ends();
    let mut handler = Server::new(Arc::clone(&server.connection));
    for number in [1, 2] {
        client.connection.post(Note { number }).unwrap();
    }
    client.connection.post(Stop).unwrap();
    client.connection.post(Note { number: 3 }).unwrap();

    assert!(matches!(server.connection.wait_for_message::<Stop>(None), Ok(Stop)));
    dispatch_until_noted(&mut server, &mut handler, 3);
    assert_eq!(handler.events, [Event::Note(1), Event::Note(2), Event::Note(3)]);
    assert!(server.connection.is_open());
}

#[test]
fn a_wait_for_a_message_gives_up_at_its_deadline() {
    let (mut server, client) = ends();
    let mut handler = Server::new(Arc::clone(&server.connection));
    client.connection.post(Note { number: 1 }).unwrap();
    let deadline = MonotonicTime::now() + ak::time::Duration::from_milliseconds(20);
    assert!(matches!(
        server.connection.wait_for_message::<Stop>(Some(deadline)),
        Err(RequestError::TimedOut)
    ));
    assert!(MonotonicTime::now() >= deadline);
    dispatch_until_noted(&mut server, &mut handler, 1);
    assert_eq!(handler.events, [Event::Note(1)]);
    assert!(server.connection.is_open());
}

#[test]
fn a_wait_for_a_message_takes_one_that_arrives_during_the_wait() {
    let (server, client) = ends();
    let waiter = thread::spawn({
        let connection = Arc::clone(&server.connection);
        move || connection.wait_for_message::<Stop>(None).is_ok()
    });
    while !server.connection.has_blocked_wait_for_message() {
        thread::yield_now();
    }
    client.connection.post(Note { number: 1 }).unwrap();
    client.connection.post(Stop).unwrap();
    assert!(waiter.join().unwrap());
    assert!(server.connection.is_open());
}

#[test]
fn the_peer_leaving_ends_a_wait_for_a_message_and_leaves_what_it_sent_for_the_dispatcher() {
    let (mut server, client) = ends();
    let mut handler = Server::new(Arc::clone(&server.connection));
    let waiter = thread::spawn({
        let connection = Arc::clone(&server.connection);
        move || connection.wait_for_message::<Stop>(None)
    });
    client.connection.post(Note { number: 1 }).unwrap();
    client.connection.post(Note { number: 2 }).unwrap();
    client.connection.close_after_sending_all_pending_messages();
    assert!(matches!(waiter.join().unwrap(), Err(RequestError::Disconnected)));
    server.dispatch_until_closed(&mut handler);
    assert_eq!(
        handler.events,
        [Event::Note(1), Event::Note(2), Event::PeerDisconnected]
    );
    assert!(matches!(
        server.connection.wait_for_message::<Stop>(None),
        Err(RequestError::Disconnected)
    ));
}

#[test]
fn a_message_the_peer_sends_as_it_leaves_ends_a_wait_for_it() {
    let (server, client) = ends();
    client.connection.post(Note { number: 1 }).unwrap();
    client.connection.post(Stop).unwrap();
    client.connection.close_after_sending_all_pending_messages();
    assert!(matches!(server.connection.wait_for_message::<Stop>(None), Ok(Stop)));
}

#[test]
fn closing_the_connection_ends_a_wait_for_a_message() {
    let (server, _client) = ends();
    let waiter = thread::spawn({
        let connection = Arc::clone(&server.connection);
        move || connection.wait_for_message::<Stop>(None)
    });
    while !server.connection.has_blocked_wait_for_message() {
        thread::yield_now();
    }
    server.connection.close();
    assert!(matches!(waiter.join().unwrap(), Err(RequestError::Disconnected)));
}

#[test]
fn a_message_waited_for_that_does_not_decode_closes_the_connection() {
    let (server, client) = transports();
    let server = ServerEnd::new(server);
    client
        .post_message(encoded_header(MessageHeader::of::<Note>()), vec![])
        .unwrap();
    assert!(matches!(
        server.connection.wait_for_message::<Note>(None),
        Err(RequestError::Decode(_))
    ));
    assert!(!server.connection.is_open());
    assert_eq!(
        server.connection.peer_misbehavior().as_deref(),
        Some("Message does not decode: UnexpectedEnd")
    );
    assert!(client.receive().is_none());
}

struct SetWhenDropped(Arc<AtomicBool>);

impl Drop for SetWhenDropped {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

fn request_on_a_thread(connection: &Arc<ClientConnection>, request: Add) -> JoinHandle<u32> {
    let connection = Arc::clone(connection);
    thread::spawn(move || connection.request(request).unwrap().sum)
}

#[test]
fn a_request_cancelled_as_its_wait_starts_fails_and_its_response_is_dropped() {
    let (mut server, mut client) = ends();
    assert!(matches!(
        client
            .connection
            .request_cancellable(Add { a: 1, b: 2 }, |_| None::<()>),
        Err(RequestError::Cancelled)
    ));
    let requester = request_on_a_thread(&client.connection, Add { a: 10, b: 20 });
    let mut handler = Server::new(Arc::clone(&server.connection));
    assert_eq!(server.dispatch_while_running(&mut handler, requester), 30);
    assert!(matches!(client.dispatcher.next_message(), Ok(None)));
    assert!(client.connection.is_open());
}

#[test]
fn another_thread_cancels_a_request_that_waits_and_its_response_is_dropped() {
    let (mut server, mut client) = ends();
    let registration_was_dropped = Arc::new(AtomicBool::new(false));
    let (cancellation_sender, cancellations) = mpsc::channel();
    let requester = thread::spawn({
        let connection = Arc::clone(&client.connection);
        let registration_was_dropped = Arc::clone(&registration_was_dropped);
        move || {
            connection.request_cancellable(Add { a: 1, b: 2 }, |cancellation| {
                cancellation_sender.send(cancellation).unwrap();
                Some(SetWhenDropped(registration_was_dropped))
            })
        }
    });
    let cancellation = cancellations.recv().unwrap();
    assert!(!registration_was_dropped.load(Ordering::Acquire));
    cancellation.cancel();
    assert!(matches!(requester.join().unwrap(), Err(RequestError::Cancelled)));
    assert!(registration_was_dropped.load(Ordering::Acquire));

    let requester = request_on_a_thread(&client.connection, Add { a: 10, b: 20 });
    let mut handler = Server::new(Arc::clone(&server.connection));
    assert_eq!(server.dispatch_while_running(&mut handler, requester), 30);
    assert!(matches!(client.dispatcher.next_message(), Ok(None)));
    assert!(client.connection.is_open());
}

#[test]
fn cancelling_a_request_that_took_its_response_changes_nothing() {
    let (mut server, client) = ends();
    let (cancellation_sender, cancellations) = mpsc::channel();
    let requester = thread::spawn({
        let connection = Arc::clone(&client.connection);
        move || {
            let response = connection.request_cancellable(Add { a: 1, b: 2 }, |cancellation| {
                cancellation_sender.send(cancellation).unwrap();
                Some(())
            });
            response.unwrap().sum
        }
    });
    let mut handler = Server::new(Arc::clone(&server.connection));
    assert_eq!(server.dispatch_while_running(&mut handler, requester), 3);
    cancellations.recv().unwrap().cancel();

    let requester = request_on_a_thread(&client.connection, Add { a: 10, b: 20 });
    assert_eq!(server.dispatch_while_running(&mut handler, requester), 30);
}

// A server whose handler of a note acts on the connection, as a handler that reenters its event loop might.
pub(crate) struct ScriptedServer {
    pub(crate) on_note: Box<dyn FnMut(u32)>,
    pub(crate) events: Vec<Event>,
}

impl ScriptedServer {
    pub(crate) fn new(on_note: impl FnMut(u32) + 'static) -> Self {
        Self {
            on_note: Box::new(on_note),
            events: Vec::new(),
        }
    }
}

impl rust_connection_server::Handler for ScriptedServer {
    fn note(&mut self, message: Note) -> Result<(), Misbehavior> {
        self.events.push(Event::Note(message.number));
        (self.on_note)(message.number);
        Ok(())
    }

    fn add(&mut self, _: Add) -> Result<AddResponse, Misbehavior> {
        Err(Misbehavior("the scripted server only takes notes"))
    }

    fn add_after_doubling(&mut self, _: AddAfterDoubling) -> Result<AddAfterDoublingResponse, Misbehavior> {
        Err(Misbehavior("the scripted server only takes notes"))
    }

    fn double_through_client(&mut self, _: DoubleThroughClient) -> Result<(), Misbehavior> {
        Err(Misbehavior("the scripted server only takes notes"))
    }

    fn open_files(&mut self, _: OpenFiles) -> Result<OpenFilesResponse, Misbehavior> {
        Err(Misbehavior("the scripted server only takes notes"))
    }

    fn stop(&mut self, _: Stop) -> Result<(), Misbehavior> {
        Err(Misbehavior("the scripted server only takes notes"))
    }

    fn peer_disconnected(&mut self) {
        self.events.push(Event::PeerDisconnected);
    }
}

fn wait_for_arrival_of(arrivals: &Receiver<Arrival>, message_count: usize) {
    let mut arrived_count = 0;
    while arrived_count < message_count {
        arrived_count += arrivals.recv().unwrap().message_count;
    }
    assert_eq!(arrived_count, message_count);
}

#[test]
fn closing_the_connection_in_a_handler_keeps_the_rest_from_the_handler() {
    let (mut server, client) = ends();
    for number in [1, 2, 3] {
        client.connection.post(Note { number }).unwrap();
    }
    wait_for_arrival_of(&server.arrivals, 3);

    let connection = Arc::clone(&server.connection);
    let mut handler = ScriptedServer::new(move |_| connection.close());
    let arrival = Arrival {
        message_count: 3,
        is_over: false,
    };
    assert_eq!(server.dispatcher.dispatch(arrival, &mut handler), DispatchStatus::Open);
    assert_eq!(handler.events, [Event::Note(1)]);
    server.dispatch_until_closed(&mut handler);
    assert_eq!(handler.events, [Event::Note(1), Event::PeerDisconnected]);
}

#[test]
fn waiting_for_a_message_takes_it_from_the_current_dispatch_batch() {
    let (mut server, client) = ends();
    for number in [1, 2, 3] {
        client.connection.post(Note { number }).unwrap();
    }
    wait_for_arrival_of(&server.arrivals, 3);

    let taken_number = Rc::new(Cell::new(None));
    let connection = Arc::clone(&server.connection);
    let mut handler = ScriptedServer::new({
        let taken_number = Rc::clone(&taken_number);
        move |number| {
            if number != 1 {
                return;
            }
            let deadline = MonotonicTime::now() + ak::time::Duration::from_seconds(1);
            if let Ok(Note { number }) = connection.wait_for_message::<Note>(Some(deadline)) {
                taken_number.set(Some(number));
            }
        }
    });
    let arrival = Arrival {
        message_count: 3,
        is_over: false,
    };
    assert_eq!(server.dispatcher.dispatch(arrival, &mut handler), DispatchStatus::Open);
    assert_eq!(taken_number.get(), Some(2));
    assert_eq!(handler.events, [Event::Note(1), Event::Note(3)]);
}

#[test]
fn closing_the_connection_drops_what_arrived() {
    let (mut server, client) = ends();
    for number in [1, 2] {
        client.connection.post(Note { number }).unwrap();
    }
    wait_for_arrival_of(&server.arrivals, 2);
    server.connection.close();
    assert!(matches!(
        server.connection.wait_for_message::<Note>(None),
        Err(RequestError::Disconnected)
    ));
    assert_eq!(server.dispatcher.next_message().err(), Some(ConnectionClosed));
}
