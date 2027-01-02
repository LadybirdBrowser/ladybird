/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use libwebcommon_rust::json::Named;
use serde_json::{Value, json};

use super::accessibility::AccessibilityActor;
use super::blackboxing::BlackboxingActor;
use super::breakpoint_list::BreakpointListActor;
use super::console::ConsoleActor;
use super::cookies::CookiesActor;
use super::css_properties::CssPropertiesActor;
use super::frame::{FinishedNavigation, FrameActor, TargetActors};
use super::indexed_db::IndexedDbActor;
use super::inspector::InspectorActor;
use super::layers::LayersActor;
use super::network_parent::NetworkParentActor;
use super::storage::StorageActor;
use super::style_sheets::StyleSheetsActor;
use super::target_configuration::TargetConfigurationActor;
use super::thread::ThreadActor;
use super::thread_configuration::ThreadConfigurationActor;
use crate::actor::{Actor, ActorContext, ActorSlot, weak_callback};
use crate::host::debugger::{DebuggerBlackboxRange, DebuggerBlackboxingOperation, DebuggerEvent};
use crate::host::sources::SourceIdentifier;
use crate::host::storage::StorageEndpoint;
use crate::host::{InspectedTab, Subscription};
use crate::json::Object;
use crate::reply::{IntoObject, Reply, Request};

/// The resources that the watcher does something for when the client watches them, in the order that they are sent in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum ResourceType {
    ConsoleMessage,
    ErrorMessage,
    Cookies,
    IndexedDb,
    LocalStorage,
    SessionStorage,
    Source,
    ThreadState,
}

impl Named for ResourceType {
    const NAMES: &[(Self, &str)] = &[
        (Self::ConsoleMessage, "console-message"),
        (Self::ErrorMessage, "error-message"),
        (Self::Cookies, "cookies"),
        (Self::IndexedDb, "indexed-db"),
        (Self::LocalStorage, "local-storage"),
        (Self::SessionStorage, "session-storage"),
        (Self::Source, "source"),
        (Self::ThreadState, "thread-state"),
    ];
}

/// The message that tells a client of new resources of a type.
pub(super) fn resources_available(resource_type: &str, resources: Vec<Value>) -> Object {
    resources_message("resources-available-array", resource_type, resources)
}

/// The message that tells a client of changes to resources of a type.
pub(super) fn resources_updated(resource_type: &str, updates: Vec<Value>) -> Object {
    resources_message("resources-updated-array", resource_type, updates)
}

fn resources_message(kind: &str, resource_type: &str, resources: Vec<Value>) -> Object {
    json!({ "type": kind, "array": [[resource_type, resources]] }).into_object()
}

/// Tells the client of the pages that the tab shows, and of what they have.
pub struct WatcherActor {
    context: Rc<ActorContext>,
    tab: InspectedTab,
    target: ActorSlot<FrameActor>,
    thread: ActorSlot<ThreadActor>,
    blackboxing: ActorSlot<BlackboxingActor>,
    breakpoint_list: ActorSlot<BreakpointListActor>,
    cookies: ActorSlot<CookiesActor>,
    indexed_db: ActorSlot<IndexedDbActor>,
    layers: ActorSlot<LayersActor>,
    local_storage: ActorSlot<StorageActor>,
    session_storage: ActorSlot<StorageActor>,
    network_parent: ActorSlot<NetworkParentActor>,
    target_configuration: ActorSlot<TargetConfigurationActor>,
    thread_configuration: ActorSlot<ThreadConfigurationActor>,
    watched_resources: RefCell<BTreeSet<ResourceType>>,
    /// What is blackboxed in the sources, by their URLs.
    blackboxed_sources: RefCell<BTreeMap<String, BlackboxState>>,
    sources: RefCell<Subscription>,
    debugger: RefCell<Subscription>,
    /// Lasts for as long as the client watches targets.
    client: RefCell<Option<Subscription>>,
}

impl WatcherActor {
    pub fn register(parent: &Rc<ActorContext>, tab: &InspectedTab) -> Rc<Self> {
        parent.register_child("watcher", |context| Self {
            context,
            tab: tab.clone(),
            target: ActorSlot::default(),
            thread: ActorSlot::default(),
            blackboxing: ActorSlot::default(),
            breakpoint_list: ActorSlot::default(),
            cookies: ActorSlot::default(),
            indexed_db: ActorSlot::default(),
            layers: ActorSlot::default(),
            local_storage: ActorSlot::default(),
            session_storage: ActorSlot::default(),
            network_parent: ActorSlot::default(),
            target_configuration: ActorSlot::default(),
            thread_configuration: ActorSlot::default(),
            watched_resources: RefCell::default(),
            blackboxed_sources: RefCell::default(),
            sources: RefCell::default(),
            debugger: RefCell::default(),
            client: RefCell::default(),
        })
    }

    /// What the watcher can watch.
    pub fn serialize_description(&self) -> Object {
        json!({
            "shared_worker": false,
            "service_worker": false,
            "frame": true,
            "process": false,
            "worker": false,
            "resources": {
                "Cache": false,
                "console-message": true,
                "cookies": true,
                "css-change": false,
                "css-message": false,
                "css-registered-properties": false,
                "document-event": true,
                "error-message": true,
                "extension-storage": false,
                "indexed-db": true,
                "jstracer-state": true,
                "jstracer-trace": true,
                "last-private-context-exit": false,
                "local-storage": true,
                "network-event": true,
                "network-event-stacktrace": false,
                "platform-message": false,
                "reflow": false,
                "server-sent-event": false,
                "session-storage": true,
                "source": true,
                "stylesheet": false,
                "thread-state": true,
                "websocket": false,
            },
        })
        .into_object()
    }

    fn is_watching(&self, resource_type: ResourceType) -> bool {
        self.watched_resources.borrow().contains(&resource_type)
    }

    // --- Targets

    fn watch_targets(self: &Rc<Self>, reply: Reply) {
        if self.client.borrow().is_none() {
            let client = self.tab.connect_client();
            self.client.replace(Some(client));
        }
        let target = self.target.get().unwrap_or_else(|| self.create_frame_target());
        reply.done();
        self.send_frame_target_available_message(&target);
    }

    fn create_frame_target(self: &Rc<Self>) -> Rc<FrameActor> {
        // NB: The target takes these over, so that they go away with it.
        let (context, tab) = (&self.context, &self.tab);
        let css_properties = CssPropertiesActor::register(context);
        let thread = ThreadActor::register(context, tab, Rc::downgrade(self));
        let console = ConsoleActor::register(context, tab, Rc::downgrade(&thread));
        let style_sheets = StyleSheetsActor::register(context, tab);
        let inspector = InspectorActor::register(context, tab, Rc::downgrade(&style_sheets));
        let accessibility = AccessibilityActor::register(context, tab);
        let actors = TargetActors {
            accessibility,
            console,
            css_properties,
            inspector,
            style_sheets,
            thread,
        };
        let target = FrameActor::register(context, tab, Rc::downgrade(self), &actors);
        self.target.set(&target);
        self.thread.set(&actors.thread);

        if self.is_watching(ResourceType::ThreadState) {
            self.attach_debugger(&actors.thread);
        }
        self.start_sending_console_output(
            self.is_watching(ResourceType::ConsoleMessage),
            self.is_watching(ResourceType::ErrorMessage),
        );
        if let Some(thread_configuration) = self.thread_configuration.get() {
            thread_configuration.reapply_configuration();
        }
        if let Some(breakpoint_list) = self.breakpoint_list.get() {
            breakpoint_list.reapply_breakpoints();
        }
        target
    }

    /// Lets a new target take the place of the one whose page is gone.
    pub fn switch_frame_target(self: &Rc<Self>, previous_target: &Rc<FrameActor>, navigation: FinishedNavigation) {
        if !self
            .target
            .get()
            .is_some_and(|target| Rc::ptr_eq(&target, previous_target))
        {
            return;
        }
        self.context.emit(json!({
            "type": "target-destroyed-form",
            "target": previous_target.serialize_target(),
            "options": {
                "isTargetSwitching": true,
                "shouldDestroyTargetFront": true,
            },
        }));
        previous_target.stop_listening();
        previous_target.context().unregister();

        let target = self.create_frame_target();
        target.take_network_events_from(previous_target);
        self.send_frame_target_available_message(&target);
        target.report_navigation_later(navigation);
        let watched_resources = self.watched_resources.borrow().clone();
        self.send_existing_resources(&watched_resources);

        for (url, state) in self.blackboxed_sources.borrow().iter() {
            state.apply(&self.tab, url);
        }
    }

    fn send_frame_target_available_message(&self, target: &FrameActor) {
        self.context.emit(json!({
            "type": "target-available-form",
            "target": target.serialize_target(),
        }));
        target.send_frame_update_message();
    }

    // --- Resources

    fn watch_resources(self: &Rc<Self>, names: &[Value], reply: Reply) {
        // NB: Other types are sent without being watched, or there is nothing to send of them.
        let requested: BTreeSet<ResourceType> = names
            .iter()
            .filter_map(|name| ResourceType::from_name(name.as_str()?))
            .collect();
        let is_new = |resource_type| requested.contains(&resource_type) && !self.is_watching(resource_type);
        let should_send_messages = is_new(ResourceType::ConsoleMessage);
        let should_send_errors = is_new(ResourceType::ErrorMessage);
        if is_new(ResourceType::Source) {
            self.start_watching_sources();
        }
        if requested.contains(&ResourceType::ThreadState) {
            self.start_watching_thread_state_resources();
        }
        self.watched_resources.borrow_mut().extend(&requested);

        reply.done();
        // The page sends what it output before, and then each new message or error, to the frame target's listener.
        if self.target.get().is_some() {
            self.start_sending_console_output(should_send_messages, should_send_errors);
        }
        self.send_existing_resources(&requested);
    }

    /// Sends what there is already of the types.
    fn send_existing_resources(self: &Rc<Self>, resource_types: &BTreeSet<ResourceType>) {
        for resource_type in resource_types {
            match resource_type {
                ResourceType::Cookies => {
                    let cookies = self
                        .cookies
                        .get_or_register(|| CookiesActor::register(&self.context, &self.tab));
                    self.send_storage(*resource_type, cookies.serialize_storage());
                }
                ResourceType::IndexedDb => self.send_indexed_db(),
                ResourceType::LocalStorage => {
                    let storage = self.web_storage(&self.local_storage, StorageEndpoint::LocalStorage);
                    self.send_storage(*resource_type, storage.serialize_storage());
                }
                ResourceType::SessionStorage => {
                    let storage = self.web_storage(&self.session_storage, StorageEndpoint::SessionStorage);
                    self.send_storage(*resource_type, storage.serialize_storage());
                }
                ResourceType::Source => {
                    if let Some(target) = self.target.get() {
                        target.send_sources();
                    }
                }
                ResourceType::ConsoleMessage | ResourceType::ErrorMessage | ResourceType::ThreadState => {}
            }
        }
    }

    fn web_storage(&self, slot: &ActorSlot<StorageActor>, endpoint: StorageEndpoint) -> Rc<StorageActor> {
        slot.get_or_register(|| StorageActor::register(&self.context, &self.tab, endpoint))
    }

    fn send_storage(&self, resource_type: ResourceType, storage: Object) {
        self.context
            .emit(resources_available(resource_type.name(), vec![storage.into()]));
    }

    fn send_indexed_db(self: &Rc<Self>) {
        let indexed_db = self
            .indexed_db
            .get_or_register(|| IndexedDbActor::register(&self.context, &self.tab));
        let watcher = Rc::downgrade(self);
        indexed_db.get_storage_resource(move |storage| {
            if let Some(watcher) = watcher.upgrade() {
                watcher.send_storage(ResourceType::IndexedDb, storage);
            }
        });
    }

    fn start_watching_sources(self: &Rc<Self>) {
        let sources = self.tab.listen_for_sources(weak_callback(self, |watcher, source| {
            if let Some(target) = watcher.target.get() {
                target.send_source(&source);
            }
        }));
        drop(self.sources.replace(sources));
    }

    fn start_sending_console_output(&self, messages: bool, errors: bool) {
        if messages || errors {
            self.tab.start_sending_console_output(messages, errors);
        }
    }

    // --- Debugger

    pub fn start_watching_thread_state_resources(self: &Rc<Self>) {
        let is_new = self.watched_resources.borrow_mut().insert(ResourceType::ThreadState);
        if is_new && let Some(thread) = self.thread.get() {
            self.attach_debugger(&thread);
        }
    }

    fn attach_debugger(&self, thread: &Rc<ThreadActor>) {
        let debugger = self
            .tab
            .attach_debugger(weak_callback(thread, |thread, event| match event {
                DebuggerEvent::Paused { pause } => thread.did_pause(pause),
                DebuggerEvent::Resumed => thread.did_resume(),
            }));
        // NB: The debugger stays attached when the thread of a new target takes the place of an old one, as the old
        //     subscription only ends after the new one took its place.
        drop(self.debugger.replace(debugger));
    }

    /// Tells the client that the debugger paused or resumed.
    pub fn send_thread_state_available_message(&self, resource: Object) {
        if let Some(target) = self.target.get() {
            target.send_thread_state(resource);
        }
    }

    /// Remembers what is blackboxed for the pages that the tab navigates to, and tells the debugger. No ranges mean the
    /// whole source.
    pub fn update_debugger_blackboxing(
        &self,
        url: &str,
        ranges: &[DebuggerBlackboxRange],
        operation: DebuggerBlackboxingOperation,
    ) {
        {
            let mut sources = self.blackboxed_sources.borrow_mut();
            let state = sources.entry(url.to_owned()).or_default();
            state.update(ranges, operation);
            if state.is_empty() {
                sources.remove(url);
            }
        }
        self.tab.update_debugger_blackboxing(url, ranges, operation);
    }

    pub fn is_source_fully_blackboxed(&self, url: &str) -> bool {
        self.blackboxed_sources
            .borrow()
            .get(url)
            .is_some_and(|state| state.is_fully_blackboxed && state.unblackboxed_ranges.is_empty())
    }

    pub fn is_paused_in_source(&self, source: SourceIdentifier) -> bool {
        self.thread
            .get()
            .is_some_and(|thread| thread.is_paused_in_source(source))
    }
}

impl Actor for WatcherActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, data, reply } = request;
        match kind.as_str() {
            "getBlackboxingActor" => {
                let blackboxing = self
                    .blackboxing
                    .get_or_register(|| BlackboxingActor::register(&self.context, Rc::downgrade(&self)));
                reply.send(json!({ "blackboxing": blackboxing.context().name() }));
            }
            "getBreakpointListActor" => {
                let breakpoint_list = self
                    .breakpoint_list
                    .get_or_register(|| BreakpointListActor::register(&self.context, &self.tab));
                reply.send(json!({ "breakpointList": breakpoint_list.context().name() }));
            }
            "getLayersActor" => {
                let layers = self
                    .layers
                    .get_or_register(|| LayersActor::register(&self.context, &self.tab));
                reply.send(json!({ "layers": layers.context().name() }));
            }
            "getNetworkParentActor" => {
                let network_parent = self
                    .network_parent
                    .get_or_register(|| NetworkParentActor::register(&self.context));
                reply.send(json!({ "network": network_parent.context().name() }));
            }
            "getParentBrowsingContextID" => {
                if let Some(id) = reply.required::<u64>(&data, "browsingContextID") {
                    reply.send(json!({ "browsingContextID": id }));
                }
            }
            "getTargetConfigurationActor" => {
                let target_configuration = self
                    .target_configuration
                    .get_or_register(|| TargetConfigurationActor::register(&self.context));
                reply.send(json!({ "configuration": target_configuration.serialize_configuration() }));
            }
            "getThreadConfigurationActor" => {
                let thread_configuration = self
                    .thread_configuration
                    .get_or_register(|| ThreadConfigurationActor::register(&self.context, &self.tab));
                reply.send(json!({ "configuration": thread_configuration.serialize_configuration() }));
            }
            "watchResources" => {
                if let Some(names) = reply.required::<&Vec<Value>>(&data, "resourceTypes") {
                    self.watch_resources(names, reply);
                }
            }
            "watchTargets" => match reply.required::<&str>(&data, "targetType") {
                Some("frame") => self.watch_targets(reply),
                Some(_) => reply.unrecognized(&kind),
                None => {}
            },
            // FIXME: Stop sending what the client does not want any more.
            // NB: The client does not expect a reply to these, and would take one for that of another request.
            "unwatchTargets" | "unwatchResources" => reply.none(),
            "clearResources" => {
                reply.none();
                let types = data.get("resourceTypes").and_then(Value::as_array);
                if types.is_some_and(|types| types.iter().any(|kind| kind == "network-event"))
                    && let Some(target) = self.target.get()
                {
                    target.clear_network_events();
                }
            }
            _ => reply.unrecognized(&kind),
        }
    }

    fn closed(&self) {
        drop(self.sources.take());
        drop(self.debugger.take());
        self.client.take();
    }
}

/// What is blackboxed in one source.
#[derive(Default)]
struct BlackboxState {
    is_fully_blackboxed: bool,
    /// The ranges that are, if the source as a whole is not.
    blackboxed_ranges: Vec<DebuggerBlackboxRange>,
    /// The ranges that are not, if the source as a whole is.
    unblackboxed_ranges: Vec<DebuggerBlackboxRange>,
}

impl BlackboxState {
    fn update(&mut self, ranges: &[DebuggerBlackboxRange], operation: DebuggerBlackboxingOperation) {
        let is_blackboxing = operation == DebuggerBlackboxingOperation::Blackbox;
        if ranges.is_empty() {
            *self = Self {
                is_fully_blackboxed: is_blackboxing,
                ..Self::default()
            };
            return;
        }
        let exceptions = if self.is_fully_blackboxed {
            &mut self.unblackboxed_ranges
        } else {
            &mut self.blackboxed_ranges
        };
        if is_blackboxing == self.is_fully_blackboxed {
            exceptions.retain(|range| !ranges.contains(range));
            return;
        }
        for range in ranges {
            if !exceptions.contains(range) {
                exceptions.push(*range);
            }
        }
    }

    fn is_empty(&self) -> bool {
        !self.is_fully_blackboxed && self.blackboxed_ranges.is_empty()
    }

    /// Tells the debugger of a page that knows of no blackboxing yet.
    fn apply(&self, tab: &InspectedTab, url: &str) {
        let blackbox = DebuggerBlackboxingOperation::Blackbox;
        if !self.is_fully_blackboxed {
            tab.update_debugger_blackboxing(url, &self.blackboxed_ranges, blackbox);
            return;
        }
        tab.update_debugger_blackboxing(url, &[], blackbox);
        if !self.unblackboxed_ranges.is_empty() {
            tab.update_debugger_blackboxing(url, &self.unblackboxed_ranges, DebuggerBlackboxingOperation::Unblackbox);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_host::{TAB, TestBench, TestClient};
    use crate::host::{HostCall, HostRequest, HostTopic};
    use crate::reply::error;
    use crate::scope::Scope;

    struct Fixture {
        bench: TestBench,
        client: TestClient,
        name: String,
    }

    impl Fixture {
        fn new() -> Self {
            let bench = TestBench::new();
            bench.host.set_answer(HostRequest::RetrieveStyleSheets, Ok(json!([])));
            let client = bench.open(Scope::AllTabs);
            let name = client.watcher_actor(TAB);
            Self { bench, client, name }
        }

        fn actor(&self) -> Rc<WatcherActor> {
            self.client.context().actor(&self.name).unwrap()
        }

        /// Sends the request, and gives all that comes after the reply.
        #[track_caller]
        fn watch(&self, kind: &str, parameter: &str, value: Value) -> Vec<Value> {
            self.client
                .send(&json!({ "to": self.name, "type": kind, (parameter): value }));
            let mut packets = self.client.take_packets();
            assert_eq!(packets.remove(0), json!({ "from": self.name }));
            packets
        }

        #[track_caller]
        fn watch_targets(&self) -> Value {
            let mut packets = self.watch("watchTargets", "targetType", json!("frame"));
            assert_eq!(packets[0]["type"], "target-available-form");
            assert_eq!(packets[0]["from"], *self.name);
            assert_eq!(packets[1]["type"], "frameUpdate");
            assert_eq!(packets[1]["from"], packets[0]["target"]["actor"]);
            packets[0]["target"].take()
        }

        #[track_caller]
        fn watch_resources(&self, resource_types: Value) -> Vec<Value> {
            self.watch("watchResources", "resourceTypes", resource_types)
        }

        fn navigate(&self, url: &str) -> Vec<Value> {
            self.bench.host.set_url(TAB, url);
            let started = json!({ "type": "started", "url": url });
            self.bench.event(HostTopic::NavigationEvents, &started, &[]);
            let finished = json!({ "type": "finished", "url": url, "title": "New" });
            self.bench.event(HostTopic::NavigationEvents, &finished, &[]);
            self.client.take_packets()
        }

        fn calls(&self, call: HostCall) -> Vec<Value> {
            let calls = self.bench.host.take_calls().into_iter();
            calls.filter(|it| it.0 == call).map(|it| it.2).collect()
        }
    }

    /// The types of messages, or of the resources in them.
    fn kinds(packets: &[Value]) -> Vec<&str> {
        packets
            .iter()
            .filter_map(|packet| packet["array"][0][0].as_str().or(packet["type"].as_str()))
            .collect()
    }

    #[test]
    fn a_target_has_the_form_of_the_client() {
        let fixture = Fixture::new();
        let target = fixture.watch_targets();
        let name = |member: &str| {
            let name = target[member].as_str().unwrap();
            assert!(fixture.bench.server.has_actor(fixture.client.id(), name));
            name
        };
        assert_eq!(
            target.to_string(),
            json!({
                "actor": name("actor"),
                "targetType": "frame",
                "title": "Example",
                "url": "https://example.com/",
                "browsingContextID": TAB,
                "followWindowGlobalLifeCycle": true,
                "innerWindowId": 1,
                "isPopup": false,
                "isPrivate": false,
                "outerWindowID": TAB,
                "processID": 1,
                "topInnerWindowId": 1,
                "isTopLevelTarget": true,
                "traits": {
                    "frames": true,
                    "isBrowsingContext": true,
                    "logInPage": false,
                    "navigation": true,
                    "supportsTopLevelTargetFlag": true,
                    "watchpoints": false,
                },
                "accessibilityActor": name("accessibilityActor"),
                "consoleActor": name("consoleActor"),
                "cssPropertiesActor": name("cssPropertiesActor"),
                "inspectorActor": name("inspectorActor"),
                "styleSheetsActor": name("styleSheetsActor"),
                "threadActor": name("threadActor"),
            })
            .to_string()
        );
        assert!(fixture.bench.host.is_subscribed(HostTopic::Client));
        assert_eq!(fixture.watch_targets(), target);
    }

    #[test]
    fn actors_are_made_once() {
        let fixture = Fixture::new();
        for (kind, member) in [
            ("getBlackboxingActor", "blackboxing"),
            ("getBreakpointListActor", "breakpointList"),
            ("getLayersActor", "layers"),
            ("getNetworkParentActor", "network"),
            ("getTargetConfigurationActor", "configuration"),
            ("getThreadConfigurationActor", "configuration"),
        ] {
            let request = json!({ "to": fixture.name, "type": kind });
            let reply = fixture.client.request(request.clone());
            assert!(!reply[member].is_null());
            assert_eq!(fixture.client.request(request), reply);
        }
    }

    #[test]
    fn requests_that_are_no_use() {
        let fixture = Fixture::new();
        let error = |mut packet: Value| {
            packet["to"] = (*fixture.name).into();
            fixture.client.request(packet)["error"].take()
        };
        for kind in ["watchTargets", "watchResources", "getParentBrowsingContextID"] {
            assert_eq!(error(json!({ "type": kind })), error::MISSING_PARAMETER);
        }
        assert_eq!(
            error(json!({ "type": "watchTargets", "targetType": "worker" })),
            error::UNRECOGNIZED_PACKET_TYPE
        );
        assert_eq!(error(json!({ "type": "nonsense" })), error::UNRECOGNIZED_PACKET_TYPE);
        let parent = json!({ "to": fixture.name, "type": "getParentBrowsingContextID", "browsingContextID": 3 });
        assert_eq!(
            fixture.client.request(parent),
            json!({ "browsingContextID": 3, "from": fixture.name })
        );
        fixture
            .client
            .send(&json!({ "to": fixture.name, "type": "unwatchResources", "resourceTypes": [] }));
        assert_eq!(fixture.client.take_packets(), Vec::<Value>::new());
    }

    #[test]
    fn storage_comes_after_the_reply() {
        let fixture = Fixture::new();
        let none = fixture.watch_resources(json!(["document-event", "nonsense", 3, "thread-state"]));
        assert_eq!(none, Vec::<Value>::new());
        let packets = fixture.watch_resources(json!(["session-storage", "local-storage", "indexed-db", "cookies"]));
        assert_eq!(kinds(&packets), ["cookies", "local-storage", "session-storage"]);
        assert_eq!(packets[0]["from"], *fixture.name);
        assert_eq!(packets[0]["array"][0][1][0]["resourceKey"], "cookies");
        assert_eq!(packets[1]["array"][0][1][0]["resourceKey"], "localStorage");

        fixture
            .bench
            .complete(HostRequest::InspectIndexedDatabaseStorage, Ok(json!({})));
        let indexed_db = fixture.client.take_packets();
        assert_eq!(kinds(&indexed_db), ["indexed-db"]);

        let again = fixture.watch_resources(json!(["cookies"]));
        assert_eq!(again, packets[..1]);
    }

    #[test]
    fn console_output_is_asked_for_once() {
        let fixture = Fixture::new();
        fixture.watch_resources(json!(["console-message"]));
        assert_eq!(fixture.calls(HostCall::StartSendingConsoleOutput), Vec::<Value>::new());
        fixture.watch_targets();
        fixture.watch_resources(json!(["console-message", "error-message", "error-message"]));
        fixture.watch_resources(json!(["console-message", "error-message"]));
        assert_eq!(
            fixture.calls(HostCall::StartSendingConsoleOutput),
            [
                json!({ "messages": true, "errors": false }),
                json!({ "messages": false, "errors": true })
            ]
        );
        fixture.navigate("https://other.example/");
        assert_eq!(
            fixture.calls(HostCall::StartSendingConsoleOutput),
            [json!({ "messages": true, "errors": true })]
        );
    }

    #[test]
    fn a_navigation_replaces_the_target() {
        let fixture = Fixture::new();
        fixture.watch_resources(json!(["cookies"]));
        let target = fixture.watch_targets();
        let request = json!({
            "type": "requestStarted",
            "requestId": 7,
            "url": "https://other.example/",
            "method": "GET",
            "startTime": 0,
            "requestHeaders": [],
            "referrerPolicy": "",
            "isNavigationRequest": true,
            "priority": "auto",
        });

        let url = "https://other.example/";
        fixture.bench.host.set_url(TAB, url);
        let started = json!({ "type": "started", "url": url });
        fixture.bench.event(HostTopic::NavigationEvents, &started, &[]);
        let will_navigate = fixture.client.take_packets();
        assert_eq!(will_navigate[0]["from"], target["actor"]);
        let event = &will_navigate[0]["array"][0][1][0];
        assert_eq!(event["name"], "will-navigate");
        assert_eq!(event["newURI"], url);

        fixture.bench.event(HostTopic::NetworkEvents, &request, &[]);
        let network_event = fixture.client.take_packets()[0]["array"][0][1][0]["actor"].take();

        let finished = json!({ "type": "finished", "url": url, "title": "New" });
        fixture.bench.event(HostTopic::NavigationEvents, &finished, &[]);
        let packets = fixture.client.take_packets();
        let of_target: Vec<_> = packets
            .iter()
            .filter(|packet| packet["from"] == *fixture.name)
            .cloned()
            .collect();
        assert_eq!(
            kinds(&of_target),
            ["target-destroyed-form", "target-available-form", "cookies"]
        );
        assert_eq!(of_target[0]["target"]["actor"], target["actor"]);
        assert_eq!(
            of_target[0]["options"],
            json!({ "isTargetSwitching": true, "shouldDestroyTargetFront": true })
        );
        let new_target = &of_target[1]["target"];
        assert_eq!([&new_target["url"], &new_target["title"]], [url, "New"]);
        assert_eq!(new_target["innerWindowId"], 2);
        assert_eq!(
            of_target[2]["array"][0][1][0]["hosts"],
            json!({ "https://other.example": [] })
        );

        // The actors of the old page are gone, but for the requests of the navigation.
        for member in ["actor", "consoleActor", "threadActor", "inspectorActor"] {
            assert_ne!(target[member], new_target[member]);
            let old = json!({ "to": target[member], "type": "nonsense" });
            assert_eq!(fixture.client.request(old)["error"], error::UNKNOWN_ACTOR);
        }
        let headers = json!({ "to": network_event, "type": "getRequestHeaders" });
        assert_eq!(fixture.client.request(headers)["headers"], json!([]));
        let response = json!({
            "type": "responseHeadersReceived",
            "requestId": 7,
            "statusCode": 200,
            "responseHeaders": [],
            "cacheState": "local",
        });
        fixture.bench.event(HostTopic::NetworkEvents, &response, &[]);
        let update = fixture.client.take_packets().remove(0);
        assert_eq!(update["from"], new_target["actor"]);
        assert_eq!(update["array"][0][1][0]["resourceId"], 7);

        let clear = json!({ "to": fixture.name, "type": "clearResources", "resourceTypes": ["network-event"] });
        fixture.client.send(&clear);
        fixture.bench.pump();
        assert_eq!(fixture.client.take_packets(), Vec::<Value>::new());
        let headers = json!({ "to": network_event, "type": "getRequestHeaders" });
        assert_eq!(fixture.client.request(headers)["error"], error::UNKNOWN_ACTOR);

        // The client hears of the page once it asks for its frames, and only then.
        let list_frames = json!({ "to": new_target["actor"], "type": "listFrames" });
        fixture.client.send(&list_frames);
        let packets = fixture.client.take_packets();
        assert_eq!(packets[0]["frames"][0]["url"], url);
        let names: Vec<_> = packets[1..]
            .iter()
            .map(|packet| packet["array"][0][1][0]["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["dom-loading", "dom-interactive", "dom-complete"]);
        assert_eq!(packets[2]["array"][0][1][0]["title"], "New");
        fixture.client.request(list_frames);
    }

    #[test]
    fn sources_come_from_the_page_and_as_it_gets_them() {
        let fixture = Fixture::new();
        fixture.watch_targets();
        assert!(!fixture.bench.host.is_subscribed(HostTopic::Sources));
        fixture.watch_resources(json!(["source"]));
        assert!(fixture.bench.host.is_subscribed(HostTopic::Sources));
        fixture.bench.complete(HostRequest::RetrieveSources, Ok(json!([])));
        let packets = fixture.client.take_packets();
        assert_eq!(packets[0]["array"], json!([["source", []]]));
        let source = json!({
            "id": { "documentId": 1, "scriptId": 2 },
            "displayUrl": "https://example.com/a.js",
            "introductionType": "scriptElement",
            "contentType": "text/javascript",
            "isInlineSource": false,
            "sourceStartLine": 1,
            "sourceStartColumn": 0,
            "sourceLength": 3,
        });
        fixture.bench.event(HostTopic::Sources, &source, &[]);
        let packets = fixture.client.take_packets();
        assert_eq!(kinds(&packets), ["source"]);
        assert_eq!(packets[0]["array"][0][1].as_array().unwrap().len(), 1);
    }

    #[test]
    fn a_paused_target_stays_until_the_page_goes_on() {
        let fixture = Fixture::new();
        fixture.watch_targets();
        fixture.watch_resources(json!(["thread-state"]));
        assert!(fixture.bench.host.is_subscribed(HostTopic::Debugger));
        let location = json!({
            "source": {
                "id": { "documentId": 1, "scriptId": 2 },
                "displayUrl": "https://example.com/a.js",
                "introductionType": "scriptElement",
                "contentType": "text/javascript",
                "isInlineSource": false,
                "sourceStartLine": 1,
                "sourceStartColumn": 0,
                "sourceLength": 3,
            },
            "line": 4,
            "column": 2,
        });
        let frame = json!({
            "id": 1,
            "displayName": "run",
            "location": location,
            "thisValue": { "type": "undefined" },
            "arguments": [],
        });
        let paused = json!({ "type": "paused", "pause": { "reason": "debuggerStatement", "frames": [frame] } });
        fixture.bench.event(HostTopic::Debugger, &paused, &[]);
        let packets = fixture.client.take_packets();
        assert_eq!(kinds(&packets), ["thread-state"]);

        let finished = json!({ "type": "finished", "url": "https://example.com/", "title": "New" });
        fixture.bench.event(HostTopic::NavigationEvents, &finished, &[]);
        assert!(!kinds(&fixture.client.take_packets()).contains(&"target-destroyed-form"));
        fixture
            .bench
            .event(HostTopic::Debugger, &json!({ "type": "resumed" }), &[]);
        let packets = fixture.client.take_packets();
        assert_eq!(kinds(&packets)[..2], ["thread-state", "target-destroyed-form"]);
        assert!(fixture.bench.host.is_subscribed(HostTopic::Debugger));
    }

    #[test]
    fn blackboxing_outlives_the_page() {
        let fixture = Fixture::new();
        fixture.watch_targets();
        let range = |line: u32| -> DebuggerBlackboxRange {
            serde_json::from_value(
                json!({ "start": { "line": line, "column": 0 }, "end": { "line": line, "column": 9 } }),
            )
            .unwrap()
        };
        let (blackbox, unblackbox) = (
            DebuggerBlackboxingOperation::Blackbox,
            DebuggerBlackboxingOperation::Unblackbox,
        );
        let watcher = fixture.actor();
        watcher.update_debugger_blackboxing("a.js", &[], blackbox);
        assert!(watcher.is_source_fully_blackboxed("a.js"));
        watcher.update_debugger_blackboxing("a.js", &[range(1), range(2)], unblackbox);
        assert!(!watcher.is_source_fully_blackboxed("a.js"));
        watcher.update_debugger_blackboxing("a.js", &[range(1)], blackbox);
        watcher.update_debugger_blackboxing("b.js", &[range(3), range(4), range(3)], blackbox);
        watcher.update_debugger_blackboxing("b.js", &[range(4)], unblackbox);
        watcher.update_debugger_blackboxing("c.js", &[], blackbox);
        watcher.update_debugger_blackboxing("c.js", &[], unblackbox);
        assert_eq!(fixture.calls(HostCall::UpdateDebuggerBlackboxing).len(), 7);

        fixture.navigate("https://example.com/");
        assert_eq!(
            fixture.calls(HostCall::UpdateDebuggerBlackboxing),
            [
                json!({ "url": "a.js", "ranges": [], "operation": "blackbox" }),
                json!({ "url": "a.js", "ranges": [range(2)], "operation": "unblackbox" }),
                json!({ "url": "b.js", "ranges": [range(3)], "operation": "blackbox" }),
            ]
        );
    }

    #[test]
    fn nothing_is_left_after_the_client() {
        let fixture = Fixture::new();
        fixture.watch_targets();
        fixture.watch_resources(json!([
            "cookies",
            "indexed-db",
            "local-storage",
            "session-storage",
            "source",
            "thread-state",
            "console-message",
        ]));
        fixture.navigate("https://other.example/");
        assert!(fixture.bench.host.subscription_count() > 8);
        fixture.client.close();
        assert_eq!(fixture.bench.host.subscription_count(), 0);
    }
}
