/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::rc::Rc;

use serde_json::json;

use crate::actor::{Actor, ActorContext};
use crate::host::DeviceDescription;
use crate::reply::Request;

/// The version of Firefox whose protocol this follows, which clients compare with their own.
const PLATFORM_VERSION: &str = "152.0";

pub struct DeviceActor {
    context: Rc<ActorContext>,
}

impl DeviceActor {
    pub fn register(parent: &Rc<ActorContext>) -> Rc<Self> {
        parent.register_child("device", |context| Self { context })
    }
}

impl Actor for DeviceActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, reply, .. } = request;
        match kind.as_str() {
            "getDescription" => reply.with(|device: DeviceDescription| {
                // https://github.com/mozilla/gecko-dev/blob/master/devtools/shared/system.js
                json!({
                    "value": {
                        "apptype": device.name.to_ascii_lowercase(),
                        "name": device.name,
                        "brandName": device.name,
                        "version": device.version,
                        "appbuildid": device.build_id,
                        "platformbuildid": device.build_id,
                        "platformversion": PLATFORM_VERSION,
                        "useragent": device.user_agent,
                        "os": device.os,
                        "arch": device.arch,
                    },
                })
            })(self.context.browser().device_description()),
            _ => reply.unrecognized(&kind),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_host::TestBench;
    use crate::scope::Scope;

    #[test]
    fn the_description_has_the_names_of_the_client() {
        let bench = TestBench::new();
        let client = bench.open(Scope::AllTabs);
        let device = client.request(json!({ "to": "root", "type": "getRoot" }))["deviceActor"].clone();
        assert_eq!(
            client.request(json!({ "to": device, "type": "getDescription" })),
            json!({
                "value": {
                    "apptype": "ladybird",
                    "name": "Ladybird",
                    "brandName": "Ladybird",
                    "version": "1.0",
                    "appbuildid": "1.0-abc",
                    "platformbuildid": "1.0-abc",
                    "platformversion": "152.0",
                    "useragent": "Agent",
                    "os": "System",
                    "arch": "machine",
                },
                "from": device,
            })
        );
    }
}
