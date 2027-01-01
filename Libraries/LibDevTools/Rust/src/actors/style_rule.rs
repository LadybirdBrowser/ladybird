/*
 * Copyright (c) 2026, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::rc::Rc;

use libwebcommon_rust::json::Members;
use serde_json::json;

use crate::actor::{Actor, ActorContext};
use crate::json::Object;
use crate::reply::Request;

pub struct StyleRuleActor {
    context: Rc<ActorContext>,
    rule: Object,
}

impl StyleRuleActor {
    pub fn register(parent: &Rc<ActorContext>, mut rule: Object) -> Rc<Self> {
        parent.register_child("style-rule", |context| {
            rule.insert("actor".to_owned(), context.name().into());
            // FIXME: Support modifying style rules inside the inspector.
            rule.insert("traits".to_owned(), json!({ "canSetRuleText": false }));
            rule.insert("ancestorData".to_owned(), json!([]));
            Self { context, rule }
        })
    }

    pub fn serialize_rule(&self) -> Object {
        self.rule.clone()
    }
}

impl Actor for StyleRuleActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, data: _, reply } = request;
        match kind.as_str() {
            "getRuleText" => reply.send(json!({ "text": self.rule.string("cssText").unwrap_or_default() })),
            "modifyProperties" | "setRuleText" | "modifySelector" => {
                reply.fail("unsupported", "Live CSS rule editing is not supported");
            }
            "getQueryContainerForNode" => reply.send(json!({ "container": null })),
            _ => reply.unrecognized(&kind),
        }
    }
}
