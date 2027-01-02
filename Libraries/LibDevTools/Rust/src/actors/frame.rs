/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::RefCell;
use std::fmt::Write;
use std::rc::{Rc, Weak};

use ak::time::UnixDateTime;
use libwebcommon_rust::json::Members;
use serde_json::{Value, json};

use super::accessibility::AccessibilityActor;
use super::console::ConsoleActor;
use super::css_properties::CssPropertiesActor;
use super::inspector::InspectorActor;
use super::network_event::{NetworkEventActor, NetworkLog};
use super::style_sheets::StyleSheetsActor;
use super::thread::ThreadActor;
use super::watcher::{WatcherActor, resources_available, resources_updated};
use crate::actor::{Actor, ActorContext, weak_callback};
use crate::host::console::{ConsoleLogLevel, ConsoleLogType, ConsoleOutput, ConsoleOutputType, StackFrame};
use crate::host::debugger::{DebuggerObjectScope, DebuggerResumeMode};
use crate::host::navigation::NavigationEvent;
use crate::host::network::{NetworkEvent, NetworkRequestData};
use crate::host::sources::SourceDescription;
use crate::host::styles::{StyleSheetIdentifier, StyleSheetType};
use crate::host::{InspectedTab, Subscription};
use crate::json::Object;
use crate::reply::{IntoObject, Request};

/// The actors for the parts of a page, which the target names to the client.
pub struct TargetActors {
    pub accessibility: Rc<AccessibilityActor>,
    pub console: Rc<ConsoleActor>,
    pub css_properties: Rc<CssPropertiesActor>,
    pub inspector: Rc<InspectorActor>,
    pub style_sheets: Rc<StyleSheetsActor>,
    pub thread: Rc<ThreadActor>,
}

/// A page that the tab shows, which the client knows as a target. Another one takes its place after a navigation.
pub struct FrameActor {
    context: Rc<ActorContext>,
    tab: InspectedTab,
    watcher: Weak<WatcherActor>,
    /// The names of the actors for the parts of the page, as the target has them.
    actor_names: Object,
    console: Weak<ConsoleActor>,
    inspector: Weak<InspectorActor>,
    style_sheets: Weak<StyleSheetsActor>,
    thread: Weak<ThreadActor>,
    /// The latest navigation, once it has finished and until another target takes the place of this one.
    finished_navigation: RefCell<Option<FinishedNavigation>>,
    /// The navigation that led to this page, until the client hears of it.
    unreported_navigation: RefCell<Option<FinishedNavigation>>,
    network_log: RefCell<NetworkLog>,
    console_messages: RefCell<Subscription>,
    subscriptions: RefCell<Vec<Subscription>>,
}

pub struct FinishedNavigation {
    pub url: String,
    pub title: String,
}

impl FrameActor {
    /// Takes over the actors for the parts of the page.
    pub fn register(
        parent: &Rc<ActorContext>,
        tab: &InspectedTab,
        watcher: Weak<WatcherActor>,
        actors: &TargetActors,
    ) -> Rc<Self> {
        let actor_names = json!({
            "accessibilityActor": actors.accessibility.context().name(),
            "consoleActor": actors.console.context().name(),
            "cssPropertiesActor": actors.css_properties.context().name(),
            "inspectorActor": actors.inspector.context().name(),
            "styleSheetsActor": actors.style_sheets.context().name(),
            "threadActor": actors.thread.context().name(),
        })
        .into_object();
        let actor = parent.register_child("frame", |context| Self {
            context,
            tab: tab.clone(),
            watcher,
            actor_names,
            console: Rc::downgrade(&actors.console),
            inspector: Rc::downgrade(&actors.inspector),
            style_sheets: Rc::downgrade(&actors.style_sheets),
            thread: Rc::downgrade(&actors.thread),
            finished_navigation: RefCell::default(),
            unreported_navigation: RefCell::default(),
            network_log: RefCell::default(),
            console_messages: RefCell::default(),
            subscriptions: RefCell::default(),
        });
        for child in [
            actors.accessibility.context(),
            actors.console.context(),
            actors.css_properties.context(),
            actors.inspector.context(),
            actors.style_sheets.context(),
            actors.thread.context(),
        ] {
            actor.context.adopt(child);
        }
        actor.start_listening();
        actor
    }

    fn start_listening(self: &Rc<Self>) {
        let console_messages = self
            .tab
            .listen_for_console_messages(weak_callback(self, |frame, output| {
                frame.on_console_message(output);
            }));
        drop(self.console_messages.replace(console_messages));

        // FIXME: We should adopt WebContent to inform us when style sheets are available or removed.
        let frame = Rc::downgrade(self);
        self.tab.retrieve_style_sheets(move |style_sheets| {
            if let (Some(frame), Ok(style_sheets)) = (frame.upgrade(), style_sheets) {
                frame.style_sheets_available(style_sheets);
            }
        });

        let network_events = self
            .tab
            .listen_for_network_events(weak_callback(self, |frame, event| frame.on_network_event(event)));
        let navigation_events =
            self.tab
                .listen_for_navigation_events(weak_callback(self, |frame, event| match event {
                    NavigationEvent::Started { url } => frame.on_navigation_started(&url),
                    NavigationEvent::Finished { url, title } => frame.on_navigation_finished(url, title),
                }));
        let inspect_element_requests =
            self.tab
                .listen_for_inspect_element_requests(weak_callback(self, |frame, node| {
                    if let Some(console) = frame.console.upgrade() {
                        console.inspect_element(node);
                    }
                }));
        self.subscriptions
            .replace(vec![network_events, navigation_events, inspect_element_requests]);
    }

    pub fn stop_listening(&self) {
        drop(self.console_messages.take());
        self.subscriptions.take();
    }

    /// Takes over the requests of the page that this one replaces. Some are still in flight, and the client asks for
    /// the details of finished ones later.
    pub fn take_network_events_from(&self, previous_target: &Self) {
        let network_log = previous_target.network_log.borrow_mut().take_current(&self.context);
        self.network_log.replace(network_log);
    }

    pub fn clear_network_events(&self) {
        self.network_log.borrow_mut().clear();
    }

    /// Tells the client of the navigation that led to this page, once it is ready to listen.
    pub fn report_navigation_later(&self, navigation: FinishedNavigation) {
        self.unreported_navigation.replace(Some(navigation));
    }

    fn report_navigation(&self) {
        let Some(FinishedNavigation { url, title }) = self.unreported_navigation.take() else {
            return;
        };
        self.send_document_event("dom-loading", json!({ "url": url }));
        self.send_document_event("dom-interactive", json!({ "url": url, "title": title }));
        self.send_document_event("dom-complete", json!({}));
    }

    fn serialize_frame_list(&self) -> Value {
        json!([{
            "id": self.tab.id(),
            "title": self.tab.title(),
            "url": self.tab.url(),
        }])
    }

    pub fn send_frame_update_message(&self) {
        self.context
            .emit(json!({ "type": "frameUpdate", "frames": self.serialize_frame_list() }));
    }

    /// The form of the target.
    pub fn serialize_target(&self) -> Object {
        let id = self.tab.id();
        let inner_window_id = self.tab.inner_window_id();
        let mut target = json!({
            "actor": self.context.name(),
            "targetType": "frame",
            "title": self.tab.title(),
            "url": self.tab.url(),
            "browsingContextID": id,
            "followWindowGlobalLifeCycle": true,
            "innerWindowId": inner_window_id,
            "isPopup": false,
            "isPrivate": false,
            "outerWindowID": id,
            "processID": 1,
            "topInnerWindowId": inner_window_id,
            "isTopLevelTarget": true,
            "traits": {
                "frames": true,
                "isBrowsingContext": true,
                "logInPage": false,
                "navigation": true,
                "supportsTopLevelTargetFlag": true,
                "watchpoints": false,
            },
        })
        .into_object();
        target.extend(self.actor_names.clone());
        target
    }

    // --- Resources

    fn style_sheets_available(&self, style_sheets: Vec<StyleSheetIdentifier>) {
        let Some(actor) = self.style_sheets.upgrade() else {
            return;
        };
        let tab_url = self.tab.url();
        let sheets = style_sheets
            .iter()
            .enumerate()
            .map(|(index, style_sheet)| {
                let url = style_sheet.url.as_deref();
                let (href, title, source_map_base_url) = match (url, style_sheet.sheet_type) {
                    // LibWeb sets the URL to a style sheet name for UA style sheets. DevTools would reject these
                    // invalid URLs.
                    (Some(name), StyleSheetType::UserAgent) => {
                        (Some(format!("resource://{name}")), Some(name), tab_url.as_str())
                    }
                    (Some(url), StyleSheetType::StyleElement) => (None, None, url),
                    (Some(url), _) => (Some(url.to_owned()), None, url),
                    (None, _) => (None, None, tab_url.as_str()),
                };
                json!({
                    "atRules": [],
                    "constructed": false,
                    "disabled": false,
                    "fileName": Value::Null,
                    "href": href,
                    "isNew": false,
                    "nodeHref": tab_url,
                    "resourceId": StyleSheetsActor::resource_id_for_index(actor.context().name(), index),
                    "ruleCount": style_sheet.rule_count,
                    "sourceMapBaseURL": source_map_base_url,
                    "sourceMapURL": "",
                    "styleSheetIndex": index,
                    "system": style_sheet.sheet_type == StyleSheetType::UserAgent,
                    "title": title,
                })
            })
            .collect();
        actor.set_style_sheets(style_sheets);
        self.context.emit(resources_available("stylesheet", sheets));
    }

    /// Tells the client of all sources that the page has.
    pub fn send_sources(self: &Rc<Self>) {
        let frame = Rc::downgrade(self);
        self.tab.retrieve_sources(move |sources| {
            let (Some(frame), Ok(sources)) = (frame.upgrade(), sources) else {
                return;
            };
            if let Some(thread) = frame.thread.upgrade() {
                let sources = thread.serialize_sources(&sources);
                frame.context.emit(resources_available("source", sources));
            }
        });
    }

    /// Tells the client of a source that the page got.
    pub fn send_source(&self, source: &SourceDescription) {
        if let Some(thread) = self.thread.upgrade() {
            let source = thread.serialize_source(source).into();
            self.context.emit(resources_available("source", vec![source]));
        }
    }

    /// Tells the client that the debugger paused or resumed.
    pub fn send_thread_state(self: &Rc<Self>, resource: Object) {
        self.context
            .emit(resources_available("thread-state", vec![resource.into()]));
        self.schedule_target_switch();
    }

    fn send_document_event(&self, name: &str, details: Value) {
        let mut event = json!({
            "resourceType": "document-event",
            "name": name,
            "time": UnixDateTime::now().milliseconds_since_epoch(),
            "isFrameSwitching": false,
        })
        .into_object();
        event.extend(details.into_object());
        self.context
            .emit(resources_available("document-event", vec![event.into()]));
    }

    // --- Console

    fn on_console_message(&self, output: ConsoleOutput) {
        let time_stamp = output.timestamp.milliseconds_since_epoch();
        match output.output {
            ConsoleOutputType::Log {
                level,
                arguments,
                log_type,
                location,
                stacktrace,
            } => {
                let level = match log_type {
                    ConsoleLogType::ConsoleApi => match level_name(level) {
                        Some(level) => level,
                        None => return,
                    },
                    ConsoleLogType::LogPoint => "logPoint",
                    ConsoleLogType::LogPointError => "logPointError",
                };
                let mut message = json!({ "level": level }).into_object();
                match location {
                    Some(location) => message.extend(self.serialize_location(&location)),
                    None => message.extend(evaluated_location()),
                }
                if let Some(stacktrace) = stacktrace {
                    message.insert("stacktrace".to_owned(), serialize_stacktrace(&stacktrace));
                }
                message.insert("timeStamp".to_owned(), time_stamp.into());
                // An object argument names the object by its ID, which needs an actor before the client can expand it.
                let arguments: Vec<Value> = match self.thread.upgrade() {
                    Some(thread) => arguments
                        .into_iter()
                        .map(|argument| thread.resolve_object_references(argument, DebuggerObjectScope::Console))
                        .collect(),
                    None => arguments,
                };
                message.insert("arguments".to_owned(), arguments.into());
                self.send_console_message(message);
            }
            ConsoleOutputType::Trace { label, stack } => {
                let arguments = if label.is_empty() { json!([]) } else { json!([label]) };
                let mut message = json!({
                    "level": "trace",
                    "timeStamp": time_stamp,
                    "arguments": arguments,
                    "stacktrace": serialize_stacktrace(&stack),
                })
                .into_object();
                message.extend(self.serialize_location(&stack.into_iter().next().unwrap_or_default()));
                self.send_console_message(message);
            }
            ConsoleOutputType::GroupEnd => {
                let mut message = json!({ "level": "groupEnd" }).into_object();
                message.extend(evaluated_location());
                message.insert("timeStamp".to_owned(), time_stamp.into());
                message.insert("arguments".to_owned(), json!([]));
                self.send_console_message(message);
            }
            ConsoleOutputType::Error {
                name,
                message,
                trace,
                inside_promise,
            } => self.send_page_error(&name, &message, &trace, inside_promise, time_stamp),
        }
    }

    fn send_console_message(&self, message: Object) {
        self.context
            .emit(resources_available("console-message", vec![message.into()]));
    }

    fn send_page_error(&self, name: &str, message: &str, trace: &[StackFrame], inside_promise: bool, time_stamp: i64) {
        let mut preview = json!({ "kind": "Error", "message": message, "name": name });
        if !trace.is_empty() {
            preview["stack"] = stack_text(trace).into();
        }

        let mut page_error = Object::new();
        let extension_location = trace.iter().find_map(|frame| {
            let file = frame.file.as_deref()?;
            Some((self.context.browser().extension_id_for_source(file)?, file, frame))
        });
        if let Some((id, file, frame)) = extension_location {
            page_error.extend(
                json!({
                    "addonId": id,
                    "sourceName": file,
                    "lineNumber": frame.line.unwrap_or_default(),
                    "columnNumber": frame.column.unwrap_or_default(),
                })
                .into_object(),
            );
        }
        page_error.extend(
            json!({
                "error": true,
                "exception": { "class": name, "isError": true, "preview": preview },
                "hasException": !trace.is_empty(),
                "isPromiseRejection": inside_promise,
                "timeStamp": time_stamp,
            })
            .into_object(),
        );
        self.context.emit(resources_available(
            "error-message",
            vec![json!({ "pageError": page_error })],
        ));
    }

    /// The members of a message that say where it comes from.
    fn serialize_location(&self, location: &StackFrame) -> Object {
        let mut members = Object::new();
        if let Some(file) = &location.file
            && let Some(id) = self.context.browser().extension_id_for_source(file)
        {
            members.insert("addonId".to_owned(), id.into());
        }
        members.extend(
            json!({
                "filename": location.file.as_deref().unwrap_or("unknown"),
                "lineNumber": location.line.unwrap_or_default(),
                "columnNumber": location.column.unwrap_or_default(),
            })
            .into_object(),
        );
        members
    }

    // --- Network

    fn on_network_event(&self, event: NetworkEvent) {
        match event {
            NetworkEvent::RequestStarted(request) => self.on_network_request_started(request),
            NetworkEvent::ResponseHeadersReceived(response) => {
                if let Some(network_event) = self.network_event(response.request_id) {
                    self.send_network_event_update(network_event.response_headers_received(response));
                }
            }
            NetworkEvent::ResponseBodyReceived(body) => {
                self.network_log
                    .borrow_mut()
                    .response_body_received(body.request_id, &body.data);
            }
            NetworkEvent::RequestFinished(data) => {
                if let Some(network_event) = self.network_event(data.request_id) {
                    self.send_network_event_update(network_event.request_finished(data));
                }
            }
        }
    }

    fn network_event(&self, request_id: u64) -> Option<Rc<NetworkEventActor>> {
        self.network_log.borrow().get(request_id)
    }

    fn on_network_request_started(&self, request: NetworkRequestData) {
        let network_event = NetworkEventActor::register(&self.context, &self.tab, request);
        self.network_log.borrow_mut().add(&network_event);
        let event = network_event.serialize_initial_event();
        self.context
            .emit(resources_available("network-event", vec![event.into()]));
    }

    fn send_network_event_update(&self, update: Object) {
        self.context
            .emit(resources_updated("network-event", vec![update.into()]));
    }

    // --- Navigation

    fn on_navigation_started(&self, url: &str) {
        self.finished_navigation.take();
        if let Some(thread) = self.thread.upgrade() {
            thread.resume(DebuggerResumeMode::Continue);
        }
        if let Some(inspector) = self.inspector.upgrade() {
            inspector.on_navigation_started();
        }
        self.network_log.borrow_mut().start_navigation();
        self.send_document_event("will-navigate", json!({ "newURI": url }));
    }

    fn on_navigation_finished(self: &Rc<Self>, url: String, title: String) {
        self.tab.navigate_to(url.clone(), title.clone());
        if let Some(inspector) = self.inspector.upgrade() {
            inspector.on_navigation_finished();
        }
        self.finished_navigation
            .replace(Some(FinishedNavigation { url, title }));
        self.schedule_target_switch();
    }

    fn is_paused(&self) -> bool {
        self.thread.upgrade().is_some_and(|thread| thread.is_paused())
    }

    /// Lets another target take the place of this one after a navigation. While the debugger is paused, the client
    /// still needs the frames of this one.
    fn schedule_target_switch(self: &Rc<Self>) {
        if self.finished_navigation.borrow().is_none() || self.is_paused() {
            return;
        }
        let frame = Rc::downgrade(self);
        self.context.defer(move || {
            let Some(frame) = frame.upgrade() else {
                return;
            };
            if frame.is_paused() {
                return;
            }
            let navigation = frame.finished_navigation.take();
            if let (Some(navigation), Some(watcher)) = (navigation, frame.watcher.upgrade()) {
                watcher.switch_frame_target(&frame, navigation);
            }
        });
    }
}

impl Actor for FrameActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, data, reply } = request;
        match kind.as_str() {
            "detach" => {
                drop(self.console_messages.take());
                self.tab.reset_selected_node();
                reply.done();
            }
            "reload" => {
                let bypass_cache = data.object("options").and_then(|options| options.bool("force"));
                self.tab.reload(bypass_cache.unwrap_or(false));
                reply.done();
            }
            "goBack" => {
                self.tab.traverse_the_history_by_delta(-1);
                reply.done();
            }
            "goForward" => {
                self.tab.traverse_the_history_by_delta(1);
                reply.done();
            }
            "listFrames" => {
                reply.send(json!({ "frames": self.serialize_frame_list() }));
                self.report_navigation();
            }
            // NB: These two are not of Firefox.
            "getSavedState" => {
                let (site, state) = self.tab.saved_site_state().unzip();
                reply.send(json!({ "site": site, "state": state }));
            }
            "setSavedState" => {
                let Some(site) = reply.required::<&str>(&data, "site") else {
                    return;
                };
                let Some(state) = reply.required::<&str>(&data, "state") else {
                    return;
                };
                match self.tab.save_site_state(site, state) {
                    Ok(()) => reply.done(),
                    Err(message) => reply.wrong_state(&message),
                }
            }
            // FIXME: Return dedicated, shared, and service worker targets once Ladybird exposes worker targets to
            //        DevTools.
            "listWorkers" => reply.send(json!({ "workers": [] })),
            _ => reply.unrecognized(&kind),
        }
    }

    fn closed(&self) {
        self.stop_listening();
    }
}

/// The level that the client knows a method of the console by, or nothing if it does not log by itself.
fn level_name(level: ConsoleLogLevel) -> Option<&'static str> {
    Some(match level {
        // The client prefixes an assertion's message with "Assertion failed", which the console has done already.
        ConsoleLogLevel::Assert | ConsoleLogLevel::Error => "error",
        // The client formats a count or a time itself, from fields the console doesn't send, so these go as the text
        // that the console formatted.
        ConsoleLogLevel::Count | ConsoleLogLevel::TimeEnd | ConsoleLogLevel::TimeLog | ConsoleLogLevel::Log => "log",
        // The console reports a reset only for a label that has no count, which the client shows as a warning.
        ConsoleLogLevel::CountReset | ConsoleLogLevel::Warn => "warn",
        ConsoleLogLevel::Debug => "debug",
        ConsoleLogLevel::Dir => "dir",
        ConsoleLogLevel::DirXml => "dirxml",
        ConsoleLogLevel::Group => "group",
        ConsoleLogLevel::GroupCollapsed => "groupCollapsed",
        ConsoleLogLevel::Info => "info",
        ConsoleLogLevel::Table => "table",
        // A trace arrives as `ConsoleOutputType::Trace` instead.
        ConsoleLogLevel::Trace => return None,
    })
}

/// Where a message comes from that has no location.
fn evaluated_location() -> Object {
    json!({ "filename": "<eval>", "lineNumber": 1, "columnNumber": 1 }).into_object()
}

fn serialize_stacktrace(stack: &[StackFrame]) -> Value {
    stack
        .iter()
        .map(|frame| {
            json!({
                "functionName": frame.function.as_deref().unwrap_or("<anonymous>"),
                "filename": frame.file.as_deref().unwrap_or("unknown"),
                "lineNumber": frame.line.unwrap_or_default(),
                "columnNumber": frame.column.unwrap_or_default(),
            })
        })
        .collect()
}

/// The stack in the form of `Error.prototype.stack` in Firefox.
fn stack_text(stack: &[StackFrame]) -> String {
    let mut text = String::new();
    for frame in stack {
        let _ = writeln!(
            text,
            "{}@{}:{}:{}",
            frame.function.as_deref().unwrap_or_default(),
            frame.file.as_deref().unwrap_or("unknown"),
            frame.line.unwrap_or_default(),
            frame.column.unwrap_or_default(),
        );
    }
    text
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
            Self::with_bench(bench)
        }

        /// The packets since the target became available are left for the test.
        fn with_bench(bench: TestBench) -> Self {
            let client = bench.open(Scope::AllTabs);
            let watcher = client.watcher_actor(TAB);
            client.send(&json!({ "to": watcher, "type": "watchTargets", "targetType": "frame" }));
            let packets = client.take_packets();
            let name = packets[1]["target"]["actor"].as_str().unwrap().to_owned();
            assert!(packets[3..].iter().all(|packet| packet["from"] == *name));
            bench.host.take_calls();
            Self { bench, client, name }
        }

        #[track_caller]
        fn request(&self, kind: &str) -> Value {
            self.client.request(json!({ "to": self.name, "type": kind }))
        }

        /// The only resource that the client hears of after the event.
        #[track_caller]
        fn resource(&self, topic: HostTopic, event: &Value, resource_type: &str) -> Value {
            self.bench.event(topic, event, &[]);
            self.only_resource("resources-available-array", resource_type)
        }

        #[track_caller]
        fn only_resource(&self, kind: &str, resource_type: &str) -> Value {
            let mut packets = self.client.take_packets();
            assert_eq!(packets.len(), 1, "not one packet: {packets:?}");
            let mut packet = packets.remove(0);
            assert_eq!(packet["type"], kind);
            assert_eq!(packet["from"], *self.name);
            assert_eq!(packet["array"].as_array().unwrap().len(), 1);
            assert_eq!(packet["array"][0][0], resource_type);
            assert_eq!(packet["array"][0][1].as_array().unwrap().len(), 1);
            packet["array"][0][1][0].take()
        }

        #[track_caller]
        fn console_message(&self, output: &Value) -> Value {
            let event = json!({ "timestamp": 5_000_000_000_i64, "output": output });
            self.resource(HostTopic::ConsoleMessages, &event, "console-message")
        }
    }

    fn log(level: &str, log_type: &str, location: &Value) -> Value {
        json!({ "type": "log", "level": level, "arguments": ["a"], "logType": log_type, "location": location })
    }

    #[test]
    fn console_messages_have_the_form_of_the_client() {
        let fixture = Fixture::new();
        let message = fixture.console_message(&log("countReset", "consoleAPI", &json!(null)));
        assert_eq!(
            message.to_string(),
            json!({
                "level": "warn",
                "filename": "<eval>",
                "lineNumber": 1,
                "columnNumber": 1,
                "timeStamp": 5000,
                "arguments": ["a"],
            })
            .to_string()
        );
        for (level, name) in [("assert", "error"), ("timeEnd", "log"), ("dirxml", "dirxml")] {
            let message = fixture.console_message(&log(level, "consoleAPI", &json!(null)));
            assert_eq!(message["level"], name);
        }

        let location = json!({ "file": "moz-extension://a/b.js", "line": 8 });
        let mut output = log("log", "logPoint", &location);
        output["stacktrace"] = json!([location, {}]);
        fixture
            .bench
            .host
            .set_call_result(HostCall::ExtensionIdForSource, Ok(json!("a@b")));
        assert_eq!(
            fixture.console_message(&output).to_string(),
            json!({
                "level": "logPoint",
                "addonId": "a@b",
                "filename": "moz-extension://a/b.js",
                "lineNumber": 8,
                "columnNumber": 0,
                "stacktrace": [
                    {
                        "functionName": "<anonymous>",
                        "filename": "moz-extension://a/b.js",
                        "lineNumber": 8,
                        "columnNumber": 0,
                    },
                    { "functionName": "<anonymous>", "filename": "unknown", "lineNumber": 0, "columnNumber": 0 },
                ],
                "timeStamp": 5000,
                "arguments": ["a"],
            })
            .to_string()
        );
    }

    #[test]
    fn traces_and_groups_have_the_form_of_the_client() {
        let fixture = Fixture::new();
        let frame = json!({ "function": "f", "file": "a.js", "line": 1, "column": 2 });
        let trace = json!({ "type": "trace", "label": "here", "stack": [frame] });
        assert_eq!(
            fixture.console_message(&trace).to_string(),
            json!({
                "level": "trace",
                "timeStamp": 5000,
                "arguments": ["here"],
                "stacktrace": [{ "functionName": "f", "filename": "a.js", "lineNumber": 1, "columnNumber": 2 }],
                "filename": "a.js",
                "lineNumber": 1,
                "columnNumber": 2,
            })
            .to_string()
        );
        let empty = fixture.console_message(&json!({ "type": "trace", "label": "", "stack": [] }));
        assert_eq!(empty["arguments"], json!([]));
        assert_eq!(empty["filename"], "unknown");
        assert_eq!(
            fixture.console_message(&json!({ "type": "groupEnd" })).to_string(),
            json!({
                "level": "groupEnd",
                "filename": "<eval>",
                "lineNumber": 1,
                "columnNumber": 1,
                "timeStamp": 5000,
                "arguments": [],
            })
            .to_string()
        );
        // The console tells of a trace apart, so that a log of it says nothing.
        let event = json!({ "timestamp": 0, "output": log("trace", "consoleAPI", &json!(null)) });
        fixture.bench.event(HostTopic::ConsoleMessages, &event, &[]);
        assert_eq!(fixture.client.take_packets(), Vec::<Value>::new());
    }

    #[test]
    fn errors_have_the_form_of_the_client() {
        let fixture = Fixture::new();
        let error = |trace: Value| {
            let output = json!({
                "type": "error", "name": "TypeError", "message": "no", "trace": trace, "insidePromise": true,
            });
            let event = json!({ "timestamp": 5_000_000_000_i64, "output": output });
            fixture
                .resource(HostTopic::ConsoleMessages, &event, "error-message")
                .to_string()
        };
        assert_eq!(
            error(json!([])),
            json!({
                "pageError": {
                    "error": true,
                    "exception": {
                        "class": "TypeError",
                        "isError": true,
                        "preview": { "kind": "Error", "message": "no", "name": "TypeError" },
                    },
                    "hasException": false,
                    "isPromiseRejection": true,
                    "timeStamp": 5000,
                },
            })
            .to_string()
        );
        fixture
            .bench
            .host
            .set_call_result(HostCall::ExtensionIdForSource, Ok(json!("a@b")));
        assert_eq!(
            error(json!([{}, { "function": "f", "file": "a.js", "line": 1, "column": 2 }])),
            json!({
                "pageError": {
                    "addonId": "a@b",
                    "sourceName": "a.js",
                    "lineNumber": 1,
                    "columnNumber": 2,
                    "error": true,
                    "exception": {
                        "class": "TypeError",
                        "isError": true,
                        "preview": {
                            "kind": "Error",
                            "message": "no",
                            "name": "TypeError",
                            "stack": "@unknown:0:0\nf@a.js:1:2\n",
                        },
                    },
                    "hasException": true,
                    "isPromiseRejection": true,
                    "timeStamp": 5000,
                },
            })
            .to_string()
        );
    }

    #[test]
    fn a_client_only_reaches_the_saved_state_of_the_page() {
        let fixture = Fixture::new();
        let host = &fixture.bench.host;
        host.set_call_result(HostCall::SavedSiteState, Ok(json!("saved")));
        let request = |members: Value| {
            let mut packet = members;
            packet["to"] = json!(fixture.name);
            fixture.client.request(packet)
        };
        let save = |site: &str| request(json!({ "type": "setSavedState", "site": site, "state": "new" }));
        host.take_calls();

        let saved = request(json!({ "type": "getSavedState" }));
        assert_eq!([&saved["site"], &saved["state"]], ["https://example.com", "saved"]);
        assert!(save("https://example.com").get("error").is_none());
        assert_eq!(save("https://other.example")["error"], error::WRONG_STATE);
        let site = json!({ "site": "https://example.com" });
        let new_state = json!({ "site": "https://example.com", "state": "new" });
        assert_eq!(
            host.take_calls(),
            [
                (HostCall::SavedSiteState, TAB, site),
                (HostCall::SaveSiteState, TAB, new_state)
            ]
        );

        for url in [
            "about:blank#a",
            "about:srcdoc",
            "data:text/html,a",
            "blob:https://example.com/a",
        ] {
            host.set_url(TAB, url);
            assert_eq!(request(json!({ "type": "getSavedState" }))["site"], Value::Null);
            for site in [url, "https://example.com"] {
                assert_eq!(save(site)["error"], error::WRONG_STATE);
            }
        }
        assert!(host.take_calls().is_empty());
    }

    #[test]
    fn requests_of_the_page_are_told_as_they_go_on() {
        let fixture = Fixture::new();
        let request = json!({
            "type": "requestStarted",
            "requestId": 7,
            "url": "https://example.com/a",
            "method": "GET",
            "startTime": 0,
            "requestHeaders": [],
            "initiatorType": "css",
            "referrerPolicy": "",
            "isNavigationRequest": false,
            "priority": "auto",
        });
        let event = fixture.resource(HostTopic::NetworkEvents, &request, "network-event");
        assert_eq!(event["resourceId"], 7);

        let response = |request_id: u64| {
            json!({
                "type": "responseHeadersReceived",
                "requestId": request_id,
                "statusCode": 404,
                "reasonPhrase": "Not Found",
                "responseHeaders": [{ "name": "content-type", "value": "text/css" }],
                "cacheState": "notCached",
            })
        };
        let updated = "resources-updated-array";
        fixture.bench.event(HostTopic::NetworkEvents, &response(7), &[]);
        assert_eq!(
            fixture.only_resource(updated, "network-event").to_string(),
            json!({
                "resourceId": 7,
                "resourceType": "network-event",
                "resourceUpdates": {
                    "status": "404",
                    "statusText": "Not Found",
                    "headersSize": 24,
                    "mimeType": "text/css",
                    "fromCache": false,
                    "httpVersion": "HTTP/1.1",
                    "remoteAddress": "",
                    "remotePort": 0,
                    "waitingTime": 0,
                    "responseHeadersAvailable": true,
                },
                "browsingContextID": TAB,
                "innerWindowId": 1,
            })
            .to_string()
        );
        let body = json!({ "type": "responseBodyReceived", "requestId": 7 });
        fixture.bench.event(HostTopic::NetworkEvents, &body, b"a {");
        fixture.bench.event(HostTopic::NetworkEvents, &body, b"}");
        let finished = json!({
            "type": "requestFinished",
            "requestId": 7,
            "bodySize": 4,
            "timingInfo": { "responseEndMicroseconds": 9_999 },
        });
        let mut finished = finished;
        let timing_info = json!(crate::host::network::RequestTimingInfo::default());
        for (name, value) in timing_info.as_object().unwrap() {
            if finished["timingInfo"].get(name).is_none() {
                finished["timingInfo"][name] = value.clone();
            }
        }
        fixture.bench.event(HostTopic::NetworkEvents, &finished, &[]);
        assert_eq!(
            fixture.only_resource(updated, "network-event")["resourceUpdates"].to_string(),
            json!({
                "contentSize": 4,
                "transferredSize": 4,
                "totalTime": 9,
                "responseContentAvailable": true,
                "eventTimingsAvailable": true,
            })
            .to_string()
        );
        let content = json!({ "to": event["actor"], "type": "getResponseContent" });
        assert_eq!(fixture.client.request(content)["content"]["text"], "a {}");

        // A request that started before the client watched.
        fixture.bench.event(HostTopic::NetworkEvents, &response(8), &[]);
        assert_eq!(fixture.client.take_packets(), Vec::<Value>::new());
    }

    #[test]
    fn style_sheets_are_told_once() {
        let bench = TestBench::new();
        let fixture = Fixture::with_bench(bench);
        let style_sheets = json!([
            { "type": "UserAgent", "url": "Default", "ruleCount": 3 },
            { "type": "LinkElement", "url": "https://example.com/a.css" },
            { "type": "StyleElement", "url": "https://example.com/b" },
            { "type": "StyleElement", "domElementUniqueId": 4 },
        ]);
        fixture
            .bench
            .complete(HostRequest::RetrieveStyleSheets, Ok(style_sheets));
        let packet = fixture.client.take_packets().remove(0);
        let sheets = &packet["array"][0][1];
        let resource_id = sheets[0]["resourceId"].as_str().unwrap();
        assert!(resource_id.ends_with("-stylesheet:0"));
        assert_eq!(
            sheets[0].to_string(),
            json!({
                "atRules": [],
                "constructed": false,
                "disabled": false,
                "fileName": null,
                "href": "resource://Default",
                "isNew": false,
                "nodeHref": "https://example.com/",
                "resourceId": resource_id,
                "ruleCount": 3,
                "sourceMapBaseURL": "https://example.com/",
                "sourceMapURL": "",
                "styleSheetIndex": 0,
                "system": true,
                "title": "Default",
            })
            .to_string()
        );
        let urls = |index: usize| [&sheets[index]["href"], &sheets[index]["sourceMapBaseURL"]];
        assert_eq!(urls(1), ["https://example.com/a.css", "https://example.com/a.css"]);
        assert_eq!(urls(2), [&json!(null), &json!("https://example.com/b")]);
        assert_eq!(urls(3), [&json!(null), &json!("https://example.com/")]);
    }

    #[test]
    fn requests_go_to_the_tab() {
        let fixture = Fixture::new();
        let done = json!({ "from": fixture.name });
        let reload = json!({ "to": fixture.name, "type": "reload", "options": { "force": true } });
        assert_eq!(fixture.client.request(reload), done);
        assert_eq!(fixture.request("reload"), done);
        assert_eq!(fixture.request("goBack"), done);
        assert_eq!(fixture.request("goForward"), done);
        assert_eq!(
            fixture.bench.host.take_calls(),
            [
                (HostCall::ReloadTab, TAB, json!({ "bypassCache": true })),
                (HostCall::ReloadTab, TAB, json!({ "bypassCache": false })),
                (HostCall::TraverseHistory, TAB, json!({ "delta": -1 })),
                (HostCall::TraverseHistory, TAB, json!({ "delta": 1 })),
            ]
        );
        assert_eq!(
            fixture.request("listFrames")["frames"],
            json!([{ "id": TAB, "title": "Example", "url": "https://example.com/" }])
        );
        assert_eq!(fixture.request("listWorkers")["workers"], json!([]));
        assert_eq!(fixture.request("nonsense")["error"], error::UNRECOGNIZED_PACKET_TYPE);

        assert_eq!(fixture.request("detach"), done);
        assert!(!fixture.bench.host.is_subscribed(HostTopic::ConsoleMessages));
        let calls = fixture.bench.host.take_calls();
        assert_eq!(
            calls.iter().map(|call| call.0).collect::<Vec<_>>(),
            [HostCall::ClearHighlightedDomNode, HostCall::ClearInspectedDomNode]
        );
    }
}
