/*
 * Copyright (c) 2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::rc::Rc;

use serde_json::json;

use crate::actor::{Actor, ActorContext};
use crate::actors::accessibility::AccessibilityActor;
use crate::json::Object;
use crate::reply::Request;

pub struct ParentAccessibilityActor {
    context: Rc<ActorContext>,
}

impl ParentAccessibilityActor {
    pub fn register(parent: &Rc<ActorContext>) -> Rc<Self> {
        parent.register_child("parent-accessibility", |context| Self { context })
    }
}

impl Actor for ParentAccessibilityActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        match request.kind.as_str() {
            "bootstrap" => request
                .reply
                .send(json!({ "state": { "canBeDisabled": true, "canBeEnabled": true } })),
            "enable" => {
                // First, a change event
                request
                    .reply
                    .send(json!({ "canBeDisabled": true, "type": "canBeDisabledChange" }));
                // Then a blank message is expected
                self.context.emit(Object::new());
                // Then each AccessibilityActor is enabled and sends an "init" message
                for accessibility in self.context.actors::<AccessibilityActor>() {
                    accessibility.enable();
                }
            }
            _ => request.reply.unrecognized(&request.kind),
        }
    }
}
