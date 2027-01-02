/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The connection of one client, and the actors that it talks to.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::rc::{Rc, Weak};

use libcore_rust::event_loop_handle::EventLoopHandle;
use libwebcommon_rust::json::Members;
use serde_json::Value;

use crate::actor::{Actor, ActorContext};
use crate::actors;
use crate::host::{Host, HostCall, HostRequest, HostTopic, SubscriptionId, ViewId, WaitId};
use crate::json::{self, Object};
use crate::packet::{Limits, PacketReader};
use crate::reply::{Reply, Request, missing_parameter_packet, unknown_actor_packet};
use crate::scope::{Reach, Scope, TargetWatch};
use crate::server::ServerCore;

pub type SessionId = u64;

/// Why a session ended.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseReason {
    ClientClosed,
    /// The client sent something that is no packet.
    InvalidPacket,
    /// The client received too little of what it was sent.
    TooMuchData,
    /// Another client took the tab over.
    TakenOver,
    TabClosed,
    /// The tab of a session that is for one tab shows a page of the browser that it did not show before.
    TargetBecamePrivileged,
    ServerClosed,
}

/// Where the packets to a client go.
pub trait PacketSink {
    fn send(&self, packet: &str);

    /// The session ended. This is the last call, and there is exactly one, whoever ended the session.
    fn close(&self, reason: CloseReason);
}

/// What the host says to a request: JSON, or an error message.
pub(crate) type OnAnswer = Box<dyn FnOnce(Result<&str, String>)>;

/// What the host says to a subscription: JSON, and bytes that belong to it.
pub(crate) type OnEvent = Rc<dyn Fn(&str, &[u8])>;

pub(crate) const TAB_NOT_AVAILABLE: &str = "The tab is not available";

type Task = Box<dyn FnOnce(&Rc<Session>)>;

struct Wait {
    view: ViewId,
    on_answer: OnAnswer,
}

struct Subscriber {
    topic: HostTopic,
    view: ViewId,
    on_event: OnEvent,
}

#[derive(Default)]
struct Unacknowledged {
    sizes: VecDeque<usize>,
    total_size: usize,
    acknowledged_count: u64,
}

pub struct Session {
    id: SessionId,
    server: Weak<ServerCore>,
    event_loop: EventLoopHandle,
    limits: Limits,
    target_watch: TargetWatch,
    /// Nothing once the session has ended.
    host: RefCell<Option<Rc<dyn Host>>>,
    sink: RefCell<Option<Rc<dyn PacketSink>>>,
    reader: RefCell<PacketReader>,
    registry: RefCell<HashMap<Rc<str>, Rc<dyn Actor>>>,
    next_actor_serial: Cell<u64>,
    /// What came in while `is_running`.
    tasks: RefCell<VecDeque<Task>>,
    is_running: Cell<bool>,
    close_reason: Cell<Option<CloseReason>>,
    waits: RefCell<HashMap<WaitId, Wait>>,
    subscribers: RefCell<BTreeMap<SubscriptionId, Subscriber>>,
    unacknowledged: RefCell<Unacknowledged>,
}

impl Session {
    pub(crate) fn new(id: SessionId, server: &Rc<ServerCore>, scope: Scope, sink: Box<dyn PacketSink>) -> Rc<Self> {
        let host = server.host().clone();
        Rc::new(Self {
            id,
            server: Rc::downgrade(server),
            event_loop: server.event_loop().clone(),
            limits: server.limits(),
            target_watch: TargetWatch::new(scope, &*host),
            host: RefCell::new(Some(host)),
            sink: RefCell::new(Some(Rc::from(sink))),
            reader: RefCell::new(PacketReader::new(server.limits())),
            registry: RefCell::default(),
            next_actor_serial: Cell::new(0),
            tasks: RefCell::default(),
            is_running: Cell::new(false),
            close_reason: Cell::new(None),
            waits: RefCell::default(),
            subscribers: RefCell::default(),
            unacknowledged: RefCell::default(),
        })
    }

    pub(crate) fn scope(&self) -> Scope {
        self.target_watch.scope()
    }

    /// Runs the task now, or after the one that is running. This is the only way into the actors, so none of them is
    /// ever entered twice, not even if the host answers a request while it is being made.
    pub(crate) fn run(self: &Rc<Self>, task: impl FnOnce(&Rc<Self>) + 'static) {
        if self.is_closed() {
            return;
        }
        self.tasks.borrow_mut().push_back(Box::new(task));
        if self.is_running.replace(true) {
            return;
        }
        while !self.is_closed() {
            let Some(task) = self.tasks.borrow_mut().pop_front() else {
                break;
            };
            task(self);
        }
        self.is_running.set(false);
        if let Some(reason) = self.close_reason.get() {
            self.tear_down(reason);
        }
    }

    /// Runs the task from the event loop, if the session is still open then.
    pub(crate) fn defer(self: &Rc<Self>, task: impl FnOnce(&Rc<Self>) + 'static) {
        let session = Rc::downgrade(self);
        self.event_loop.deferred_invoke_local(move || {
            if let Some(session) = session.upgrade() {
                session.run(task);
            }
        });
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.close_reason.get().is_some()
    }

    /// Ends the session, after the task that is running, if one is. No other task runs any more.
    pub(crate) fn close(&self, reason: CloseReason) {
        if self.is_closed() {
            return;
        }
        self.close_reason.set(Some(reason));
        if !self.is_running.get() {
            self.tear_down(reason);
        }
    }

    /// Ends the session, as the host is about to go away.
    pub(crate) fn close_with_server(&self) {
        self.close(CloseReason::ServerClosed);
        // NB: If a task is running, the session is torn down after the server, and must not reach what is gone then.
        self.host.take();
        self.sink.take();
    }

    fn tear_down(&self, reason: CloseReason) {
        if let Some(server) = self.server.upgrade() {
            server.forget_session(self.id);
        }
        // NB: Dropping these drops replies and subscriptions, which reach back into the session. So none of them is
        //     dropped while the cell that held it is borrowed.
        drop(self.tasks.take());
        drop(self.waits.take());

        let actors = self.actors_sorted_by(|actor| std::cmp::Reverse(actor.context().serial()));
        for actor in &actors {
            actor.context().did_close();
        }
        for actor in &actors {
            actor.closed();
        }
        let subscriptions: Vec<_> = self.subscribers.borrow().keys().copied().collect();
        for subscription in subscriptions {
            self.unsubscribe(subscription);
        }
        drop(self.registry.take());
        drop(actors);

        self.host.take();
        if let Some(sink) = self.sink.take() {
            sink.close(reason);
        }
    }

    // --- Packets

    /// Takes one packet, and handles it from the event loop.
    pub(crate) fn receive(self: &Rc<Self>, packet: String) {
        if packet.len() > self.limits.incoming_packet_size {
            self.close(CloseReason::InvalidPacket);
            return;
        }
        self.defer(move |session| session.handle_packet(&packet));
    }

    /// Takes the next bytes of a stream of packets, which may end anywhere.
    pub(crate) fn receive_bytes(self: &Rc<Self>, bytes: &[u8]) {
        self.reader.borrow_mut().push(bytes);
        loop {
            let packet = self.reader.borrow_mut().next_packet();
            match packet {
                Ok(Some(packet)) => self.receive(packet),
                Ok(None) => return,
                Err(_) => {
                    self.close(CloseReason::InvalidPacket);
                    return;
                }
            }
        }
    }

    fn handle_packet(self: &Rc<Self>, packet: &str) {
        let data = match json::parse(packet) {
            Ok(Value::Object(data)) => data,
            Ok(_) => return,
            Err(_) => {
                self.close(CloseReason::InvalidPacket);
                return;
            }
        };
        let Some(to) = data.string("to") else {
            if let Some(root) = self.actor::<actors::root::RootActor>(actors::root::NAME) {
                root.context().emit(missing_parameter_packet("to"));
            }
            return;
        };
        let actor = self.registry.borrow().get(to).cloned();
        let Some(actor) = actor else {
            let _ = self.send(&unknown_actor_packet(to));
            return;
        };
        let Some(kind) = data.string("type").map(str::to_owned) else {
            actor.context().emit(missing_parameter_packet("type"));
            return;
        };
        let reply: Reply = actor.context().expect_reply();
        actor.handle(Request { kind, data, reply });
    }

    /// Sends the packet, unless it is too large to, which this returns.
    pub(crate) fn send(&self, packet: &Object) -> Result<(), PacketTooLarge> {
        if self.is_closed() {
            return Ok(());
        }
        let Some(sink) = self.sink.borrow().clone() else {
            return Ok(());
        };
        let Ok(packet) = serde_json::to_string(packet) else {
            return Err(PacketTooLarge);
        };
        if packet.len() > self.limits.outgoing_packet_size {
            return Err(PacketTooLarge);
        }
        let unacknowledged_size = {
            let mut unacknowledged = self.unacknowledged.borrow_mut();
            unacknowledged.sizes.push_back(packet.len());
            unacknowledged.total_size += packet.len();
            unacknowledged.total_size
        };
        if unacknowledged_size > self.limits.unacknowledged_size {
            self.close(CloseReason::TooMuchData);
            return Ok(());
        }
        sink.send(&packet);
        Ok(())
    }

    /// The client has received that many packets since the session was opened.
    pub(crate) fn packets_received(&self, total_count: u64) {
        let mut unacknowledged = self.unacknowledged.borrow_mut();
        while unacknowledged.acknowledged_count < total_count {
            let Some(size) = unacknowledged.sizes.pop_front() else {
                return;
            };
            unacknowledged.total_size -= size;
            unacknowledged.acknowledged_count += 1;
        }
    }

    // --- Actors

    pub(crate) fn register<T: Actor>(
        self: &Rc<Self>,
        base_name: &str,
        parent: Option<&Rc<ActorContext>>,
        create: impl FnOnce(Rc<ActorContext>) -> T,
    ) -> Rc<T> {
        let serial = self.next_actor_serial.get();
        self.next_actor_serial.set(serial + 1);
        let name = if base_name == actors::root::NAME {
            Rc::from(base_name)
        } else {
            Rc::from(format!("server{}-{base_name}{serial}", self.id))
        };
        let is_registered = !self.is_closed() && parent.is_none_or(|parent| parent.is_registered());
        let context = Rc::new(ActorContext::new(name, serial, Rc::downgrade(self), is_registered));
        if is_registered && let Some(parent) = parent {
            ActorContext::set_parent(&context, parent);
        }
        let actor = Rc::new(create(context.clone()));
        if is_registered {
            self.registry.borrow_mut().insert(context.shared_name(), actor.clone());
        }
        actor
    }

    pub(crate) fn unregister(self: &Rc<Self>, actor: &Rc<ActorContext>) {
        let actor = actor.clone();
        self.defer(move |session| session.unregister_now(&actor));
    }

    /// Takes the actor and all of its children out of the registry, children first.
    pub(crate) fn unregister_now(&self, actor: &Rc<ActorContext>) {
        let mut contexts = vec![actor.clone()];
        let mut index = 0;
        while let Some(context) = contexts.get(index) {
            let children = context.children();
            contexts.extend(children);
            index += 1;
        }
        actor.leave_parent();

        let mut actors = Vec::new();
        for context in contexts.iter().rev() {
            let actor = self.registry.borrow_mut().remove(context.name());
            let Some(actor) = actor else {
                continue;
            };
            actor.will_close();
            context.did_unregister();
            actor.closed();
            actors.push(actor);
        }
    }

    pub(crate) fn actor<T: Actor>(&self, name: &str) -> Option<Rc<T>> {
        let actor: Rc<dyn Any> = self.registry.borrow().get(name)?.clone();
        actor.downcast().ok()
    }

    pub(crate) fn has_actor(&self, name: &str) -> bool {
        self.registry.borrow().contains_key(name)
    }

    pub(crate) fn actor_names(&self) -> Vec<String> {
        self.actors_sorted_by(|actor| actor.context().serial())
            .iter()
            .map(|actor| actor.context().name().to_owned())
            .collect()
    }

    /// All actors of the type, in the order they were created in.
    pub(crate) fn actors<T: Actor>(&self) -> Vec<Rc<T>> {
        self.actors_sorted_by(|actor| actor.context().serial())
            .into_iter()
            .filter_map(|actor| (actor as Rc<dyn Any>).downcast().ok())
            .collect()
    }

    fn actors_sorted_by<K: Ord>(&self, key: impl Fn(&Rc<dyn Actor>) -> K) -> Vec<Rc<dyn Actor>> {
        let mut actors: Vec<_> = self.registry.borrow().values().cloned().collect();
        actors.sort_by_key(key);
        actors
    }

    // --- The host

    /// The host, if the session may ask it about the view now. All that goes from a tab to a client, or the other way,
    /// passes here at the time that it does.
    fn host_for(&self, view: ViewId) -> Option<Rc<dyn Host>> {
        if self.is_closed() {
            return None;
        }
        let host = self.host.borrow().clone()?;
        match self.target_watch.check(view, &*host) {
            Reach::Yes => Some(host),
            Reach::No => None,
            Reach::BecamePrivileged => {
                self.close(CloseReason::TargetBecamePrivileged);
                None
            }
        }
    }

    pub(crate) fn call_host(&self, call: HostCall, view: ViewId, arguments: &Value) -> Result<String, String> {
        let host = if call.only_takes_back() && self.scope().includes(view) {
            self.host.borrow().clone()
        } else {
            self.host_for(view)
        };
        match host {
            Some(host) => host.call(call, view, &arguments.to_string()),
            None => Err(TAB_NOT_AVAILABLE.to_owned()),
        }
    }

    pub(crate) fn request_from_host(
        self: &Rc<Self>,
        request: HostRequest,
        view: ViewId,
        arguments: &Value,
        on_answer: OnAnswer,
    ) {
        let (Some(host), Some(server)) = (self.host_for(view), self.server.upgrade()) else {
            self.run(move |_| on_answer(Err(TAB_NOT_AVAILABLE.to_owned())));
            return;
        };
        let wait = server.next_host_id();
        self.waits.borrow_mut().insert(wait, Wait { view, on_answer });
        host.request(request, view, wait, &arguments.to_string());
    }

    pub(crate) fn is_waiting_for(&self, wait: WaitId) -> bool {
        self.waits.borrow().contains_key(&wait)
    }

    pub(crate) fn host_answered(self: &Rc<Self>, wait: WaitId, answer: Result<String, String>) {
        let Some(Wait { view, on_answer }) = self.waits.borrow_mut().remove(&wait) else {
            return;
        };
        self.run(move |session| {
            if session.host_for(view).is_none() {
                on_answer(Err(TAB_NOT_AVAILABLE.to_owned()));
                return;
            }
            match &answer {
                Ok(json) => on_answer(Ok(json)),
                Err(message) => on_answer(Err(message.clone())),
            }
        });
    }

    /// Returns nothing if the session may not ask the host about the view.
    pub(crate) fn subscribe(
        &self,
        topic: HostTopic,
        view: ViewId,
        arguments: &Value,
        on_event: OnEvent,
    ) -> Option<SubscriptionId> {
        let host = self.host_for(view)?;
        let subscription = self.server.upgrade()?.next_host_id();
        self.subscribers
            .borrow_mut()
            .insert(subscription, Subscriber { topic, view, on_event });
        host.subscribe(topic, view, subscription, &arguments.to_string());
        Some(subscription)
    }

    pub(crate) fn unsubscribe(&self, subscription: SubscriptionId) {
        let subscriber = self.subscribers.borrow_mut().remove(&subscription);
        let host = self.host.borrow().clone();
        if let (Some(subscriber), Some(host)) = (subscriber, host) {
            host.unsubscribe(subscriber.topic, subscriber.view, subscription);
        }
    }

    pub(crate) fn has_subscription(&self, subscription: SubscriptionId) -> bool {
        self.subscribers.borrow().contains_key(&subscription)
    }

    pub(crate) fn host_sent_event(self: &Rc<Self>, subscription: SubscriptionId, json: String, bytes: Vec<u8>) {
        self.run(move |session| {
            // NB: The subscription may have ended while the event waited.
            let subscriber = session
                .subscribers
                .borrow()
                .get(&subscription)
                .map(|subscriber| (subscriber.view, subscriber.on_event.clone()));
            let Some((view, on_event)) = subscriber else {
                return;
            };
            if session.host_for(view).is_some() {
                on_event(&json, &bytes);
            }
        });
    }

    // --- Claims

    /// Claims the tab, which one session at a time may inspect. Returns nothing if another one does.
    pub(crate) fn claim(&self, view: ViewId) -> Option<Claim> {
        let server = self.server.upgrade()?;
        if !server.claim(view, self.id) {
            return None;
        }
        Some(Claim {
            server: self.server.clone(),
            view,
        })
    }
}

/// The packet has more than `Limits::outgoing_packet_size` bytes.
pub(crate) struct PacketTooLarge;

/// The right to inspect a tab, until this is dropped.
pub struct Claim {
    server: Weak<ServerCore>,
    view: ViewId,
}

impl Drop for Claim {
    fn drop(&mut self) {
        if let Some(server) = self.server.upgrade() {
            server.release_claim(self.view);
        }
    }
}
