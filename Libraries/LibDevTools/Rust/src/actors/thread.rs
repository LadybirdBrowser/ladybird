/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};

use libwebcommon_rust::json::Members;
use serde_json::{Value, json};

use super::debugger_frame::DebuggerFrameActor;
use super::object::ObjectActor;
use super::source::SourceActor;
use super::watcher::WatcherActor;
use crate::actor::{Actor, ActorContext};
use crate::host::InspectedTab;
use crate::host::debugger::{
    DebuggerObjectScope, DebuggerPause, DebuggerPauseReason, DebuggerProperty, DebuggerResumeMode, DebuggerValue,
};
use crate::host::sources::{SourceDescription, SourceIdentifier};
use crate::json::{Object, number};
use crate::reply::{IntoObject, Reply, Request, missing_parameter_packet};

const UNSUPPORTED: &str = "unsupported";

type ObjectActors = RefCell<HashMap<u64, Weak<ObjectActor>>>;

/// The script execution of the page: its sources, its debugger, and the objects that the client was told of.
pub struct ThreadActor {
    context: Rc<ActorContext>,
    tab: InspectedTab,
    watcher: Weak<WatcherActor>,
    sources: RefCell<HashMap<SourceIdentifier, Weak<SourceActor>>>,
    /// The frames of the pause, from the youngest one on.
    frames: RefCell<Vec<Weak<DebuggerFrameActor>>>,
    /// The objects that the page keeps until it goes on after the pause.
    paused_objects: ObjectActors,
    /// The objects that the page keeps for the console, until the client releases them or the page goes away.
    console_objects: ObjectActors,
    paused_source: Cell<Option<SourceIdentifier>>,
    is_paused: Cell<bool>,
    is_interrupt_requested: Cell<bool>,
}

impl ThreadActor {
    pub fn register(parent: &Rc<ActorContext>, tab: &InspectedTab, watcher: Weak<WatcherActor>) -> Rc<Self> {
        parent.register_child("thread", |context| Self {
            context,
            tab: tab.clone(),
            watcher,
            sources: RefCell::default(),
            frames: RefCell::default(),
            paused_objects: RefCell::default(),
            console_objects: RefCell::default(),
            paused_source: Cell::default(),
            is_paused: Cell::default(),
            is_interrupt_requested: Cell::default(),
        })
    }

    pub fn tab(&self) -> &InspectedTab {
        &self.tab
    }

    // --- Sources

    /// The form of the source, whose actor is made when it is needed.
    pub fn serialize_source(self: &Rc<Self>, source: &SourceDescription) -> Object {
        self.source_actor(source).serialize_source()
    }

    /// The forms of all sources of the page. The actors of other sources go away.
    pub fn serialize_sources(self: &Rc<Self>, sources: &[SourceDescription]) -> Vec<Value> {
        let current_sources: HashSet<_> = sources.iter().map(|source| source.id).collect();
        self.sources.borrow_mut().retain(|id, actor| {
            let is_current = current_sources.contains(id);
            if !is_current && let Some(actor) = actor.upgrade() {
                actor.context().unregister();
            }
            is_current
        });
        sources
            .iter()
            .map(|source| self.serialize_source(source).into())
            .collect()
    }

    fn source_actor(&self, source: &SourceDescription) -> Rc<SourceActor> {
        let actor = self.sources.borrow().get(&source.id).and_then(Weak::upgrade);
        actor.unwrap_or_else(|| {
            let actor = SourceActor::register(&self.context, &self.tab, self.watcher.clone(), source.clone());
            self.sources.borrow_mut().insert(source.id, Rc::downgrade(&actor));
            actor
        })
    }

    // --- Values

    /// The value as the client shows it, which is a grip with an actor for an object.
    pub fn serialize_debugger_value(self: &Rc<Self>, value: &DebuggerValue, scope: DebuggerObjectScope) -> Value {
        match value {
            DebuggerValue::Undefined => json!({ "type": "undefined" }),
            DebuggerValue::Null => json!({ "type": "null" }),
            DebuggerValue::Uninitialized => json!({ "type": "null", "uninitialized": true }),
            DebuggerValue::Boolean(value) => json!(value),
            DebuggerValue::Number(value) if value.is_nan() => json!({ "type": "NaN" }),
            DebuggerValue::Number(f64::INFINITY) => json!({ "type": "Infinity" }),
            DebuggerValue::Number(f64::NEG_INFINITY) => json!({ "type": "-Infinity" }),
            DebuggerValue::Number(value) if *value == 0.0 && value.is_sign_negative() => json!({ "type": "-0" }),
            DebuggerValue::Number(value) => number(*value),
            DebuggerValue::String(value) => json!(value),
            DebuggerValue::BigInt(digits) => json!({ "type": "BigInt", "text": digits }),
            DebuggerValue::Object(object) => {
                let mut grip = self.object_actor(object.object_id, &object.object_class, scope).grip();
                if let Value::Object(fields) = &object.grip_fields {
                    self.add_grip_fields(&mut grip, fields.clone(), scope);
                }
                grip.into()
            }
        }
    }

    pub fn serialize_property(self: &Rc<Self>, property: &DebuggerProperty, scope: DebuggerObjectScope) -> Object {
        let mut descriptor = Object::new();
        descriptor.insert("configurable".to_owned(), property.configurable.into());
        descriptor.insert("enumerable".to_owned(), property.enumerable.into());
        if let Some(value) = &property.value {
            descriptor.insert("writable".to_owned(), property.writable.into());
            descriptor.insert("value".to_owned(), self.serialize_debugger_value(value, scope));
            return descriptor;
        }
        if let Some(getter) = &property.getter {
            descriptor.insert("get".to_owned(), self.serialize_debugger_value(getter, scope));
        }
        if let Some(setter) = &property.setter {
            descriptor.insert("set".to_owned(), self.serialize_debugger_value(setter, scope));
        }
        descriptor
    }

    /// The JSON with an "actor" in place of each "objectId".
    pub fn resolve_object_references(self: &Rc<Self>, value: Value, scope: DebuggerObjectScope) -> Value {
        match value {
            Value::Array(items) => items
                .into_iter()
                .map(|item| self.resolve_object_references(item, scope))
                .collect(),
            Value::Object(object) => {
                let mut resolved = Object::new();
                if let Some(object_id) = object.integer("objectId") {
                    let class_name = object.string("class").unwrap_or_default();
                    resolved = self.object_actor(object_id, class_name, scope).grip();
                }
                self.add_grip_fields(&mut resolved, object, scope);
                resolved.into()
            }
            _ => value,
        }
    }

    fn add_grip_fields(self: &Rc<Self>, grip: &mut Object, fields: Object, scope: DebuggerObjectScope) {
        let is_object_grip = grip.contains_key("actor");
        for (name, field) in fields {
            // NB: The page does not get to say which actor the client sends its requests to.
            if is_object_grip && matches!(name.as_str(), "objectId" | "class" | "actor") {
                continue;
            }
            let mut field = self.resolve_object_references(field, scope);
            // The client needs to know the browsing context to find the node. A property of the page's object may have
            // the same name, but its descriptor has no ID.
            if name == "contentDomReference"
                && let Value::Object(reference) = &mut field
                && reference.contains_key("id")
            {
                reference.insert("browsingContextId".to_owned(), self.tab.id().into());
            }
            grip.insert(name, field);
        }
    }

    fn objects(&self, scope: DebuggerObjectScope) -> &ObjectActors {
        match scope {
            DebuggerObjectScope::Pause => &self.paused_objects,
            DebuggerObjectScope::Console => &self.console_objects,
        }
    }

    fn object_actor(self: &Rc<Self>, object_id: u64, class_name: &str, scope: DebuggerObjectScope) -> Rc<ObjectActor> {
        let actor = self.objects(scope).borrow().get(&object_id).and_then(Weak::upgrade);
        actor.unwrap_or_else(|| {
            let actor = ObjectActor::register(&self.context, Rc::downgrade(self), object_id, class_name, scope);
            self.objects(scope)
                .borrow_mut()
                .insert(object_id, Rc::downgrade(&actor));
            actor
        })
    }

    /// Whether the client may still ask about the object. Its actor stays in the registry for a while after that.
    pub fn holds_object(&self, object: &ObjectActor) -> bool {
        self.objects(object.scope())
            .borrow()
            .get(&object.object_id())
            .is_some_and(|held_object| std::ptr::eq(held_object.as_ptr(), object))
    }

    pub fn release_object(&self, object: &ObjectActor) {
        if self.holds_object(object) {
            self.objects(object.scope()).borrow_mut().remove(&object.object_id());
        }
        object.context().unregister();
    }

    // --- Pauses

    pub fn is_paused(&self) -> bool {
        self.is_paused.get()
    }

    pub fn is_paused_in_source(&self, source: SourceIdentifier) -> bool {
        self.paused_source.get() == Some(source)
    }

    fn frames(&self) -> Vec<Rc<DebuggerFrameActor>> {
        self.frames.borrow().iter().filter_map(Weak::upgrade).collect()
    }

    /// The ID that the host knows the paused frame by.
    pub fn frame_id_for_actor(&self, actor: &str) -> Option<u64> {
        self.frames()
            .iter()
            .find(|frame| frame.context().name() == actor)
            .map(|frame| frame.frame_id())
    }

    /// Whether the frame is of this pause. Its actor stays in the registry for a while after that.
    pub fn holds_frame(&self, frame: &DebuggerFrameActor) -> bool {
        self.frames
            .borrow()
            .iter()
            .any(|held_frame| std::ptr::eq(held_frame.as_ptr(), frame))
    }

    pub fn did_pause(self: &Rc<Self>, pause: DebuggerPause) {
        let was_interrupted = self.is_interrupt_requested.take();
        self.forget_pause();

        let DebuggerPause {
            reason,
            reason_message,
            exception,
            frames,
        } = pause;
        let Some(source) = frames.first().map(|frame| frame.location.source.id) else {
            self.tab.resume_debugger(DebuggerResumeMode::Continue);
            self.did_resume();
            return;
        };

        let oldest_index = frames.len() - 1;
        let frames: Vec<_> = frames
            .into_iter()
            .enumerate()
            .map(|(index, frame)| {
                let source = self.source_actor(&frame.location.source);
                DebuggerFrameActor::register(
                    &self.context,
                    Rc::downgrade(self),
                    frame,
                    source.context().name(),
                    index == oldest_index,
                )
            })
            .collect();
        self.frames.replace(frames.iter().map(Rc::downgrade).collect());
        self.paused_source.set(Some(source));

        let mut why = json!({ "type": pause_reason_name(reason) }).into_object();
        if reason == DebuggerPauseReason::Entry && was_interrupted {
            why.insert("onNext".to_owned(), true.into());
        }
        if let Some(message) = reason_message {
            why.insert("message".to_owned(), message.into());
        }
        if let Some(exception) = exception {
            let exception = self.serialize_debugger_value(&exception, DebuggerObjectScope::Pause);
            why.insert("exception".to_owned(), exception);
        }

        self.is_paused.set(true);
        self.send_state(json!({
            "state": "paused",
            "why": why,
            "frame": frames.first().map(|frame| frame.serialize_frame()),
        }));
    }

    pub fn did_resume(&self) {
        if !self.is_paused.replace(false) {
            return;
        }
        self.forget_pause();
        self.send_state(json!({ "state": "resumed" }));
    }

    pub fn resume(&self, mode: DebuggerResumeMode) {
        if self.is_paused() {
            self.tab.resume_debugger(mode);
            self.did_resume();
        }
    }

    fn forget_pause(&self) {
        self.paused_source.set(None);
        for frame in self.frames.take().iter().filter_map(Weak::upgrade) {
            frame.context().unregister();
        }
        for object in self.paused_objects.take().values().filter_map(Weak::upgrade) {
            object.context().unregister();
        }
    }

    fn send_state(&self, state: Value) {
        if let Some(watcher) = self.watcher.upgrade() {
            watcher.send_thread_state_available_message(state.into_object());
        }
    }

    // --- Requests

    fn handle_resume(&self, data: &Object, reply: Reply) {
        if !self.is_paused() {
            reply.wrong_state("Cannot resume while the thread is running");
            return;
        }

        let mut mode = DebuggerResumeMode::Continue;
        if let Some(resume_limit) = data.object("resumeLimit") {
            mode = match resume_limit.string("type") {
                Some("step") => DebuggerResumeMode::StepInto,
                Some("next" | "break") => DebuggerResumeMode::StepOver,
                Some("finish") => DebuggerResumeMode::StepOut,
                Some(_) => {
                    reply.fail("badParameterType", "Unknown resumeLimit type");
                    return;
                }
                None => {
                    reply.send(missing_parameter_packet("resumeLimit.type"));
                    return;
                }
            };
        }

        if let Some(frame_actor) = data.string("frameActorID") {
            let frames = self.frames();
            let index = frames.iter().position(|frame| frame.context().name() == frame_actor);
            match index {
                Some(0) => {}
                Some(_) => {
                    reply.fail(UNSUPPORTED, "Stepping from a non-youngest frame is not supported");
                    return;
                }
                None => {
                    reply.unknown_actor(frame_actor);
                    return;
                }
            }
        }

        self.resume(mode);
        reply.done();
    }

    fn handle_interrupt(&self, data: &Object, reply: Reply) {
        let Some(when) = reply.required::<&str>(data, "when") else {
            return;
        };
        if when != "onNext" {
            reply.fail(
                UNSUPPORTED,
                "Only interrupting on the next bytecode execution is supported",
            );
            return;
        }
        if self.is_paused() {
            reply.wrong_state("Cannot interrupt while the thread is paused");
            return;
        }
        self.is_interrupt_requested.set(true);
        self.tab.interrupt_debugger();
        reply.done();
    }

    fn handle_frames(&self, data: &Object, reply: Reply) {
        if !self.is_paused() {
            reply.wrong_state("Stack frames are only available while the thread is paused");
            return;
        }
        let frames: Vec<_> = self
            .frames()
            .iter()
            .skip(data.integer("start").unwrap_or(0))
            .take(data.integer("count").unwrap_or(usize::MAX))
            .map(|frame| frame.serialize_frame())
            .collect();
        reply.send(json!({ "frames": frames }));
    }
}

fn pause_reason_name(reason: DebuggerPauseReason) -> &'static str {
    match reason {
        DebuggerPauseReason::Breakpoint => "breakpoint",
        DebuggerPauseReason::BreakpointConditionThrown => "breakpointConditionThrown",
        DebuggerPauseReason::DebuggerStatement => "debuggerStatement",
        DebuggerPauseReason::Entry => "interrupted",
        DebuggerPauseReason::Exception => "exception",
        DebuggerPauseReason::ResumeLimit => "resumeLimit",
    }
}

impl Actor for ThreadActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, data, reply } = request;
        match kind.as_str() {
            "attach" => {
                if let Some(watcher) = self.watcher.upgrade() {
                    watcher.start_watching_thread_state_resources();
                }
                reply.done();
            }
            "resume" => self.handle_resume(&data, reply),
            "interrupt" => self.handle_interrupt(&data, reply),
            "frames" => self.handle_frames(&data, reply),
            "sources" => {
                let tab = self.tab.clone();
                tab.retrieve_sources(
                    reply.with(move |sources: Vec<_>| json!({ "sources": self.serialize_sources(&sources) })),
                );
            }
            "reconfigure" | "skipBreakpoints" => reply.done(),
            "getAvailableEventBreakpoints" => reply.send(json!({ "value": [] })),
            _ => reply.unrecognized(&kind),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actors::console::ConsoleActor;
    use crate::fake_host::{TAB, TestBench, TestClient};
    use crate::host::{HostCall, HostRequest, HostTopic};
    use crate::reply::error;
    use crate::scope::Scope;

    fn source(script_id: u64) -> Value {
        json!({
            "id": { "documentId": 1, "scriptId": script_id },
            "url": null,
            "displayUrl": "https://example.com/",
            "introductionType": "scriptElement",
            "contentType": "text/javascript",
            "isInlineSource": true,
            "sourceStartLine": 1,
            "sourceStartColumn": 0,
            "sourceLength": 9,
        })
    }

    fn object(object_id: u64) -> Value {
        json!({
            "type": "object",
            "value": { "objectId": object_id, "objectClass": "Window", "gripFields": null },
        })
    }

    fn pause(reason: &str, frame_ids: &[u64]) -> DebuggerPause {
        let frames: Vec<_> = frame_ids
            .iter()
            .map(|id| {
                json!({
                    "id": id,
                    "displayName": "run",
                    "location": { "source": source(2), "line": 4, "column": 2 },
                    "thisValue": object(20),
                    "arguments": [{ "type": "number", "value": 1 }],
                })
            })
            .collect();
        let pause = json!({ "reason": reason, "reasonMessage": null, "exception": object(21), "frames": frames });
        serde_json::from_value(pause).unwrap()
    }

    fn open(bench: &TestBench) -> (TestClient, Rc<ThreadActor>) {
        let client = bench.open(Scope::AllTabs);
        let thread = ThreadActor::register(&client.context(), &client.inspected_tab(TAB), Weak::new());
        bench.host.take_calls();
        (client, thread)
    }

    fn request(client: &TestClient, actor: &str, packet: Value) -> Value {
        let mut packet = packet;
        packet["to"] = actor.into();
        client.request(packet)
    }

    fn name_of(value: &Value) -> &str {
        value["actor"].as_str().expect("there is an actor")
    }

    #[test]
    fn values() {
        let bench = TestBench::new();
        let (client, thread) = open(&bench);
        let serialize = |value| thread.serialize_debugger_value(&value, DebuggerObjectScope::Console);
        assert_eq!(serialize(DebuggerValue::Undefined), json!({ "type": "undefined" }));
        assert_eq!(serialize(DebuggerValue::Null), json!({ "type": "null" }));
        assert_eq!(
            serialize(DebuggerValue::Uninitialized),
            json!({ "type": "null", "uninitialized": true })
        );
        assert_eq!(serialize(DebuggerValue::Boolean(true)), json!(true));
        assert_eq!(serialize(DebuggerValue::String("a".to_owned())), json!("a"));
        assert_eq!(
            serialize(DebuggerValue::BigInt("12".to_owned())),
            json!({ "type": "BigInt", "text": "12" })
        );
        for (number, expected) in [
            (42.0, json!(42)),
            (0.0, json!(0)),
            (0.5, json!(0.5)),
            (-0.0, json!({ "type": "-0" })),
            (f64::NAN, json!({ "type": "NaN" })),
            (f64::INFINITY, json!({ "type": "Infinity" })),
            (f64::NEG_INFINITY, json!({ "type": "-Infinity" })),
        ] {
            assert_eq!(serialize(DebuggerValue::Number(number)), expected);
        }
        let value = serde_json::from_value(object(3)).unwrap();
        let grip = thread.serialize_debugger_value(&value, DebuggerObjectScope::Pause);
        assert_eq!(
            grip.to_string(),
            format!(
                r#"{{"type":"object","actor":"{}","class":"Window","extensible":true,"frozen":false,"sealed":false}}"#,
                name_of(&grip)
            )
        );
        // The two scopes count their objects apart.
        assert_ne!(name_of(&serialize(value.clone())), name_of(&grip));
        assert_eq!(name_of(&serialize(value.clone())), name_of(&serialize(value)));
        drop(client);
    }

    #[test]
    fn references_become_actors() {
        let bench = TestBench::new();
        let (client, thread) = open(&bench);
        let node = json!({
            "contentDomReference": { "id": 5 },
            "type": "object",
            "objectId": 8,
            "class": "HTMLDivElement",
            "actor": "root",
        });
        let preview = json!({
            "kind": "Object",
            "items": [node, 1, null],
            "ownProperties": { "contentDomReference": { "value": 1 }, "objectId": { "value": 2 }, "actor": "x" },
        });
        let resolved = thread.resolve_object_references(
            json!([{ "objectId": 7, "class": "Object", "preview": preview }, "text"]),
            DebuggerObjectScope::Console,
        );
        let [outer, text] = resolved.as_array().unwrap().as_slice() else {
            panic!("not two values: {resolved}");
        };
        assert_eq!(text, "text");
        assert!(outer.get("objectId").is_none());
        assert_eq!(outer["class"], "Object");
        let node = &outer["preview"]["items"][0];
        assert!(client.context().actor::<ObjectActor>(name_of(node)).is_some());
        assert_eq!(
            node["contentDomReference"],
            json!({ "id": 5, "browsingContextId": TAB })
        );
        assert_eq!(
            outer["preview"]["ownProperties"],
            json!({ "contentDomReference": { "value": 1 }, "objectId": { "value": 2 }, "actor": "x" })
        );

        // No number in the JSON of a page is more than a wrong ID.
        let resolved = thread.resolve_object_references(json!({ "objectId": -1 }), DebuggerObjectScope::Console);
        assert_eq!(resolved, json!({ "objectId": -1 }));
    }

    #[test]
    fn sources_come_and_go() {
        let bench = TestBench::new();
        let (client, thread) = open(&bench);
        let name = thread.context().name();
        let sources = |answer: Value| {
            bench.host.set_answer(HostRequest::RetrieveSources, Ok(answer));
            let reply = request(&client, name, json!({ "type": "sources" }));
            let sources = reply["sources"].as_array().unwrap();
            sources
                .iter()
                .map(|source| name_of(source).to_owned())
                .collect::<Vec<_>>()
        };
        let first = sources(json!([source(1), source(2)]));
        assert_eq!(sources(json!([source(2)])), first[1..]);
        bench.pump();
        assert_eq!(client.context().actors::<SourceActor>().len(), 1);
        assert_ne!(sources(json!([source(1)])), first[..1]);
        bench.host.set_answer(HostRequest::RetrieveSources, Err("Failed"));
        assert_eq!(
            request(&client, name, json!({ "type": "sources" }))["error"],
            error::UNKNOWN_ERROR
        );
    }

    #[test]
    fn pausing_and_resuming() {
        let bench = TestBench::new();
        let (client, thread) = open(&bench);
        let name = thread.context().name();
        let request = |packet| request(&client, name, packet);
        assert_eq!(request(json!({ "type": "resume" }))["error"], error::WRONG_STATE);
        assert_eq!(request(json!({ "type": "frames" }))["error"], error::WRONG_STATE);
        assert_eq!(
            request(json!({ "type": "interrupt" }))["error"],
            error::MISSING_PARAMETER
        );
        assert_eq!(
            request(json!({ "type": "interrupt", "when": "now" }))["error"],
            UNSUPPORTED
        );
        let interrupt = json!({ "type": "interrupt", "when": "onNext" });
        assert_eq!(request(interrupt.clone()), json!({ "from": name }));
        assert_eq!(bench.host.take_calls(), [(HostCall::InterruptDebugger, TAB, json!({}))]);

        thread.did_pause(pause("entry", &[1, 2]));
        assert!(thread.is_paused_in_source(SourceIdentifier {
            document_id: 1,
            script_id: 2
        }));
        assert_eq!(request(interrupt)["error"], error::WRONG_STATE);
        let frames = request(json!({ "type": "frames" }))["frames"].clone();
        let youngest = &frames[0];
        assert_eq!(
            youngest.to_string(),
            format!(
                concat!(
                    r#"{{"actor":"{}","type":"call","state":"on-stack","displayName":"run","this":{},"arguments":[1],"#,
                    r#""where":{{"actor":"{}","line":4,"column":2}},"oldest":false}}"#
                ),
                name_of(youngest),
                youngest["this"],
                name_of(&youngest["where"])
            )
        );
        assert_eq!(frames[1]["oldest"], true);
        assert_eq!(thread.frame_id_for_actor(name_of(&frames[1])), Some(2));
        for (start, count, expected) in [(0, 0, 0), (1, 5, 1), (9, 1, 0), (0, 1, 1)] {
            let reply = request(json!({ "type": "frames", "start": start, "count": count }));
            assert_eq!(reply["frames"].as_array().unwrap().len(), expected);
        }

        let resume = |limit: &str, frame: &Value| {
            let packet = json!({ "type": "resume", "resumeLimit": { "type": limit }, "frameActorID": frame });
            request(packet)
        };
        assert_eq!(resume("next", &frames[1]["actor"])["error"], UNSUPPORTED);
        assert_eq!(resume("next", &json!("gone"))["error"], error::UNKNOWN_ACTOR);
        assert_eq!(resume("jump", &Value::Null)["error"], "badParameterType");
        assert_eq!(
            request(json!({ "type": "resume", "resumeLimit": {} }))["message"],
            "Missing parameter: 'resumeLimit.type'"
        );
        assert_eq!(bench.host.take_calls(), []);
        assert_eq!(resume("next", &youngest["actor"]), json!({ "from": name }));
        for limit in ["step", "finish", "break"] {
            thread.did_pause(pause("resumeLimit", &[1]));
            resume(limit, &Value::Null);
        }
        thread.did_pause(pause("resumeLimit", &[1]));
        request(json!({ "type": "resume" }));
        let modes: Vec<_> = bench
            .host
            .take_calls()
            .into_iter()
            .map(|call| call.2["mode"].clone())
            .collect();
        assert_eq!(modes, ["stepOver", "stepInto", "stepOut", "stepOver", "continue"]);
        assert!(!thread.is_paused());
        bench.pump();
        assert_eq!(client.context().actors::<DebuggerFrameActor>().len(), 0);
        assert_eq!(client.context().actors::<ObjectActor>().len(), 0);
    }

    #[test]
    fn a_pause_without_frames_goes_on() {
        let bench = TestBench::new();
        let (_client, thread) = open(&bench);
        thread.did_pause(pause("breakpoint", &[1]));
        assert!(thread.is_paused());
        thread.did_pause(pause("breakpoint", &[]));
        assert!(!thread.is_paused());
        assert_eq!(
            bench.host.take_calls(),
            [(HostCall::ResumeDebugger, TAB, json!({ "mode": "continue" }))]
        );
    }

    #[test]
    fn environments_are_nested() {
        let bench = TestBench::new();
        let (client, thread) = open(&bench);
        thread.did_pause(pause("breakpoint", &[1]));
        let frames = request(&client, thread.context().name(), json!({ "type": "frames" }))["frames"].clone();
        let frame = name_of(&frames[0]);
        let get_environment = || request(&client, frame, json!({ "type": "getEnvironment" }));
        let binding = json!({ "name": "count", "value": { "type": "number", "value": 42 }, "writable": true });
        let global = json!({
            "id": 1,
            "type": "object",
            "parentId": null,
            "functionName": null,
            "object": object(10),
            "bindings": [],
        });
        // Nothing stops a page from giving two environments the same ID.
        let function = json!({
            "id": 1,
            "type": "function",
            "parentId": 1,
            "functionName": "run",
            "object": null,
            "bindings": [binding],
        });
        bench
            .host
            .set_answer(HostRequest::RetrieveDebuggerEnvironments, Ok(json!([function, global])));
        let environment = get_environment();
        let parent = &environment["parent"];
        assert_eq!(
            environment.to_string(),
            json!({
                "type": "function",
                "function": { "displayName": "run" },
                "bindings": {
                    "arguments": [],
                    "variables": {
                        "count": { "value": 42, "configurable": false, "enumerable": true, "writable": true },
                    },
                },
                "parent": {
                    "type": "object",
                    "object": parent["object"],
                    "bindings": { "arguments": [], "variables": {} },
                    "actor": name_of(parent),
                },
                "actor": name_of(&environment),
                "from": frame,
            })
            .to_string()
        );
        assert_eq!(parent["object"]["class"], "Window");

        bench.host.set_answer(
            HostRequest::RetrieveDebuggerEnvironments,
            Ok(Value::Array(vec![global; 100_000])),
        );
        client.send(&json!({ "to": frame, "type": "getEnvironment" }));
        assert_eq!(client.take_packets().len(), 1);

        for answer in [Ok(json!([])), Err("Gone")] {
            bench.host.set_answer(HostRequest::RetrieveDebuggerEnvironments, answer);
            assert_eq!(get_environment()["error"], error::WRONG_STATE);
        }
    }

    #[test]
    fn what_belongs_to_a_pause_ends_with_it() {
        let bench = TestBench::new();
        let (client, thread) = open(&bench);
        let console = ConsoleActor::register(&client.context(), thread.tab(), Rc::downgrade(&thread));
        thread.did_pause(pause("breakpoint", &[1]));
        let frames = request(&client, thread.context().name(), json!({ "type": "frames" }))["frames"].clone();
        let frame = name_of(&frames[0]);
        let object = name_of(&frames[0]["this"]);
        client.send(&json!({ "to": frame, "type": "getEnvironment" }));
        client.send(&json!({ "to": object, "type": "enumProperties" }));
        let evaluate = json!({
            "to": console.context().name(),
            "type": "evaluateJSAsync",
            "text": "x",
            "frameActor": frame,
        });
        client.request(evaluate);
        assert_eq!(bench.host.take_requests().last().unwrap().2["frameId"], 1);

        thread.did_pause(pause("breakpoint", &[1]));
        // The old actors are still in the registry, but have nothing to ask the host about.
        for (request, answer) in [
            (HostRequest::RetrieveDebuggerEnvironments, json!([])),
            (
                HostRequest::RetrieveDebuggerObjectProperties,
                json!({ "prototype": null, "properties": [] }),
            ),
        ] {
            bench.complete(request, Ok(answer));
        }
        let errors: Vec<_> = client
            .take_packets()
            .iter()
            .map(|packet| packet["error"].clone())
            .collect();
        assert_eq!(errors, [error::UNKNOWN_ACTOR; 2]);
        bench.complete(
            HostRequest::EvaluateJavaScriptInDebuggerFrame,
            Ok(json!({ "value": { "type": "undefined" }, "isThrow": false, "exceptionMessage": null })),
        );
        let packets = client.take_packets();
        assert_eq!(packets.len(), 1);
        assert_eq!(packets[0]["hasException"], true);
        assert!(client.context().actor::<DebuggerFrameActor>(frame).is_none());
        assert!(client.context().actor::<ObjectActor>(object).is_none());
    }

    #[test]
    fn the_client_hears_of_pauses() {
        let bench = TestBench::new();
        let client = bench.open(Scope::AllTabs);
        let watcher = client.watcher_actor(TAB);
        client.send(&json!({ "to": watcher, "type": "watchTargets", "targetType": "frame" }));
        let packets = client.take_packets();
        let target = packets
            .iter()
            .find(|packet| packet["type"] == "target-available-form")
            .map(|packet| &packet["target"])
            .expect("there is a target");
        let thread = target["threadActor"].as_str().unwrap();
        client.send(&json!({ "to": thread, "type": "attach" }));
        client.take_packets();

        let tell = |event: Value| {
            bench.event(HostTopic::Debugger, &event, &[]);
            let packets = client.take_packets();
            assert_eq!(packets.len(), 1);
            assert_eq!(packets[0]["from"], target["actor"]);
            let [name, resources] = packets[0]["array"][0].as_array().unwrap().as_slice() else {
                panic!("not a resource: {packets:?}");
            };
            assert_eq!(name, "thread-state");
            resources[0].clone()
        };
        request(&client, thread, json!({ "type": "interrupt", "when": "onNext" }));
        let state = tell(json!({ "type": "paused", "pause": pause("entry", &[1]) }));
        let exception = &state["why"]["exception"];
        assert_eq!(
            state.to_string(),
            json!({
                "state": "paused",
                "why": { "type": "interrupted", "onNext": true, "exception": exception },
                "frame": request(&client, thread, json!({ "type": "frames" }))["frames"][0],
            })
            .to_string()
        );
        assert_eq!(exception["class"], "Window");

        let mut exception_pause = json!(pause("exception", &[2]));
        exception_pause["reasonMessage"] = "a is not defined".into();
        let state = tell(json!({ "type": "paused", "pause": exception_pause }));
        assert_eq!(state["why"]["type"], "exception");
        assert_eq!(state["why"]["message"], "a is not defined");
        assert!(state["why"].get("onNext").is_none());
        assert_eq!(tell(json!({ "type": "resumed" })), json!({ "state": "resumed" }));
    }
}
