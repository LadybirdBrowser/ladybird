/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::rc::{Rc, Weak};

use serde_json::{Value, json};

use crate::actor::{Actor, ActorContext};
use crate::actors::walker::WalkerActor;
use crate::host::NodeId;
use crate::json::Object;
use crate::reply::{Reply, Request, error};

/// The nodes that a search found, until the client releases the list. It is told of each node as it asks for it.
pub struct NodeListActor {
    context: Rc<ActorContext>,
    walker: Weak<WalkerActor>,
    nodes: Vec<NodeId>,
}

impl NodeListActor {
    pub fn register(parent: &Rc<ActorContext>, walker: Weak<WalkerActor>, nodes: Vec<NodeId>) -> Rc<Self> {
        parent.register_child("dom-node-list", |context| Self { context, walker, nodes })
    }

    pub fn serialize_list(&self) -> Value {
        json!({ "actor": self.context.name(), "length": self.nodes.len() })
    }

    fn item(&self, data: &Object, reply: Reply) {
        let Some(index) = reply.required::<usize>(data, "item") else {
            return;
        };
        let (Some(node), Some(walker)) = (self.nodes.get(index), self.walker.upgrade()) else {
            reply.fail(error::UNKNOWN_ERROR, "The list has no such item");
            return;
        };
        walker.ask_for_node(*node, reply, |walker, node, ancestors, reply| {
            reply.send(walker.serialize_disconnected_node(&node, &ancestors));
        });
    }
}

impl Actor for NodeListActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, data, reply } = request;
        match kind.as_str() {
            "item" => self.item(&data, reply),
            "release" => {
                reply.done();
                self.context.unregister();
            }
            _ => reply.unrecognized(&kind),
        }
    }
}
