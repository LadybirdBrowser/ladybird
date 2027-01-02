/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::rc::{Rc, Weak};

use libwebcommon_rust::json::Members;
use serde_json::{Value, json};

use super::property_iterator::{IteratedProperties, PropertyIteratorActor};
use super::symbol_iterator::SymbolIteratorActor;
use super::thread::ThreadActor;
use crate::actor::{Actor, ActorContext};
use crate::host::debugger::{DebuggerObjectProperties, DebuggerObjectScope, DebuggerProperty};
use crate::json::Object;
use crate::reply::{IntoObject, Reply, Request, error};

/// An object of the page that the client was told of.
pub struct ObjectActor {
    context: Rc<ActorContext>,
    thread: Weak<ThreadActor>,
    object_id: u64,
    class_name: String,
    scope: DebuggerObjectScope,
}

impl ObjectActor {
    pub fn register(
        parent: &Rc<ActorContext>,
        thread: Weak<ThreadActor>,
        object_id: u64,
        class_name: &str,
        scope: DebuggerObjectScope,
    ) -> Rc<Self> {
        parent.register_child("object", |context| Self {
            context,
            thread,
            object_id,
            class_name: class_name.to_owned(),
            scope,
        })
    }

    pub fn object_id(&self) -> u64 {
        self.object_id
    }

    pub fn scope(&self) -> DebuggerObjectScope {
        self.scope
    }

    pub fn grip(&self) -> Object {
        json!({
            "type": "object",
            "actor": self.context.name(),
            "class": self.class_name,
            "extensible": true,
            "frozen": false,
            "sealed": false,
        })
        .into_object()
    }

    /// The thread, as long as the page keeps the object.
    pub fn holding_thread(&self) -> Option<Rc<ThreadActor>> {
        self.thread.upgrade().filter(|thread| thread.holds_object(self))
    }

    fn retrieve_properties<P: IntoObject>(
        self: Rc<Self>,
        reply: Reply,
        packet: impl FnOnce(&Rc<Self>, &Rc<ThreadActor>, DebuggerObjectProperties) -> P + 'static,
    ) {
        let Some(thread) = self.holding_thread() else {
            reply.unknown_actor(self.context.name());
            return;
        };
        thread
            .tab()
            .retrieve_debugger_object_properties(self.object_id, self.scope, move |properties| {
                let Some(thread) = self.holding_thread() else {
                    reply.unknown_actor(self.context.name());
                    return;
                };
                match properties {
                    Ok(properties) => reply.send(packet(&self, &thread, properties)),
                    Err(message) => reply.fail(error::UNKNOWN_ACTOR, &message),
                }
            });
    }

    /// Asks the page for what the object holds if it is a Map or a Set, and calls `on_answer` with how many entries it
    /// has, and with `maximum_count` of them from `start` on. Replies if there is no answer.
    pub fn retrieve_entries(
        self: &Rc<Self>,
        start: usize,
        maximum_count: usize,
        reply: Reply,
        on_answer: impl FnOnce(&Rc<Self>, usize, Vec<Value>, Reply) + 'static,
    ) {
        let Some(thread) = self.holding_thread() else {
            reply.unknown_actor(self.context.name());
            return;
        };
        let object = self.clone();
        let request = json!({
            "type": "objectEntries",
            "objectId": self.object_id,
            "scope": self.scope,
            "start": start,
            "count": maximum_count,
        });
        thread.tab().answer_request(&request, move |answer| {
            let Some(thread) = object.holding_thread() else {
                reply.unknown_actor(object.context.name());
                return;
            };
            match answer {
                Ok(mut answer) => {
                    let count = answer.integer("count").unwrap_or(0);
                    let entries = match answer.get_mut("entries").map(Value::take) {
                        Some(Value::Array(entries)) => entries,
                        _ => Vec::new(),
                    };
                    let entries = entries
                        .into_iter()
                        .map(|entry| thread.resolve_object_references(entry, object.scope));
                    on_answer(&object, count, entries.collect(), reply);
                }
                Err(error) => reply.refuse(&error),
            }
        });
    }

    fn enumerate_entries(self: &Rc<Self>, reply: Reply) {
        self.retrieve_entries(0, 0, reply, |object, count, _, reply| {
            let iterator = PropertyIteratorActor::register(object, IteratedProperties::Entries { count });
            reply.send(json!({ "iterator": iterator.form() }));
        });
    }

    fn serialize_prototype(&self, thread: &Rc<ThreadActor>, properties: &DebuggerObjectProperties) -> Object {
        let prototype = properties
            .prototype
            .iter()
            .map(|prototype| thread.serialize_debugger_value(prototype, self.scope));
        prototype.map(|prototype| ("prototype".to_owned(), prototype)).collect()
    }
}

/// Whether the name is the index of an element of an array.
fn is_array_index(name: &str) -> bool {
    let is_canonical = name == "0" || !name.starts_with('0');
    is_canonical
        && name.bytes().all(|byte| byte.is_ascii_digit())
        && name.parse::<u32>().is_ok_and(|index| index != u32::MAX)
}

/// Keeps the properties that the client wants to list, in the order that it wants them in.
fn select_properties(properties: &mut Vec<DebuggerProperty>, options: &Object) {
    let ignores_indexed_properties = options.bool("ignoreIndexedProperties").unwrap_or(false);
    let ignores_other_properties = options.bool("ignoreNonIndexedProperties").unwrap_or(false);
    if ignores_indexed_properties || ignores_other_properties {
        properties.retain(|property| {
            if is_array_index(&property.name) {
                !ignores_indexed_properties
            } else {
                !ignores_other_properties
            }
        });
    }
    if let Some(query) = options.string("query").filter(|query| !query.is_empty()) {
        let query = query.to_lowercase();
        properties.retain(|property| property.name.to_lowercase().contains(&query));
    }
    if options.bool("sort").unwrap_or(false) {
        properties.sort_by(|left, right| left.name.cmp(&right.name));
    }
}

impl Actor for ObjectActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, data, reply } = request;
        match kind.as_str() {
            "release" => {
                reply.done();
                match self.thread.upgrade() {
                    Some(thread) => thread.release_object(&self),
                    None => self.context.unregister(),
                }
            }
            "enumProperties" => {
                let options = data.object("options").cloned().unwrap_or_default();
                self.retrieve_properties(reply, move |object, _, mut properties| {
                    select_properties(&mut properties.properties, &options);
                    json!({ "iterator": PropertyIteratorActor::register(object, IteratedProperties::Listed(properties.properties)).form() })
                });
            }
            "enumEntries" => self.enumerate_entries(reply),
            "enumSymbols" => {
                if self.holding_thread().is_none() {
                    reply.unknown_actor(self.context.name());
                    return;
                }
                reply.send(json!({ "iterator": SymbolIteratorActor::register(&self.context).form() }));
            }
            "prototypeAndProperties" => self.retrieve_properties(reply, |object, thread, properties| {
                let mut packet = object.serialize_prototype(thread, &properties);
                let own_properties: Object = properties
                    .properties
                    .iter()
                    .map(|property| {
                        let descriptor = thread.serialize_property(property, object.scope);
                        (property.name.clone(), descriptor.into())
                    })
                    .collect();
                packet.insert("ownProperties".to_owned(), own_properties.into());
                // FIXME: Serialize the object's actual symbol-keyed properties.
                packet.insert("ownSymbols".to_owned(), Value::Array(Vec::new()));
                packet.insert("safeGetterValues".to_owned(), Object::new().into());
                packet
            }),
            "prototype" => self.retrieve_properties(reply, |object, thread, properties| {
                object.serialize_prototype(thread, &properties)
            }),
            "property" => {
                let Some(name) = reply.required::<&str>(&data, "name").map(str::to_owned) else {
                    return;
                };
                self.retrieve_properties(reply, move |object, thread, properties| {
                    let property = properties.properties.iter().find(|property| property.name == name);
                    property
                        .map(|property| thread.serialize_property(property, object.scope))
                        .map(|descriptor| ("descriptor".to_owned(), descriptor.into()))
                        .into_iter()
                        .collect::<Object>()
                });
            }
            _ => reply.unrecognized(&kind),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_host::{TAB, TestBench, TestClient};
    use crate::host::HostRequest;
    use crate::host::debugger::{DebuggerObject, DebuggerValue};
    use crate::scope::Scope;

    fn open(bench: &TestBench) -> (TestClient, Rc<ThreadActor>, String) {
        let client = bench.open(Scope::AllTabs);
        let thread = ThreadActor::register(&client.context(), &client.inspected_tab(TAB), Weak::new());
        let object = register_object(&thread);
        let property = |name: &str, value: Value| {
            json!({
                "name": name,
                "value": { "type": "number", "value": value },
                "getter": null,
                "setter": null,
                "writable": true,
                "enumerable": true,
                "configurable": false,
            })
        };
        let accessor = json!({
            "name": "Size",
            "value": null,
            "getter": { "type": "object", "value": { "objectId": 9, "objectClass": "Function", "gripFields": null } },
            "setter": null,
            "writable": false,
            "enumerable": false,
            "configurable": true,
        });
        bench.host.set_answer(
            HostRequest::RetrieveDebuggerObjectProperties,
            Ok(json!({
                "prototype": { "type": "null" },
                "properties": [property("1", json!(1)), accessor, property("01", json!(2)), property("length", json!(3))],
            })),
        );
        (client, thread, object)
    }

    fn register_object(thread: &Rc<ThreadActor>) -> String {
        let value = DebuggerValue::Object(DebuggerObject {
            object_id: 7,
            object_class: "Array".to_owned(),
            grip_fields: Value::Null,
        });
        let grip = thread.serialize_debugger_value(&value, DebuggerObjectScope::Console);
        grip["actor"].as_str().unwrap().to_owned()
    }

    #[test]
    fn indexes() {
        for name in ["0", "7", "10", "4294967294"] {
            assert!(is_array_index(name), "{name}");
        }
        for name in ["", "01", "00", "-1", "+1", "1a", "4294967295", "99999999999"] {
            assert!(!is_array_index(name), "{name}");
        }
    }

    #[test]
    fn properties() {
        let bench = TestBench::new();
        let (client, _thread, object) = open(&bench);
        let request = |packet: Value| {
            let mut packet = packet;
            packet["to"] = object.clone().into();
            client.request(packet)
        };
        let reply = request(json!({ "type": "prototypeAndProperties" }));
        let size = &reply["ownProperties"]["Size"];
        let value = |value| json!({ "configurable": false, "enumerable": true, "writable": true, "value": value });
        assert_eq!(
            reply.to_string(),
            json!({
                "prototype": { "type": "null" },
                "ownProperties": {
                    "1": value(1),
                    "Size": { "configurable": true, "enumerable": false, "get": size["get"] },
                    "01": value(2),
                    "length": value(3),
                },
                "ownSymbols": [],
                "safeGetterValues": {},
                "from": object,
            })
            .to_string()
        );
        assert_eq!(size["get"]["class"], "Function");
        assert_eq!(
            bench.host.take_requests(),
            [(
                HostRequest::RetrieveDebuggerObjectProperties,
                TAB,
                json!({ "objectId": 7, "scope": "console" })
            )]
        );

        assert_eq!(
            request(json!({ "type": "prototype" })),
            json!({ "prototype": { "type": "null" }, "from": object })
        );
        assert_eq!(
            request(json!({ "type": "property", "name": "length" })),
            json!({ "descriptor": value(3), "from": object })
        );
        assert_eq!(
            request(json!({ "type": "property", "name": "x" })),
            json!({ "from": object })
        );
        assert_eq!(
            request(json!({ "type": "property" }))["error"],
            error::MISSING_PARAMETER
        );

        bench
            .host
            .set_answer(HostRequest::RetrieveDebuggerObjectProperties, Err("No such object"));
        assert_eq!(
            request(json!({ "type": "prototype" })),
            json!({ "error": "unknownActor", "message": "No such object", "from": object })
        );
    }

    #[test]
    fn property_iterators() {
        let bench = TestBench::new();
        let (client, _thread, object) = open(&bench);
        let enumerate = |options: Value| {
            let reply = client.request(json!({ "to": object, "type": "enumProperties", "options": options }));
            reply["iterator"].clone()
        };
        let names = |options: Value| {
            let iterator = enumerate(options);
            let reply = client.request(json!({
                "to": iterator["actor"],
                "type": "names",
                "indexes": [0, 1, 2, 3, 4, -1, "x"],
            }));
            let names = reply["names"].as_array().unwrap();
            assert_eq!(iterator["count"], names.len());
            names
                .iter()
                .map(|name| name.as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(Value::Null), ["1", "Size", "01", "length"]);
        assert_eq!(names(json!({ "sort": true })), ["01", "1", "Size", "length"]);
        assert_eq!(
            names(json!({ "ignoreIndexedProperties": true })),
            ["Size", "01", "length"]
        );
        assert_eq!(names(json!({ "ignoreNonIndexedProperties": true })), ["1"]);
        assert_eq!(names(json!({ "query": "s" })), ["Size"]);

        // The getter gets an actor once the client sees its property.
        let count = || client.context().actors::<ObjectActor>().len();
        let iterator = enumerate(Value::Null);
        let form = json!({ "type": "propertyIterator", "actor": iterator["actor"], "count": 4 });
        assert_eq!(iterator.to_string(), form.to_string());
        let ask = |packet: Value| {
            let mut packet = packet;
            packet["to"] = iterator["actor"].clone();
            client.request(packet)
        };
        let keys =
            |reply: Value| -> Vec<String> { reply["ownProperties"].as_object().unwrap().keys().cloned().collect() };
        assert_eq!(count(), 1);
        assert_eq!(keys(ask(json!({ "type": "slice", "start": 2, "count": 1 }))), ["01"]);
        assert_eq!(
            keys(ask(json!({ "type": "slice", "start": 9, "count": 9 }))),
            Vec::<String>::new()
        );
        assert_eq!(count(), 1);
        assert_eq!(keys(ask(json!({ "type": "all" }))), ["1", "Size", "01", "length"]);
        assert_eq!(count(), 2);
        assert_eq!(ask(json!({ "type": "names" }))["error"], error::MISSING_PARAMETER);
        assert_eq!(ask(json!({ "type": "release" })), json!({ "from": iterator["actor"] }));
        bench.pump();
        assert_eq!(ask(json!({ "type": "all" }))["error"], error::UNKNOWN_ACTOR);
    }

    #[test]
    fn symbol_iterators_are_empty() {
        let bench = TestBench::new();
        let (client, _thread, object) = open(&bench);
        let iterator = client.request(json!({ "to": object, "type": "enumSymbols" }))["iterator"].clone();
        let actor = &iterator["actor"];
        assert_eq!(
            iterator,
            json!({ "type": "symbolIterator", "actor": actor, "count": 0 })
        );
        for kind in ["all", "slice"] {
            assert_eq!(
                client.request(json!({ "to": actor, "type": kind })),
                json!({ "ownSymbols": [], "from": actor })
            );
        }
        assert_eq!(
            client.request(json!({ "to": actor, "type": "release" })),
            json!({ "from": actor })
        );
    }

    #[test]
    fn entries_come_in_parts() {
        let bench = TestBench::new();
        let (client, _thread, object) = open(&bench);
        bench.host.set_page(|request| {
            assert_eq!(request["type"], "objectEntries");
            assert_eq!(
                (&request["objectId"], &request["scope"]),
                (&json!(7), &json!("console"))
            );
            let entries = if request["count"] == 0 {
                json!([])
            } else {
                json!([["key", { "type": "object", "objectId": 9, "class": "Point" }], 5])
            };
            json!({ "count": 300, "entries": entries })
        });
        let iterator = client.request(json!({ "to": object, "type": "enumEntries" }))["iterator"].clone();
        assert_eq!(
            (&iterator["type"], &iterator["count"]),
            (&json!("propertyIterator"), &json!(300))
        );
        let request = |mut packet: Value| {
            packet["to"] = iterator["actor"].clone();
            client.request(packet)
        };
        let part = request(json!({ "type": "slice", "start": 200, "count": 2 }))["ownProperties"].clone();
        let entry = &part["200"]["value"];
        assert_eq!(
            (&entry["type"], &entry["preview"]["key"]),
            (&json!("mapEntry"), &json!("key"))
        );
        assert_eq!(entry["preview"]["value"]["class"], "Point");
        assert!(entry["preview"]["value"]["actor"].is_string());
        assert_eq!(part["201"]["value"], 5);
        assert_eq!(
            request(json!({ "type": "names", "indexes": [299, 300] }))["names"],
            json!(["299"])
        );
    }

    #[test]
    fn a_released_object_is_gone_with_its_iterators() {
        let bench = TestBench::new();
        let (client, thread, object) = open(&bench);
        let iterator = client.request(json!({ "to": object, "type": "enumProperties" }))["iterator"]["actor"].clone();
        let actor = client.context().actor::<ObjectActor>(&object).unwrap();
        thread.release_object(&actor);
        // The client gets a new actor if the page tells of the object again, even before the old one is gone.
        let new_object = register_object(&thread);
        assert_ne!(new_object, object);
        bench.pump();
        for actor in [json!(object), iterator] {
            let reply = client.request(json!({ "to": actor, "type": "all" }));
            assert_eq!(reply["error"], error::UNKNOWN_ACTOR);
        }
        assert_eq!(
            client.request(json!({ "to": new_object, "type": "release" })),
            json!({ "from": new_object })
        );
    }
}
