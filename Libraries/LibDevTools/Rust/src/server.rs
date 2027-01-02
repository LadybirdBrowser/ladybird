/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The server of the Firefox DevTools protocol, for any number of clients at once. How their packets get here is up to
//! the embedder.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use libcore_rust::event_loop_handle::EventLoopHandle;

use crate::actors;
use crate::host::{Host, SubscriptionId, ViewId, WaitId};
use crate::packet::Limits;
use crate::scope::Scope;
use crate::session::{CloseReason, PacketSink, Session, SessionId};

pub struct Server {
    core: Rc<ServerCore>,
}

/// What the sessions know of their server.
pub(crate) struct ServerCore {
    host: Rc<dyn Host>,
    event_loop: EventLoopHandle,
    limits: Limits,
    sessions: RefCell<BTreeMap<SessionId, Rc<Session>>>,
    /// Which session inspects a tab.
    claims: RefCell<BTreeMap<ViewId, SessionId>>,
    last_session_id: Cell<SessionId>,
    last_host_id: Cell<u64>,
}

impl Server {
    /// The event loop is that of the calling thread, on which all else has to happen too.
    pub fn new(host: Rc<dyn Host>, event_loop: EventLoopHandle, limits: Limits) -> Self {
        Self {
            core: Rc::new(ServerCore {
                host,
                event_loop,
                limits,
                sessions: RefCell::default(),
                claims: RefCell::default(),
                last_session_id: Cell::new(0),
                last_host_id: Cell::new(0),
            }),
        }
    }

    /// The sink gets the greeting of the root actor before this returns.
    pub fn open_session(&self, scope: Scope, sink: Box<dyn PacketSink>) -> SessionId {
        let id = self.core.last_session_id.get() + 1;
        self.core.last_session_id.set(id);
        let session = Session::new(id, &self.core, scope, sink);
        self.core.sessions.borrow_mut().insert(id, session.clone());
        session.run(actors::register_global_actors);
        id
    }

    /// Takes one packet of the client. It is handled from the event loop.
    pub fn receive(&self, session: SessionId, packet: &str) {
        if let Some(session) = self.core.session(session) {
            session.receive(packet.to_owned());
        }
    }

    /// Takes the next bytes of a client whose packets have their length in front.
    pub fn receive_bytes(&self, session: SessionId, bytes: &[u8]) {
        if let Some(session) = self.core.session(session) {
            session.receive_bytes(bytes);
        }
    }

    /// The client has received that many packets since its session was opened. Without this, the session ends once it
    /// was sent more than `Limits::unacknowledged_size` bytes.
    pub fn packets_received(&self, session: SessionId, total_count: u64) {
        if let Some(session) = self.core.session(session) {
            session.packets_received(total_count);
        }
    }

    pub fn close_session(&self, session: SessionId, reason: CloseReason) {
        if let Some(session) = self.core.session(session) {
            session.close(reason);
        }
    }

    /// Ends the session that inspects the tab, if one does, so that another one can.
    pub fn take_over(&self, view: ViewId) {
        let session = self
            .claiming_session(view)
            .and_then(|session| self.core.session(session));
        if let Some(session) = session {
            session.close(CloseReason::TakenOver);
        }
    }

    pub fn claiming_session(&self, view: ViewId) -> Option<SessionId> {
        self.core.claims.borrow().get(&view).copied()
    }

    /// The tab is gone. This ends the session that is for it alone.
    pub fn view_closed(&self, view: ViewId) {
        for session in self.core.all_sessions() {
            match session.scope() {
                Scope::AllTabs => session.run(move |session| actors::root::forget_tab(session, view)),
                Scope::OneTab(tab) if tab == view => session.close(CloseReason::TabClosed),
                Scope::OneTab(_) => {}
            }
        }
    }

    /// Tabs were opened, closed, or changed their URL or title.
    pub fn refresh_tab_list(&self) {
        for session in self.core.all_sessions() {
            session.run(actors::root::refresh_tab_list);
        }
    }

    /// The host's answer to `Host::request()`. Any answer after the first is ignored.
    pub fn complete(&self, wait: WaitId, answer: Result<String, String>) {
        let session = self.core.all_sessions().into_iter().find(|it| it.is_waiting_for(wait));
        if let Some(session) = session {
            session.host_answered(wait, answer);
        }
    }

    /// An event that the host was asked for with `Host::subscribe()`.
    pub fn event(&self, subscription: SubscriptionId, json: String, bytes: Vec<u8>) {
        let session = self
            .core
            .all_sessions()
            .into_iter()
            .find(|it| it.has_subscription(subscription));
        if let Some(session) = session {
            session.host_sent_event(subscription, json, bytes);
        }
    }

    pub fn has_actor(&self, session: SessionId, name: &str) -> bool {
        self.core
            .session(session)
            .is_some_and(|session| session.has_actor(name))
    }

    /// The names of all actors of the session, in the order they were created in.
    pub fn actor_names(&self, session: SessionId) -> Vec<String> {
        self.core
            .session(session)
            .map(|session| session.actor_names())
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub(crate) fn session(&self, id: SessionId) -> Option<Rc<Session>> {
        self.core.session(id)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        for session in self.core.all_sessions() {
            session.close_with_server();
        }
    }
}

impl ServerCore {
    pub(crate) fn host(&self) -> &Rc<dyn Host> {
        &self.host
    }

    pub(crate) fn event_loop(&self) -> &EventLoopHandle {
        &self.event_loop
    }

    pub(crate) fn limits(&self) -> Limits {
        self.limits
    }

    /// An ID for a request or a subscription, which no other one of any session has.
    pub(crate) fn next_host_id(&self) -> u64 {
        let id = self.last_host_id.get() + 1;
        self.last_host_id.set(id);
        id
    }

    pub(crate) fn forget_session(&self, id: SessionId) {
        let session = self.sessions.borrow_mut().remove(&id);
        drop(session);
    }

    /// Returns false if another session has claimed the view.
    pub(crate) fn claim(&self, view: ViewId, session: SessionId) -> bool {
        *self.claims.borrow_mut().entry(view).or_insert(session) == session
    }

    pub(crate) fn release_claim(&self, view: ViewId) {
        self.claims.borrow_mut().remove(&view);
    }

    fn session(&self, id: SessionId) -> Option<Rc<Session>> {
        self.sessions.borrow().get(&id).cloned()
    }

    fn all_sessions(&self) -> Vec<Rc<Session>> {
        self.sessions.borrow().values().cloned().collect()
    }
}
