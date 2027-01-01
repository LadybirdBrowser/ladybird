/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::rc::Rc;

use serde_json::json;

use crate::actor::{Actor, ActorContext};
use crate::json::Object;
use crate::reply::{IntoObject, Request};

/// The symbol-keyed properties of an object.
pub struct SymbolIteratorActor {
    context: Rc<ActorContext>,
}

impl SymbolIteratorActor {
    pub fn register(parent: &Rc<ActorContext>) -> Rc<Self> {
        parent.register_child("symbolIterator", |context| Self { context })
    }

    pub fn form(&self) -> Object {
        json!({ "type": "symbolIterator", "actor": self.context.name(), "count": 0 }).into_object()
    }
}

impl Actor for SymbolIteratorActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, reply, .. } = request;
        match kind.as_str() {
            // FIXME: Report the object's actual symbol-keyed properties.
            "slice" | "all" => reply.send(json!({ "ownSymbols": [] })),
            "release" => {
                reply.done();
                self.context.unregister();
            }
            _ => reply.unrecognized(&kind),
        }
    }
}
