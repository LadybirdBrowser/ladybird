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

/// The properties of an object, which the client gets in parts. The actors of the objects in them are only made for the
/// parts that it asks for.
pub struct PropertyIteratorActor {
    context: Rc<ActorContext>,
    object: Weak<ObjectActor>,
    properties: Vec<DebuggerProperty>,
}

impl PropertyIteratorActor {
    pub fn register(object: &Rc<ObjectActor>, properties: Vec<DebuggerProperty>) -> Rc<Self> {
        object.context().register_child("propertyIterator", |context| Self {
            context,
            object: Rc::downgrade(object),
            properties,
        })
    }

    pub fn form(&self) -> Object {
        json!({ "type": "propertyIterator", "actor": self.context.name(), "count": self.properties.len() })
            .into_object()
    }

    fn send_properties(&self, reply: Reply, start: usize, count: usize) {
        let object = self.object.upgrade();
        let Some((thread, object)) = object.and_then(|object| Some((object.holding_thread()?, object))) else {
            reply.unknown_actor(self.context.name());
            return;
        };
        let own_properties: Object = self
            .properties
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
                let names: Vec<_> = indexes
                    .iter()
                    .filter_map(|index| self.properties.get(integer::<usize>(index)?))
                    .map(|property| &property.name)
                    .collect();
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
