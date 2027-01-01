/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::rc::Rc;

use serde_json::json;

use crate::actor::{Actor, ActorContext};
use crate::reply::Request;

pub struct PreferenceActor {
    context: Rc<ActorContext>,
}

impl PreferenceActor {
    pub fn register(parent: &Rc<ActorContext>) -> Rc<Self> {
        parent.register_child("preference", |context| Self { context })
    }
}

impl Actor for PreferenceActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, reply, .. } = request;
        match kind.as_str() {
            // FIXME: During session initialization, Firefox DevTools asks for the following boolean configurations:
            //            browser.privatebrowsing.autostart
            //            devtools.debugger.prompt-connection
            //            dom.serviceWorkers.enabled
            //        We just blindly return `false` for these, but we will eventually want a real configuration
            //        manager.
            "getBoolPref" => reply.send(json!({ "value": false })),
            _ => reply.unrecognized(&kind),
        }
    }
}
