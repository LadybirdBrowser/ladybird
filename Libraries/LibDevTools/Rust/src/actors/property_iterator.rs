/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::rc::{Rc, Weak};

use libwebcommon_rust::json::{Members, integer};
use serde_json::{Value, json};

use super::object::ObjectActor;
use crate::actor::{Actor, ActorContext};
use crate::host::debugger::DebuggerProperty;
use crate::json::Object;
use crate::reply::{IntoObject, Reply, Request};

/// What an iterator goes through.
pub enum IteratedProperties {
    Listed(Vec<DebuggerProperty>),
    /// The entries of a Map or a Set, named by their indexes. There can be too many to take them all from the page, so it
    /// tells of each part when the client asks for that.
    Entries {
        count: usize,
    },
}

/// The properties of an object, which the client gets in parts. The actors of the objects in them are only made for the
/// parts that it asks for.
pub struct PropertyIteratorActor {
    context: Rc<ActorContext>,
    object: Weak<ObjectActor>,
    properties: IteratedProperties,
}

impl PropertyIteratorActor {
    pub fn register(object: &Rc<ObjectActor>, properties: IteratedProperties) -> Rc<Self> {
        object.context().register_child("propertyIterator", |context| Self {
            context,
            object: Rc::downgrade(object),
            properties,
        })
    }

    pub fn form(&self) -> Object {
        let count = match &self.properties {
            IteratedProperties::Listed(properties) => properties.len(),
            IteratedProperties::Entries { count } => *count,
        };
        json!({ "type": "propertyIterator", "actor": self.context.name(), "count": count }).into_object()
    }

    fn send_properties(&self, reply: Reply, start: usize, count: usize) {
        let object = self.object.upgrade();
        let Some((thread, object)) = object.and_then(|object| Some((object.holding_thread()?, object))) else {
            reply.unknown_actor(self.context.name());
            return;
        };
        let properties = match &self.properties {
            IteratedProperties::Listed(properties) => properties,
            IteratedProperties::Entries { .. } => {
                object.retrieve_entries(start, count, reply, move |_, _, entries, reply| {
                    let entries = entries
                        .into_iter()
                        .enumerate()
                        .map(|(index, entry)| ((start + index).to_string(), serialize_entry(entry).into()));
                    reply.send(json!({ "ownProperties": entries.collect::<Object>() }));
                });
                return;
            }
        };
        let own_properties: Object = properties
            .iter()
            .skip(start)
            .take(count)
            .map(|property| {
                let descriptor = thread.serialize_property(property, object.scope());
                (property.name.clone(), descriptor.into())
            })
            .collect();
        reply.send(json!({ "ownProperties": own_properties }));
    }
}

/// The descriptor of an entry: the value of a Set, or the key and the value of an entry of a Map.
fn serialize_entry(entry: Value) -> Object {
    let value = match entry {
        Value::Array(mut entry) if entry.len() == 2 => {
            let value = entry.pop();
            json!({ "type": "mapEntry", "preview": { "key": entry.pop(), "value": value } })
        }
        entry => entry,
    };
    json!({ "enumerable": true, "value": value }).into_object()
}

impl Actor for PropertyIteratorActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, data, reply } = request;
        match kind.as_str() {
            "names" => {
                let Some(indexes) = reply.required::<&Vec<Value>>(&data, "indexes") else {
                    return;
                };
                let indexes = indexes.iter().filter_map(integer::<usize>);
                let names: Vec<_> = match &self.properties {
                    IteratedProperties::Listed(properties) => indexes
                        .filter_map(|index| properties.get(index))
                        .map(|property| property.name.clone())
                        .collect(),
                    IteratedProperties::Entries { count } => indexes
                        .filter(|index| index < count)
                        .map(|index| index.to_string())
                        .collect(),
                };
                reply.send(json!({ "names": names }));
            }
            "slice" => {
                let start = data.integer("start").unwrap_or(0);
                let count = data.integer("count").unwrap_or(usize::MAX);
                self.send_properties(reply, start, count);
            }
            "all" => self.send_properties(reply, 0, usize::MAX),
            "release" => {
                reply.done();
                self.context.unregister();
            }
            _ => reply.unrecognized(&kind),
        }
    }
}
