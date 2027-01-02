/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};

use ak::time::UnixDateTime;
use libwebcommon_rust::json::Members;
use serde_json::{Value, json};

use super::thread::ThreadActor;
use crate::actor::{Actor, ActorContext};
use crate::host::console::ConsoleInputCompletion;
use crate::host::debugger::{DebuggerEvaluationResult, DebuggerObjectScope};
use crate::host::{InspectedTab, NodeId};
use crate::json::Object;
use crate::reply::{Reply, Request};

/// <https://dom.spec.whatwg.org/#dom-node-element_node>
const ELEMENT_NODE: u16 = 1;

const FRAME_IS_GONE: &str = "Unable to locate paused frame";
const TARGET_IS_GONE: &str = "The console target went away";

/// Runs what the user types into the console. What the page logs comes from the frame actor.
pub struct ConsoleActor {
    context: Rc<ActorContext>,
    tab: InspectedTab,
    thread: Weak<ThreadActor>,
    next_evaluation_id: Cell<u64>,
    /// The input of the evaluations that have no result yet.
    pending_evaluations: RefCell<BTreeMap<u64, String>>,
}

enum Outcome {
    Returned(Value),
    Threw { exception: Value, message: Option<String> },
}

impl Outcome {
    /// The input did not run.
    fn failed(message: &str) -> Self {
        Self::Threw {
            exception: message.into(),
            message: Some(message.to_owned()),
        }
    }

    fn new(thread: &Rc<ThreadActor>, evaluation: &DebuggerEvaluationResult, scope: DebuggerObjectScope) -> Self {
        let value = thread.serialize_debugger_value(&evaluation.value, scope);
        if evaluation.is_throw {
            Self::Threw {
                exception: value,
                message: evaluation.exception_message.clone(),
            }
        } else {
            Self::Returned(value)
        }
    }
}

impl ConsoleActor {
    pub fn register(parent: &Rc<ActorContext>, tab: &InspectedTab, thread: Weak<ThreadActor>) -> Rc<Self> {
        parent.register_child("console", |context| Self {
            context,
            tab: tab.clone(),
            thread,
            next_evaluation_id: Cell::default(),
            pending_evaluations: RefCell::default(),
        })
    }

    /// Shows the node in the inspector of the client, as the user asked for from the page.
    ///
    /// The client resolves the contentDomReference to a node actor through the walker's
    /// getNodeActorFromContentDomReference request.
    pub fn inspect_element(&self, node: NodeId) {
        self.context.emit(json!({
            "type": "inspectObject",
            "objectActor": {
                "type": "object",
                "preview": { "kind": "DOMNode", "nodeType": ELEMENT_NODE },
                "contentDomReference": { "browsingContextId": self.tab.id(), "id": node },
            },
            "inspectFromAnnotation": "browser-context-menu",
        }));
    }

    fn result_id(&self, evaluation: u64) -> String {
        format!("{}-{evaluation}", self.context.name())
    }

    fn finish_evaluation(&self, evaluation: u64, outcome: Outcome) {
        let Some(input) = self.pending_evaluations.borrow_mut().remove(&evaluation) else {
            return;
        };
        let has_exception = matches!(outcome, Outcome::Threw { .. });
        let (value, exception, message) = match outcome {
            Outcome::Returned(value) => (value, Value::Null, None),
            Outcome::Threw { exception, message } => (Value::Null, exception, message),
        };
        let result = |input: &str, result: Value, exception: Value, message: Option<String>, has_exception: bool| {
            json!({
                "type": "evaluationResult",
                "timestamp": UnixDateTime::now().milliseconds_since_epoch(),
                "resultID": self.result_id(evaluation),
                "input": input,
                "result": result,
                "exception": exception,
                "exceptionMessage": message,
                "hasException": has_exception,
                "helperResult": null,
            })
        };
        let too_large = Some("The result is too large to show".to_owned());
        self.context.emit_with_fallback(
            result(&input, value, exception, message, has_exception),
            result("", Value::Null, Value::Null, too_large, true),
        );
    }

    fn evaluate(self: Rc<Self>, data: &Object, reply: Reply) {
        let Some(input) = reply.required::<&str>(data, "text") else {
            return;
        };
        let evaluation = self.next_evaluation_id.get();
        self.next_evaluation_id.set(evaluation + 1);
        self.pending_evaluations
            .borrow_mut()
            .insert(evaluation, input.to_owned());
        reply.send(json!({ "resultID": self.result_id(evaluation) }));

        // FIXME: We do not support eager evaluation of scripts.
        if data.bool("eager").unwrap_or(false) {
            self.finish_evaluation(evaluation, Outcome::failed("Eager evaluation is not supported"));
            return;
        }

        let tab = self.tab.clone();
        if let Some(frame) = data.string("frameActor") {
            let Some(frame_id) = self.frame_id(frame) else {
                self.finish_evaluation(evaluation, Outcome::failed(FRAME_IS_GONE));
                return;
            };
            let frame = frame.to_owned();
            tab.evaluate_javascript_in_debugger_frame(frame_id, input, move |result| {
                let outcome = match (self.thread.upgrade(), self.frame_id(&frame), result) {
                    (Some(thread), Some(_), Ok(result)) => Outcome::new(&thread, &result, DebuggerObjectScope::Pause),
                    (Some(_), Some(_), Err(message)) => Outcome::failed(&message),
                    _ => Outcome::failed(FRAME_IS_GONE),
                };
                self.finish_evaluation(evaluation, outcome);
            });
            return;
        }

        tab.evaluate_console_input(input, move |result| {
            let outcome = match (self.thread.upgrade(), result) {
                (Some(thread), Ok(result)) => Outcome::new(&thread, &result, DebuggerObjectScope::Console),
                (_, Err(message)) => Outcome::failed(&message),
                (None, Ok(_)) => Outcome::failed(TARGET_IS_GONE),
            };
            self.finish_evaluation(evaluation, outcome);
        });
    }

    fn frame_id(&self, actor: &str) -> Option<u64> {
        self.thread.upgrade()?.frame_id_for_actor(actor)
    }

    fn complete(&self, data: &Object, reply: Reply) {
        let Some(text) = reply.required::<&str>(data, "text") else {
            return;
        };
        let cursor = data.integer("cursor").unwrap_or(usize::MAX);
        self.tab.complete_console_input(
            &text_before_cursor(text, cursor),
            reply.with(|completion: ConsoleInputCompletion| {
                json!({
                    "matches": completion.matches,
                    "matchProp": completion.match_prop,
                    "isElementAccess": false,
                })
            }),
        );
    }
}

/// The text that the client asks for completions of. It gives the cursor in UTF-16 code units.
fn text_before_cursor(text: &str, cursor: usize) -> String {
    char::decode_utf16(text.encode_utf16().take(cursor))
        .map(|character| character.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

impl Actor for ConsoleActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, data, reply } = request;
        match kind.as_str() {
            "autocomplete" => self.complete(&data, reply),
            "evaluateJSAsync" => self.evaluate(&data, reply),
            _ => reply.unrecognized(&kind),
        }
    }

    fn will_close(&self) {
        let evaluations: Vec<_> = self.pending_evaluations.borrow().keys().copied().collect();
        for evaluation in evaluations {
            self.finish_evaluation(evaluation, Outcome::failed(TARGET_IS_GONE));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_host::{TAB, TestBench, TestClient};
    use crate::host::HostRequest;
    use crate::scope::Scope;

    fn open(bench: &TestBench) -> (TestClient, Rc<ThreadActor>, Rc<ConsoleActor>) {
        let client = bench.open(Scope::AllTabs);
        let tab = client.inspected_tab(TAB);
        let thread = ThreadActor::register(&client.context(), &tab, Weak::new());
        let console = ConsoleActor::register(&client.context(), &tab, Rc::downgrade(&thread));
        (client, thread, console)
    }

    /// Sends the request, and gives the event that comes after the reply.
    fn evaluate(client: &TestClient, console: &ConsoleActor, members: Value) -> Value {
        let mut packet = members.as_object().unwrap().clone();
        packet.insert("to".to_owned(), console.context().name().into());
        packet.insert("type".to_owned(), "evaluateJSAsync".into());
        client.send(&packet.into());
        let packets = client.take_packets();
        let [reply, event] = packets.as_slice() else {
            panic!("not a reply and an event: {packets:?}");
        };
        assert_eq!(event["type"], "evaluationResult");
        assert_eq!(event["resultID"], reply["resultID"]);
        event.clone()
    }

    #[test]
    fn results_have_all_members_in_order() {
        let bench = TestBench::new();
        let (client, _thread, console) = open(&bench);
        bench.host.set_answer(
            HostRequest::EvaluateConsoleInput,
            Ok(json!({ "value": { "type": "number", "value": 3 }, "isThrow": false, "exceptionMessage": null })),
        );
        let mut event = evaluate(&client, &console, json!({ "text": "1 + 2" }));
        assert!(event["timestamp"].is_i64());
        event["timestamp"] = 0.into();
        let name = console.context().name();
        assert_eq!(
            event.to_string(),
            format!(
                concat!(
                    r#"{{"type":"evaluationResult","timestamp":0,"resultID":"{}-0","input":"1 + 2","result":3,"#,
                    r#""exception":null,"exceptionMessage":null,"hasException":false,"helperResult":null,"#,
                    r#""from":"{}"}}"#
                ),
                name, name
            )
        );
    }

    #[test]
    fn input_that_throws_or_fails() {
        let bench = TestBench::new();
        let (client, _thread, console) = open(&bench);
        let error = json!({ "objectId": 7, "objectClass": "TypeError", "gripFields": null });
        bench.host.set_answer(
            HostRequest::EvaluateConsoleInput,
            Ok(json!({
                "value": { "type": "object", "value": error },
                "isThrow": true,
                "exceptionMessage": "TypeError: x is not a function",
            })),
        );
        let event = evaluate(&client, &console, json!({ "text": "x()" }));
        assert_eq!(event["result"], Value::Null);
        assert_eq!(event["exception"]["class"], "TypeError");
        assert_eq!(event["exceptionMessage"], "TypeError: x is not a function");
        assert_eq!(event["hasException"], true);

        for answer in [Err("Request canceled"), Ok(json!({ "value": 1 }))] {
            bench.host.set_answer(HostRequest::EvaluateConsoleInput, answer);
            let event = evaluate(&client, &console, json!({ "text": "x" }));
            assert_eq!(event["hasException"], true);
            assert_eq!(event["exception"], event["exceptionMessage"]);
            assert!(event["exception"].is_string());
        }

        bench.host.take_requests();
        for members in [
            json!({ "text": "x", "eager": true }),
            json!({ "text": "x", "frameActor": "gone" }),
        ] {
            assert_eq!(evaluate(&client, &console, members)["hasException"], true);
        }
        assert_eq!(bench.host.take_requests(), []);
        let reply = client.request(json!({ "to": console.context().name(), "type": "evaluateJSAsync" }));
        assert_eq!(reply["error"], "missingParameter");
    }

    #[test]
    fn an_evaluation_ends_with_the_target() {
        let bench = TestBench::new();
        let (client, _thread, console) = open(&bench);
        let name = console.context().name();
        client.request(json!({ "to": name, "type": "evaluateJSAsync", "text": "x" }));
        console.context().unregister();
        bench.pump();
        let packets = client.take_packets();
        assert_eq!(packets.len(), 1);
        assert_eq!(packets[0]["resultID"], format!("{name}-0"));
        assert_eq!(packets[0]["hasException"], true);
        bench.complete(HostRequest::EvaluateConsoleInput, Err("Request canceled"));
        assert_eq!(client.take_packets(), Vec::<Value>::new());
    }

    #[test]
    fn only_the_text_before_the_cursor_is_completed() {
        let bench = TestBench::new();
        let (client, _thread, console) = open(&bench);
        let name = console.context().name();
        bench.host.set_answer(
            HostRequest::CompleteConsoleInput,
            Ok(json!({ "matches": ["body"], "matchProp": "bo" })),
        );
        assert_eq!(
            client.request(json!({ "to": name, "type": "autocomplete", "text": "document.bo + 1", "cursor": 11 })),
            json!({ "matches": ["body"], "matchProp": "bo", "isElementAccess": false, "from": name })
        );
        assert_eq!(bench.host.take_requests()[0].2, json!({ "input": "document.bo" }));
        bench.host.set_answer(
            HostRequest::CompleteConsoleInput,
            Ok(json!({ "matches": null, "matchProp": "" })),
        );
        let reply = client.request(json!({ "to": name, "type": "autocomplete", "text": "f()" }));
        assert_eq!(reply["matches"], Value::Null);

        assert_eq!(text_before_cursor("\u{1f600}a", 2), "\u{1f600}");
        assert_eq!(text_before_cursor("\u{1f600}a", 1), "\u{fffd}");
        assert_eq!(text_before_cursor("a", 0), "");
        assert_eq!(text_before_cursor("ab", usize::MAX), "ab");
    }

    #[test]
    fn inspecting_an_element_from_the_page() {
        let bench = TestBench::new();
        let (client, _thread, console) = open(&bench);
        console.inspect_element(5);
        assert_eq!(
            client.take_packets(),
            [json!({
                "type": "inspectObject",
                "objectActor": {
                    "type": "object",
                    "preview": { "kind": "DOMNode", "nodeType": 1 },
                    "contentDomReference": { "browsingContextId": TAB, "id": 5 },
                },
                "inspectFromAnnotation": "browser-context-menu",
                "from": console.context().name(),
            })]
        );
    }
}
