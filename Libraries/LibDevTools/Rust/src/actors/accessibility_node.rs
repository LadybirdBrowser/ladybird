/*
 * Copyright (c) 2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::rc::{Rc, Weak};

use serde_json::json;

use crate::actor::{Actor, ActorContext};
use crate::actors::accessibility_walker::AccessibilityWalkerActor;
use crate::host::dom::NodeIdentifier;
use crate::reply::Request;

pub struct AccessibilityNodeActor {
    context: Rc<ActorContext>,
    identifier: NodeIdentifier,
    walker: Weak<AccessibilityWalkerActor>,
}

impl AccessibilityNodeActor {
    pub fn register(
        parent: &Rc<ActorContext>,
        identifier: NodeIdentifier,
        walker: Weak<AccessibilityWalkerActor>,
    ) -> Rc<Self> {
        parent.register_child("accessibility-node", |context| Self {
            context,
            identifier,
            walker,
        })
    }

    pub fn identifier(&self) -> NodeIdentifier {
        self.identifier
    }
}

impl Actor for AccessibilityNodeActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, data: _, reply } = request;
        let walker = self.walker.upgrade();
        let answer = match kind.as_str() {
            "audit" => {
                // FIXME: Implement accessibility audits.
                reply.send(json!({ "type": "audited", "audit": {} }));
                // For whatever reason, we need to send this a second time with no `type`.
                self.context.emit(json!({ "audit": {} }));
                return;
            }
            "children" => walker
                .and_then(|walker| walker.serialize_children(self.identifier))
                .map(|children| json!({ "children": children })),
            "getRelations" => walker
                .and_then(|walker| walker.serialize_relations(self.identifier))
                .map(|relations| json!({ "relations": relations })),
            "hydrate" => walker
                .and_then(|walker| walker.serialize_properties(self.identifier))
                .map(|properties| json!({ "properties": properties })),
            _ => {
                reply.unrecognized(&kind);
                return;
            }
        };
        match answer {
            Some(answer) => reply.send(answer),
            None => reply.unknown_actor(self.context.name()),
        }
    }
}
