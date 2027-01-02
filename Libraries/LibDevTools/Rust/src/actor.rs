/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the actors have in common.
//!
//! The session owns its actors through its registry, so actors hold each other as `Weak`. An actor is registered as
//! the child of another, and leaves the registry along with it.
//!
//! No code of an actor ever runs while another call into an actor of the session is still on the stack: packets,
//! answers of the host, events and deferred tasks wait for each other. So an actor may hold a `RefCell` borrow while it
//! asks the host for something, but not while it calls another actor that may call it back.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::hash::Hash;
use std::rc::{Rc, Weak};

use crate::host::{Browser, ViewId};
use crate::json::Object;
use crate::reply::{IntoObject, Reply, Request, error, error_packet, unknown_actor_packet};
use crate::session::{Claim, PacketTooLarge, Session};

/// What a client sends requests to, and gets events from.
pub trait Actor: Any {
    fn context(&self) -> &Rc<ActorContext>;

    fn handle(self: Rc<Self>, request: Request);

    /// The actor is about to leave the registry while the session goes on. This is the last time that it can tell the
    /// client something.
    fn will_close(&self) {}

    /// The actor left the registry, or the session ends. This is the place to take back what the actor did to the tab,
    /// beyond its subscriptions, which end when they are dropped. Nothing reaches the client any more.
    fn closed(&self) {}
}

/// What ties an actor to its session. Each actor keeps the one that it was created with.
pub struct ActorContext {
    name: Rc<str>,
    /// Counts the actors of the session.
    serial: u64,
    session: Weak<Session>,
    parent: RefCell<Weak<ActorContext>>,
    children: RefCell<BTreeMap<u64, Rc<ActorContext>>>,
    is_registered: Cell<bool>,
    next_reply_id: Cell<u64>,
    /// The replies that the actor owes, in the order of the requests, and the events that wait for them.
    outgoing: RefCell<VecDeque<Outgoing>>,
}

struct Outgoing {
    reply_id: Option<u64>,
    packet: Option<Object>,
    /// What an event that is too large becomes, if it must not get lost.
    fallback: Option<Object>,
}

impl ActorContext {
    pub(crate) fn new(name: Rc<str>, serial: u64, session: Weak<Session>, is_registered: bool) -> Self {
        Self {
            name,
            serial,
            session,
            parent: RefCell::default(),
            children: RefCell::default(),
            is_registered: Cell::new(is_registered),
            next_reply_id: Cell::new(0),
            outgoing: RefCell::default(),
        }
    }

    /// The name that the client knows the actor by.
    pub fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn shared_name(&self) -> Rc<str> {
        self.name.clone()
    }

    pub(crate) fn serial(&self) -> u64 {
        self.serial
    }

    /// Whether the client can still reach the actor.
    pub fn is_registered(&self) -> bool {
        self.is_registered.get()
    }

    /// What does not belong to one tab.
    pub fn browser(&self) -> Browser {
        Browser::new(self.session.clone())
    }

    pub(crate) fn session(&self) -> &Weak<Session> {
        &self.session
    }

    /// Creates an actor that leaves the registry along with this one. `base_name` is the readable part of its name.
    /// An actor whose parent is gone already is not registered, and talks to nobody.
    pub fn register_child<T: Actor>(
        self: &Rc<Self>,
        base_name: &str,
        create: impl FnOnce(Rc<ActorContext>) -> T,
    ) -> Rc<T> {
        match self.session.upgrade() {
            Some(session) => session.register(base_name, Some(self), create),
            None => {
                let context = ActorContext::new(Rc::from(base_name), 0, Weak::new(), false);
                Rc::new(create(Rc::new(context)))
            }
        }
    }

    /// Takes over the child of another actor, so that it stays for as long as this one.
    pub fn adopt(self: &Rc<Self>, child: &Rc<ActorContext>) {
        if self.is_registered() && child.is_registered() {
            Self::set_parent(child, self);
        }
    }

    pub(crate) fn set_parent(child: &Rc<Self>, parent: &Rc<Self>) {
        child.leave_parent();
        child.parent.replace(Rc::downgrade(parent));
        parent.children.borrow_mut().insert(child.serial, child.clone());
    }

    pub(crate) fn leave_parent(&self) {
        if let Some(parent) = self.parent.take().upgrade() {
            parent.children.borrow_mut().remove(&self.serial);
        }
    }

    pub(crate) fn children(&self) -> Vec<Rc<ActorContext>> {
        self.children.borrow().values().cloned().collect()
    }

    /// Takes the actor and its children out of the registry, once the packets that came already were handled. Requests
    /// that have no reply by then are told that the actor is unknown.
    pub fn unregister(self: &Rc<Self>) {
        if let Some(session) = self.session.upgrade() {
            session.unregister(self);
        }
    }

    /// Claims the tab for the session, which no other session can inspect until the claim is dropped. Returns nothing
    /// if another one does.
    pub(crate) fn claim(&self, view: ViewId) -> Option<Claim> {
        self.session.upgrade()?.claim(view)
    }

    /// The actor of that name and type, if the session has it. The name may come from the client.
    pub fn actor<T: Actor>(&self, name: &str) -> Option<Rc<T>> {
        self.session.upgrade()?.actor(name)
    }

    /// All actors of the type that the session has, in the order they were created in.
    pub fn actors<T: Actor>(&self) -> Vec<Rc<T>> {
        self.session
            .upgrade()
            .map(|session| session.actors())
            .unwrap_or_default()
    }

    /// Sends the client an event, or any other message that is no reply, after the replies that the actor owes.
    pub fn emit(&self, packet: impl IntoObject) {
        self.emit_outgoing(packet.into_object(), None);
    }

    /// As emit(), but for an event that the client waits for. It gets `fallback` if the packet is too large.
    pub fn emit_with_fallback(&self, packet: impl IntoObject, fallback: impl IntoObject) {
        self.emit_outgoing(packet.into_object(), Some(fallback.into_object()));
    }

    fn emit_outgoing(&self, packet: Object, fallback: Option<Object>) {
        if !self.is_registered() {
            return;
        }
        let outgoing = Outgoing {
            reply_id: None,
            packet: Some(self.with_sender(packet)),
            fallback,
        };
        if self.outgoing.borrow().is_empty() {
            self.send(&outgoing);
            return;
        }
        self.outgoing.borrow_mut().push_back(outgoing);
    }

    /// Runs the task from the event loop, after the packets that came already, if the session is still open then.
    pub fn defer(&self, task: impl FnOnce() + 'static) {
        if let Some(session) = self.session.upgrade() {
            session.defer(move |_| task());
        }
    }

    pub(crate) fn expect_reply(self: &Rc<Self>) -> Reply {
        let id = self.next_reply_id.get();
        self.next_reply_id.set(id + 1);
        self.outgoing.borrow_mut().push_back(Outgoing {
            reply_id: Some(id),
            packet: None,
            fallback: None,
        });
        Reply::new(self.clone(), id)
    }

    pub(crate) fn settle_reply(&self, id: u64, packet: Object) {
        let packet = self.with_sender(packet);
        if let Some(outgoing) = self.outgoing.borrow_mut().iter_mut().find(|it| it.reply_id == Some(id)) {
            outgoing.packet = Some(packet);
        }
        self.send_what_is_ready();
    }

    pub(crate) fn forget_reply(&self, id: u64) {
        self.outgoing.borrow_mut().retain(|it| it.reply_id != Some(id));
        self.send_what_is_ready();
    }

    fn send_what_is_ready(&self) {
        loop {
            let Some(packet) = self.take_ready_packet() else {
                return;
            };
            self.send(&packet);
        }
    }

    fn take_ready_packet(&self) -> Option<Outgoing> {
        self.outgoing
            .borrow_mut()
            .pop_front_if(|outgoing| outgoing.packet.is_some())
    }

    /// Settles what the actor owes, as it leaves the registry.
    pub(crate) fn did_unregister(&self) {
        for mut outgoing in self.outgoing.take() {
            outgoing.packet.get_or_insert_with(|| unknown_actor_packet(&self.name));
            self.send(&outgoing);
        }
        self.is_registered.set(false);
    }

    /// The session ends, so that nothing goes to the client any more.
    pub(crate) fn did_close(&self) {
        self.is_registered.set(false);
        self.children.take();
        self.outgoing.take();
    }

    fn with_sender(&self, mut packet: Object) -> Object {
        packet.insert("from".to_owned(), (*self.name).into());
        packet
    }

    /// Sends the packet. A reply that is too large becomes an error, and an event that is its fallback, or it gets lost.
    fn send(&self, outgoing: &Outgoing) {
        let (Some(session), Some(packet)) = (self.session.upgrade(), &outgoing.packet) else {
            return;
        };
        if let Err(PacketTooLarge) = session.send(packet) {
            let error = || error_packet(error::UNKNOWN_ERROR, "Too much data to show");
            if let Some(packet) = outgoing.fallback.clone().or_else(|| outgoing.reply_id.map(|_| error())) {
                let _ = session.send(&self.with_sender(packet));
            }
        }
    }
}

/// Another actor, which an actor registered once it needed it. This does not keep that actor registered.
pub struct ActorSlot<T>(RefCell<Weak<T>>);

impl<T: Actor> ActorSlot<T> {
    /// The actor, if it was made and is still registered.
    pub fn get(&self) -> Option<Rc<T>> {
        let actor = self.0.borrow().upgrade();
        actor.filter(|actor| actor.context().is_registered())
    }

    pub fn set(&self, actor: &Rc<T>) {
        self.0.replace(Rc::downgrade(actor));
    }

    pub fn get_or_register(&self, register: impl FnOnce() -> Rc<T>) -> Rc<T> {
        self.get().unwrap_or_else(|| {
            let actor = register();
            self.set(&actor);
            actor
        })
    }
}

impl<T> Default for ActorSlot<T> {
    fn default() -> Self {
        Self(RefCell::default())
    }
}

/// Other actors, such as one for each node, which an actor registered once it needed them. This does not keep them
/// registered.
pub struct ActorMap<K, T>(RefCell<HashMap<K, Weak<T>>>);

impl<K: Eq + Hash, T: Actor> ActorMap<K, T> {
    /// The actor, if it was made and is still registered.
    pub fn get(&self, key: &K) -> Option<Rc<T>> {
        let actor = self.0.borrow().get(key).and_then(Weak::upgrade);
        actor.filter(|actor| actor.context().is_registered())
    }

    pub fn get_or_register(&self, key: K, register: impl FnOnce() -> Rc<T>) -> Rc<T> {
        self.get(&key).unwrap_or_else(|| {
            let actor = register();
            self.0.borrow_mut().insert(key, Rc::downgrade(&actor));
            actor
        })
    }

    /// Unregisters all of the actors, and forgets them.
    pub fn unregister_all(&self) {
        for actor in self.0.take().into_values().filter_map(|actor| actor.upgrade()) {
            actor.context().unregister();
        }
    }
}

impl<K, T> Default for ActorMap<K, T> {
    fn default() -> Self {
        Self(RefCell::default())
    }
}

/// A callback that calls `function` with the actor, for as long as the actor is registered.
///
/// ```ignore
/// let subscription = tab.listen_for_console_messages(weak_callback(&frame, |frame, output| { .. }));
/// ```
pub fn weak_callback<T: Actor, V>(actor: &Rc<T>, function: impl Fn(Rc<T>, V) + 'static) -> impl Fn(V) + 'static {
    let actor = Rc::downgrade(actor);
    move |value| {
        if let Some(actor) = actor.upgrade()
            && actor.context().is_registered()
        {
            function(actor, value);
        }
    }
}
