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

/// What the client can change about the page that it inspects, which is nothing yet.
pub struct TargetConfigurationActor {
    context: Rc<ActorContext>,
}

impl TargetConfigurationActor {
    pub fn register(parent: &Rc<ActorContext>) -> Rc<Self> {
        parent.register_child("target-configuration", |context| Self { context })
    }

    pub fn serialize_configuration(&self) -> Object {
        json!({
            "actor": self.context.name(),
            "configuration": {},
            "traits": {
                "supportedOptions": {
                    "cacheDisabled": false,
                    "colorSchemeSimulation": false,
                    "customFormatters": false,
                    "customUserAgent": false,
                    "javascriptEnabled": false,
                    "overrideDPPX": false,
                    "printSimulationEnabled": false,
                    "rdmPaneMaxTouchPoints": false,
                    "rdmPaneOrientation": false,
                    "recordAllocations": false,
                    "reloadOnTouchSimulationToggle": false,
                    "restoreFocus": false,
                    "serviceWorkersTestingEnabled": false,
                    "setTabOffline": false,
                    "touchEventsOverride": false,
                    "tracerOptions": false,
                    "useSimpleHighlightersForReducedMotion": false,
                },
            },
        })
        .into_object()
    }
}

impl Actor for TargetConfigurationActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, data, reply } = request;
        match kind.as_str() {
            "updateConfiguration" => {
                if reply.required::<&Object>(&data, "configuration").is_some() {
                    reply.done();
                }
            }
            _ => reply.unrecognized(&kind),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_host::TestBench;
    use crate::reply::error;
    use crate::scope::Scope;

    #[test]
    fn updates_are_accepted() {
        let bench = TestBench::new();
        let client = bench.open(Scope::AllTabs);
        let actor = TargetConfigurationActor::register(&client.context());
        let to = actor.context.name();
        let update = json!({ "to": to, "type": "updateConfiguration", "configuration": { "cacheDisabled": true } });
        assert_eq!(client.request(update), json!({ "from": to }));
        let update = json!({ "to": to, "type": "updateConfiguration" });
        assert_eq!(client.request(update)["error"], error::MISSING_PARAMETER);
        assert_eq!(actor.serialize_configuration()["actor"], to);
    }
}
