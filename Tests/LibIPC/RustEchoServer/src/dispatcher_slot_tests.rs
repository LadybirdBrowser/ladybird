/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;

use libipc_rust::transport::Transport;
use libipc_rust::{Connection, DispatchStatus, DispatcherSlot};

use crate::connection_peer::Event;
use crate::connection_peer_tests::{ScriptedServer, transports};
use crate::ipc_types::rust_connection_server::messages::Note;
use crate::ipc_types::{rust_connection_client, rust_connection_server};

type ServerSlot = DispatcherSlot<rust_connection_server::Endpoint, rust_connection_client::Endpoint>;
type ServerConnection = Connection<rust_connection_server::Endpoint, rust_connection_client::Endpoint>;
type ClientConnection = Connection<rust_connection_client::Endpoint, rust_connection_server::Endpoint>;

#[derive(Default)]
struct Arrived {
    message_count: AtomicUsize,
    peer_is_gone: AtomicBool,
}

// The end whose slot is tested, which dispatches on the thread of the test when the test says so.
struct ServerEnd {
    connection: Arc<ServerConnection>,
    slot: ServerSlot,
    dispatch_requests: Receiver<()>,
    // What had arrived when the IO thread last asked for a dispatch.
    arrived: Arc<Arrived>,
    // How often a dispatch asked for another one.
    follow_up_count: Arc<AtomicUsize>,
}

impl ServerEnd {
    fn new(transport: Transport) -> Rc<Self> {
        // The IO thread shows the observer what arrives before it asks for the dispatch of it.
        let observed = Arc::new(Arrived::default());
        let observer = Box::new({
            let observed = Arc::clone(&observed);
            move |bytes: &[u8]| {
                if bytes.is_empty() {
                    observed.peer_is_gone.store(true, Ordering::Release);
                } else {
                    observed.message_count.fetch_add(1, Ordering::AcqRel);
                }
            }
        });
        drop(transport.set_incoming_message_observer(Some(observer)));

        let arrived = Arc::new(Arrived::default());
        let follow_up_count = Arc::new(AtomicUsize::new(0));
        let dispatching_thread = thread::current().id();
        let (request_sender, dispatch_requests) = mpsc::channel();
        let (connection, slot) = ServerSlot::connect(transport, {
            let arrived = Arc::clone(&arrived);
            let follow_up_count = Arc::clone(&follow_up_count);
            move || {
                if thread::current().id() == dispatching_thread {
                    follow_up_count.fetch_add(1, Ordering::AcqRel);
                } else {
                    let message_count = observed.message_count.load(Ordering::Acquire);
                    arrived.message_count.store(message_count, Ordering::Release);
                    let peer_is_gone = observed.peer_is_gone.load(Ordering::Acquire);
                    arrived.peer_is_gone.store(peer_is_gone, Ordering::Release);
                }
                let _ = request_sender.send(());
            }
        });
        Rc::new(Self {
            connection,
            slot,
            dispatch_requests,
            arrived,
            follow_up_count,
        })
    }

    fn wait_until_arrived(&self, message_count: usize) {
        while self.arrived.message_count.load(Ordering::Acquire) < message_count {
            self.dispatch_requests.recv().unwrap();
        }
        assert_eq!(self.arrived.message_count.load(Ordering::Acquire), message_count);
    }

    fn wait_until_peer_is_gone(&self) {
        while !self.arrived.peer_is_gone.load(Ordering::Acquire) {
            self.dispatch_requests.recv().unwrap();
        }
    }

    fn follow_up_count(&self) -> usize {
        self.follow_up_count.load(Ordering::Acquire)
    }
}

fn ends() -> (Rc<ServerEnd>, Arc<ClientConnection>) {
    let (server, client) = transports();
    let (client, _) = ClientConnection::new(client, |_| {});
    (ServerEnd::new(server), client)
}

fn post_notes(client: &ClientConnection, numbers: impl IntoIterator<Item = u32>) {
    for number in numbers {
        client.post(Note { number }).unwrap();
    }
}

fn notes(numbers: impl IntoIterator<Item = u32>) -> Vec<Event> {
    numbers.into_iter().map(Event::Note).collect()
}

#[test]
fn what_arrives_during_a_dispatch_is_left_for_the_dispatch_it_asks_for() {
    let (server, client) = ends();
    post_notes(&client, [1, 2]);
    server.wait_until_arrived(2);

    let mut handler = ScriptedServer::new({
        let server = Rc::clone(&server);
        move |number| {
            if number == 1 {
                post_notes(&client, [3]);
                server.wait_until_arrived(3);
            }
        }
    });
    assert_eq!(server.slot.dispatch_arrived(&mut handler), DispatchStatus::Open);
    assert_eq!(handler.events, notes([1, 2]));
    assert_eq!(server.follow_up_count(), 1);
    assert_eq!(server.slot.dispatch_arrived(&mut handler), DispatchStatus::Open);
    assert_eq!(handler.events, notes([1, 2, 3]));
    assert_eq!(server.slot.dispatch_arrived(&mut handler), DispatchStatus::Open);
    assert_eq!(handler.events.len(), 3);
    assert_eq!(server.follow_up_count(), 1);
}

#[test]
fn a_dispatch_that_leaves_nothing_behind_asks_for_no_other() {
    let (server, client) = ends();
    post_notes(&client, [1, 2]);
    server.wait_until_arrived(2);
    let mut handler = ScriptedServer::new(|_| {});
    assert_eq!(server.slot.dispatch_arrived(&mut handler), DispatchStatus::Open);
    assert_eq!(handler.events, notes([1, 2]));
    assert_eq!(server.follow_up_count(), 0);
}

#[test]
fn a_peer_that_leaves_during_a_dispatch_is_told_of_by_the_dispatch_it_asks_for() {
    let (server, client) = ends();
    post_notes(&client, [1]);
    server.wait_until_arrived(1);

    let mut handler = ScriptedServer::new({
        let server = Rc::clone(&server);
        move |_| {
            post_notes(&client, [2]);
            client.close_after_sending_all_pending_messages();
            server.wait_until_peer_is_gone();
        }
    });
    assert_eq!(server.slot.dispatch_arrived(&mut handler), DispatchStatus::Open);
    assert_eq!(handler.events, notes([1]));
    assert_eq!(server.follow_up_count(), 1);
    handler.on_note = Box::new(|_| {});
    assert_eq!(server.slot.dispatch_arrived(&mut handler), DispatchStatus::Closed);
    assert_eq!(
        handler.events,
        [Event::Note(1), Event::Note(2), Event::PeerDisconnected]
    );
    assert_eq!(server.slot.dispatch_arrived(&mut handler), DispatchStatus::Closed);
    assert_eq!(handler.events.len(), 3);
    assert_eq!(server.follow_up_count(), 1);
}

#[test]
fn a_peer_that_left_is_told_of_once_its_last_messages_are_dispatched() {
    let (server, client) = ends();
    post_notes(&client, [1]);
    client.close_after_sending_all_pending_messages();
    server.wait_until_peer_is_gone();
    let mut handler = ScriptedServer::new(|_| {});
    assert_eq!(server.slot.dispatch_arrived(&mut handler), DispatchStatus::Closed);
    assert_eq!(handler.events, [Event::Note(1), Event::PeerDisconnected]);
    assert_eq!(server.follow_up_count(), 0);
}

#[test]
fn a_dispatch_asked_for_while_a_handler_runs_loses_neither_messages_nor_the_end() {
    let (server, client) = ends();
    post_notes(&client, [1]);
    server.wait_until_arrived(1);

    let nested_status = Rc::new(Cell::new(None));
    let mut handler = ScriptedServer::new({
        let server = Rc::clone(&server);
        let nested_status = Rc::clone(&nested_status);
        move |_| {
            post_notes(&client, [2, 3]);
            client.close_after_sending_all_pending_messages();
            server.wait_until_peer_is_gone();
            let mut nested_handler = ScriptedServer::new(|_| {});
            nested_status.set(Some(server.slot.dispatch_arrived(&mut nested_handler)));
            assert!(nested_handler.events.is_empty());
        }
    });
    assert_eq!(server.slot.dispatch_arrived(&mut handler), DispatchStatus::Open);
    assert_eq!(nested_status.get(), Some(DispatchStatus::Open));
    assert_eq!(handler.events, notes([1]));
    assert_eq!(server.follow_up_count(), 1);
    handler.on_note = Box::new(|_| {});
    assert_eq!(server.slot.dispatch_arrived(&mut handler), DispatchStatus::Closed);
    assert_eq!(
        handler.events,
        [Event::Note(1), Event::Note(2), Event::Note(3), Event::PeerDisconnected]
    );
}

#[test]
fn closing_the_connection_in_a_handler_keeps_the_rest_from_the_handler() {
    let (server, client) = ends();
    post_notes(&client, [1, 2, 3]);
    server.wait_until_arrived(3);

    let connection = Arc::clone(&server.connection);
    let mut handler = ScriptedServer::new(move |_| connection.close());
    assert_eq!(server.slot.dispatch_arrived(&mut handler), DispatchStatus::Open);
    assert_eq!(handler.events, notes([1]));
    assert_eq!(server.follow_up_count(), 1);
    assert_eq!(server.slot.dispatch_arrived(&mut handler), DispatchStatus::Closed);
    assert_eq!(handler.events, [Event::Note(1), Event::PeerDisconnected]);
}

#[test]
fn closing_the_slot_in_a_handler_keeps_the_rest_from_the_handler() {
    let (server, client) = ends();
    post_notes(&client, [1, 2, 3]);
    server.wait_until_arrived(3);

    let mut handler = ScriptedServer::new({
        let server = Rc::clone(&server);
        move |_| server.slot.close()
    });
    assert_eq!(server.slot.dispatch_arrived(&mut handler), DispatchStatus::Closed);
    assert_eq!(handler.events, notes([1]));
    assert!(!server.connection.is_open());
    assert_eq!(server.follow_up_count(), 0);
    assert_eq!(server.slot.dispatch_arrived(&mut handler), DispatchStatus::Closed);
    assert_eq!(handler.events, notes([1]));
}

#[test]
fn a_closed_slot_hands_out_nothing_that_arrived_before() {
    let (server, client) = ends();
    post_notes(&client, [1, 2]);
    client.close_after_sending_all_pending_messages();
    server.wait_until_peer_is_gone();
    server.slot.close();
    let mut handler = ScriptedServer::new(|_| {});
    assert_eq!(server.slot.dispatch_arrived(&mut handler), DispatchStatus::Closed);
    assert!(handler.events.is_empty());
}

#[test]
fn a_disconnect_is_visible_before_the_messages_left_for_later_are_dispatched() {
    let (server, client) = ends();
    post_notes(&client, [1]);
    server.wait_until_arrived(1);
    let mut arrived = server.slot.take_arrived();
    assert!(!arrived.peer_is_gone());
    arrived.leave_messages();
    drop(arrived);
    client.close_after_sending_all_pending_messages();
    server.wait_until_peer_is_gone();

    let mut arrived = server.slot.take_arrived();
    assert!(arrived.peer_is_gone());
    let mut handler = ScriptedServer::new(|_| {});
    assert!(arrived.dispatch_next(&mut handler));
    assert_eq!(handler.events, [Event::Note(1), Event::PeerDisconnected]);
}

#[test]
fn a_caller_acts_after_each_message() {
    let (server, client) = ends();
    post_notes(&client, [1, 2]);
    client.close_after_sending_all_pending_messages();
    server.wait_until_peer_is_gone();

    let mut handler = ScriptedServer::new(|_| {});
    let mut events_after_each_step = Vec::new();
    let mut arrived = server.slot.take_arrived();
    while arrived.dispatch_next(&mut handler) {
        events_after_each_step.push(handler.events.clone());
    }
    drop(arrived);
    assert_eq!(
        events_after_each_step,
        [
            vec![Event::Note(1)],
            vec![Event::Note(1), Event::Note(2), Event::PeerDisconnected],
        ]
    );
    assert_eq!(server.follow_up_count(), 0);
}

#[test]
fn messages_that_a_dispatch_does_not_get_to_are_left_for_the_dispatch_it_asks_for() {
    let (server, client) = ends();
    post_notes(&client, [1, 2, 3]);
    server.wait_until_arrived(3);

    let mut handler = ScriptedServer::new(|_| {});
    let mut arrived = server.slot.take_arrived();
    assert!(arrived.dispatch_next(&mut handler));
    drop(arrived);
    assert_eq!(handler.events, notes([1]));
    assert_eq!(server.follow_up_count(), 1);
    assert_eq!(server.slot.dispatch_arrived(&mut handler), DispatchStatus::Open);
    assert_eq!(handler.events, notes([1, 2, 3]));
    assert_eq!(server.follow_up_count(), 1);
}

#[test]
fn a_caller_that_closes_the_connection_between_messages_is_handed_no_more() {
    let (server, client) = ends();
    post_notes(&client, [1, 2, 3]);
    server.wait_until_arrived(3);

    let mut handler = ScriptedServer::new(|_| {});
    let mut arrived = server.slot.take_arrived();
    assert!(arrived.dispatch_next(&mut handler));
    server.connection.close();
    assert!(!arrived.dispatch_next(&mut handler));
    drop(arrived);
    assert_eq!(handler.events, notes([1]));
}

struct SetWhenDropped(Arc<AtomicBool>);

impl Drop for SetWhenDropped {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

#[test]
fn the_dispatch_request_is_dropped_with_the_slot_and_not_by_the_io_thread() {
    let (server, client) = transports();
    let (client, _) = ClientConnection::new(client, |_| {});
    let request_was_dropped = Arc::new(AtomicBool::new(false));
    let (request_sender, dispatch_requests) = mpsc::channel();
    let (connection, slot) = ServerSlot::connect(server, {
        let set_when_dropped = SetWhenDropped(Arc::clone(&request_was_dropped));
        move || {
            let _ = &set_when_dropped;
            let _ = request_sender.send(thread::current().id());
        }
    });
    post_notes(&client, [1]);
    assert_ne!(dispatch_requests.recv().unwrap(), thread::current().id());
    assert!(!request_was_dropped.load(Ordering::Acquire));
    drop(slot);
    assert!(request_was_dropped.load(Ordering::Acquire));
    assert!(!connection.is_open());
}
