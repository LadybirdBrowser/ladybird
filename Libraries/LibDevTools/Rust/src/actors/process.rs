/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::rc::Rc;

use serde_json::json;

use crate::actor::{Actor, ActorContext};
use crate::json::Object;
use crate::reply::{IntoObject, Request};

/// The process of the browser, which is the only one that a client hears of.
pub struct ProcessActor {
    context: Rc<ActorContext>,
}

impl ProcessActor {
    pub fn register(parent: &Rc<ActorContext>) -> Rc<Self> {
        parent.register_child("process", |context| Self { context })
    }

    pub fn id(&self) -> u64 {
        0
    }

    pub fn serialize_description(&self) -> Object {
        json!({
            "actor": self.context.name(),
            "id": self.id(),
            "isParent": true,
            "isWindowlessParent": false,
            "traits": {
                "watcher": true,
                "supportsReloadDescriptor": true,
            },
        })
        .into_object()
    }
}

impl Actor for ProcessActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        request.reply.unrecognized(&request.kind);
    }
}
