/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::rc::Rc;

use serde_json::{Value, json};

use crate::actor::{Actor, ActorContext};
use crate::reply::Request;

/// What the client can ask of the network as a whole.
pub struct NetworkParentActor {
    context: Rc<ActorContext>,
}

impl NetworkParentActor {
    pub fn register(parent: &Rc<ActorContext>) -> Rc<Self> {
        parent.register_child("networkParent", |context| Self { context })
    }
}

impl Actor for NetworkParentActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, reply, .. } = request;
        match kind.as_str() {
            // FIXME: Implement these, which the client only hears are done.
            "setPersist"
            | "setNetworkThrottling"
            | "clearNetworkThrottling"
            | "setSaveRequestAndResponseBodies"
            | "setBlockedUrls"
            | "blockRequest"
            | "unblockRequest"
            | "override"
            | "removeOverride" => reply.done(),
            "getNetworkThrottling" => reply.send(json!({ "state": Value::Null })),
            "getBlockedUrls" => reply.send(json!({ "urls": [] })),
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
    fn nothing_is_throttled_or_blocked() {
        let bench = TestBench::new();
        let client = bench.open(Scope::AllTabs);
        let actor = NetworkParentActor::register(&client.context());
        let to = actor.context.name();
        let request = |kind: &str| client.request(json!({ "to": to, "type": kind }));
        assert_eq!(request("getNetworkThrottling"), json!({ "state": null, "from": to }));
        assert_eq!(request("getBlockedUrls"), json!({ "urls": [], "from": to }));
        assert_eq!(request("setPersist"), json!({ "from": to }));
        assert_eq!(request("nonsense")["error"], error::UNRECOGNIZED_PACKET_TYPE);
    }
}
