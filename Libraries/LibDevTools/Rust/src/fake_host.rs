/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A browser for tests, which answers what the test tells it to, and clients that talk to a server over it.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::rc::{Rc, Weak};
use std::sync::Arc;

use libcore_rust::test_support::ManuallyPumpedEventLoop;
use serde_json::{Value, json};

use crate::actor::{Actor, ActorContext};
use crate::actors::root::{self, RootActor};
use crate::actors::tab::TabActor;
use crate::host::{
    Host, HostCall, HostRequest, HostTopic, InspectedTab, SubscriptionId, TabDescription, TargetProcess, ViewId, WaitId,
};
use crate::packet::Limits;
use crate::scope::Scope;
use crate::server::Server;
use crate::session::{CloseReason, PacketSink, SessionId};

/// The tab that there is from the start, with the title "Example" and the URL "https://example.com/".
pub(crate) const TAB: ViewId = 1;

type Answer = Result<Value, String>;

/// A page, which answers requests about its DOM.
type Page = Box<dyn Fn(&Value) -> Value>;

#[derive(Default)]
pub(crate) struct FakeHost {
    server: RefCell<Weak<Server>>,
    pub tabs: RefCell<Vec<TabDescription>>,
    /// Tabs that are not in here are run by the process 100, without privileges.
    pub target_processes: RefCell<HashMap<ViewId, Option<TargetProcess>>>,
    call_results: RefCell<HashMap<HostCall, Answer>>,
    request_answers: RefCell<HashMap<HostRequest, Answer>>,
    page: RefCell<Option<Page>>,
    calls: RefCell<Vec<(HostCall, ViewId, Value)>>,
    requests: RefCell<Vec<(HostRequest, ViewId, Value)>>,
    pending_requests: RefCell<VecDeque<(HostRequest, WaitId)>>,
    subscriptions: RefCell<BTreeMap<SubscriptionId, (HostTopic, ViewId)>>,
}

impl FakeHost {
    pub fn add_tab(&self, id: ViewId, url: &str) {
        self.tabs.borrow_mut().push(TabDescription {
            id,
            title: "Example".to_owned(),
            url: url.to_owned(),
        });
    }

    pub fn set_url(&self, view: ViewId, url: &str) {
        for tab in self.tabs.borrow_mut().iter_mut().filter(|tab| tab.id == view) {
            url.clone_into(&mut tab.url);
        }
    }

    pub fn set_target_process(&self, view: ViewId, process_id: i64, is_privileged: bool) {
        let target = TargetProcess {
            process_id,
            is_privileged,
        };
        self.target_processes.borrow_mut().insert(view, Some(target));
    }

    /// What all such calls return from now on, in place of null.
    pub fn set_call_result(&self, call: HostCall, result: Result<Value, &str>) {
        let result = result.map_err(str::to_owned);
        self.call_results.borrow_mut().insert(call, result);
    }

    /// What all such requests are answered with at once from now on, in place of waiting for `complete()`.
    pub fn set_answer(&self, request: HostRequest, answer: Result<Value, &str>) {
        let answer = answer.map_err(str::to_owned);
        self.request_answers.borrow_mut().insert(request, answer);
    }

    /// The page that answers `HostRequest::AnswerRequest` from now on, unless `set_answer()` says something else. What it
    /// answers is not among the requests that `take_requests()` gives.
    pub fn set_page(&self, page: impl Fn(&Value) -> Value + 'static) {
        self.page.replace(Some(Box::new(page)));
    }

    /// Leaves it to `complete()` to answer.
    pub fn clear_page(&self) {
        self.page.take();
    }

    /// The calls since the last time, but for those that only ask about the browser.
    pub fn take_calls(&self) -> Vec<(HostCall, ViewId, Value)> {
        self.calls.take()
    }

    pub fn take_requests(&self) -> Vec<(HostRequest, ViewId, Value)> {
        self.requests.take()
    }

    pub fn is_subscribed(&self, topic: HostTopic) -> bool {
        self.subscriptions.borrow().values().any(|it| it.0 == topic)
    }

    pub fn subscription_count(&self) -> usize {
        self.subscriptions.borrow().len()
    }
}

impl Host for FakeHost {
    fn target_process(&self, view: ViewId) -> Option<TargetProcess> {
        if let Some(target) = self.target_processes.borrow().get(&view) {
            return *target;
        }
        self.tabs
            .borrow()
            .iter()
            .any(|tab| tab.id == view)
            .then_some(TargetProcess {
                process_id: 100,
                is_privileged: false,
            })
    }

    fn call(&self, call: HostCall, view: ViewId, arguments: &str) -> Result<String, String> {
        match call {
            HostCall::TabList => return Ok(json!(*self.tabs.borrow()).to_string()),
            HostCall::DeviceDescription => {
                return Ok(json!({
                    "name": "Ladybird",
                    "version": "1.0",
                    "buildId": "1.0-abc",
                    "userAgent": "Agent",
                    "os": "System",
                    "arch": "machine",
                })
                .to_string());
            }
            _ => {}
        }
        let arguments = serde_json::from_str(arguments).unwrap();
        self.calls.borrow_mut().push((call, view, arguments));
        let result = self.call_results.borrow().get(&call).cloned();
        result.map_or(Ok(String::new()), |result| result.map(|result| result.to_string()))
    }

    fn request(&self, request: HostRequest, view: ViewId, wait: WaitId, arguments: &str) {
        let arguments = serde_json::from_str(arguments).unwrap();
        let answer = self.request_answers.borrow().get(&request).cloned();
        if answer.is_none()
            && request == HostRequest::AnswerRequest
            && let Some(page) = &*self.page.borrow()
        {
            let answer = page(&arguments).to_string();
            self.server.borrow().upgrade().unwrap().complete(wait, Ok(answer));
            return;
        }
        self.requests.borrow_mut().push((request, view, arguments));
        match (answer, self.server.borrow().upgrade()) {
            (Some(answer), Some(server)) => server.complete(wait, answer.map(|answer| answer.to_string())),
            _ => self.pending_requests.borrow_mut().push_back((request, wait)),
        }
    }

    fn subscribe(&self, topic: HostTopic, view: ViewId, subscription: SubscriptionId, _arguments: &str) {
        let mut subscriptions = self.subscriptions.borrow_mut();
        if !matches!(topic, HostTopic::StorageChanges | HostTopic::IndexedDatabaseChanges) {
            subscriptions.retain(|_, it| *it != (topic, view));
        }
        subscriptions.insert(subscription, (topic, view));
    }

    fn unsubscribe(&self, _topic: HostTopic, _view: ViewId, subscription: SubscriptionId) {
        self.subscriptions.borrow_mut().remove(&subscription);
    }
}

pub(crate) struct TestBench {
    pub host: Rc<FakeHost>,
    pub server: Rc<Server>,
    event_loop: Arc<ManuallyPumpedEventLoop>,
}

impl TestBench {
    pub fn new() -> Self {
        Self::with_limits(Limits::default())
    }

    pub fn with_limits(limits: Limits) -> Self {
        let event_loop = ManuallyPumpedEventLoop::create();
        let host = Rc::new(FakeHost::default());
        host.add_tab(TAB, "https://example.com/");
        let server = Rc::new(Server::new(host.clone(), event_loop.handle(), limits));
        host.server.replace(Rc::downgrade(&server));
        Self {
            host,
            server,
            event_loop,
        }
    }

    /// Runs the event loop until nothing is left to do.
    pub fn pump(&self) {
        while self.event_loop.pump() > 0 {}
    }

    pub fn open(&self, scope: Scope) -> TestClient {
        let client = self.open_without_greeting_check(scope);
        assert_eq!(client.take_packets().len(), 1);
        client
    }

    pub fn open_without_greeting_check(&self, scope: Scope) -> TestClient {
        let sink = Rc::new(RecordingSink::default());
        let id = self.server.open_session(scope, Box::new(sink.clone()));
        TestClient {
            id,
            sink,
            server: self.server.clone(),
            event_loop: self.event_loop.clone(),
        }
    }

    /// Answers the oldest request of the kind that waits.
    pub fn complete(&self, request: HostRequest, answer: Result<Value, &str>) {
        let wait = {
            let mut pending_requests = self.host.pending_requests.borrow_mut();
            let index = pending_requests.iter().position(|pending| pending.0 == request);
            pending_requests
                .remove(index.expect("no such request waits"))
                .unwrap()
                .1
        };
        self.server
            .complete(wait, answer.map(|answer| answer.to_string()).map_err(str::to_owned));
        self.pump();
    }

    /// Tells all subscribers of the topic.
    pub fn event(&self, topic: HostTopic, event: &Value, bytes: &[u8]) {
        let subscriptions: Vec<_> = {
            let subscriptions = self.host.subscriptions.borrow();
            let of_topic = subscriptions.iter().filter(|(_, it)| it.0 == topic);
            of_topic.map(|(subscription, _)| *subscription).collect()
        };
        for subscription in subscriptions {
            self.server.event(subscription, event.to_string(), bytes.to_vec());
        }
        self.pump();
    }
}

#[derive(Default)]
pub(crate) struct RecordingSink {
    packets: RefCell<Vec<Value>>,
    close_reason: Cell<Option<CloseReason>>,
}

impl RecordingSink {
    pub fn close_reason(&self) -> Option<CloseReason> {
        self.close_reason.get()
    }
}

impl PacketSink for Rc<RecordingSink> {
    fn send(&self, packet: &str) {
        assert_eq!(self.close_reason.get(), None, "a packet came after the end");
        self.packets.borrow_mut().push(serde_json::from_str(packet).unwrap());
    }

    fn close(&self, reason: CloseReason) {
        assert_eq!(self.close_reason.replace(Some(reason)), None, "the session ended twice");
    }
}

pub(crate) struct TestClient {
    id: SessionId,
    sink: Rc<RecordingSink>,
    server: Rc<Server>,
    event_loop: Arc<ManuallyPumpedEventLoop>,
}

impl TestClient {
    pub fn id(&self) -> SessionId {
        self.id
    }

    /// Sends the packet, and lets the server handle it.
    pub fn send(&self, packet: &Value) {
        self.server.receive(self.id, &packet.to_string());
        while self.event_loop.pump() > 0 {}
    }

    /// Sends the packet, and gives its reply, which has to be all that comes.
    #[track_caller]
    pub fn request(&self, packet: Value) -> Value {
        assert_eq!(
            self.take_packets(),
            Vec::<Value>::new(),
            "packets that the test did not take"
        );
        self.send(&packet);
        let mut packets = self.take_packets();
        assert_eq!(packets.len(), 1, "not one reply: {packets:?}");
        packets.remove(0)
    }

    pub fn take_packets(&self) -> Vec<Value> {
        self.sink.packets.take()
    }

    pub fn close(&self) {
        self.server.close_session(self.id, CloseReason::ClientClosed);
    }

    pub fn close_reason(&self) -> Option<CloseReason> {
        self.sink.close_reason()
    }

    /// The name of the actor of the tab, which is made when it is needed.
    #[track_caller]
    pub fn tab_actor(&self, view: ViewId) -> String {
        let tab = self.request(json!({ "to": "root", "type": "getTab", "browserId": view }));
        tab["tab"]["actor"].as_str().expect("there is such a tab").to_owned()
    }

    /// The name of the watcher of the tab, which claims the tab.
    #[track_caller]
    pub fn watcher_actor(&self, view: ViewId) -> String {
        let tab = self.tab_actor(view);
        let watcher = self.request(json!({ "to": tab, "type": "getWatcher" }));
        watcher["actor"].as_str().expect("the tab is free").to_owned()
    }

    /// The root actor as the parent for an actor that a test registers by itself.
    pub fn context(&self) -> Rc<ActorContext> {
        let session = self.server.session(self.id).expect("the session is open");
        session.actor::<RootActor>(root::NAME).unwrap().context().clone()
    }

    /// The tab, for an actor that a test registers by itself.
    #[track_caller]
    pub fn inspected_tab(&self, view: ViewId) -> InspectedTab {
        let actor = self.tab_actor(view);
        self.context().actor::<TabActor>(&actor).unwrap().tab().clone()
    }
}
