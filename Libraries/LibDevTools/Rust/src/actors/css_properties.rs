/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::rc::Rc;

use serde_json::{Value, json};

use crate::actor::{Actor, ActorContext};
use crate::json::Object;
use crate::reply::Request;

pub struct CssPropertiesActor {
    context: Rc<ActorContext>,
}

impl CssPropertiesActor {
    pub fn register(parent: &Rc<ActorContext>) -> Rc<Self> {
        parent.register_child("css-properties", |context| Self { context })
    }

    fn serialize_properties(&self) -> Object {
        let properties = self.context.browser().css_property_list().into_iter().map(|property| {
            let form = json!({
                "isInherited": property.is_inherited,
                "supports": [],
                "values": [],
                "subproperties": [&property.name],
            });
            (property.name, form)
        });
        properties.collect::<Object>()
    }
}

impl Actor for CssPropertiesActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        match request.kind.as_str() {
            "getCSSDatabase" => {
                let properties = Value::Object(self.serialize_properties());
                request.reply.send(json!({ "properties": properties }));
            }
            _ => request.reply.unrecognized(&request.kind),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_host::TestBench;
    use crate::host::HostCall;
    use crate::scope::Scope;

    #[test]
    fn all_properties_are_listed() {
        let bench = TestBench::new();
        let client = bench.open(Scope::AllTabs);
        let actor = CssPropertiesActor::register(&client.context());
        let list = json!([{ "name": "width", "isInherited": false }, { "name": "color", "isInherited": true }]);
        bench.host.set_call_result(HostCall::CssPropertyList, Ok(list));
        let reply = client.request(json!({ "to": actor.context.name(), "type": "getCSSDatabase" }));
        assert_eq!(
            reply.to_string(),
            json!({
                "properties": {
                    "width": { "isInherited": false, "supports": [], "values": [], "subproperties": ["width"] },
                    "color": { "isInherited": true, "supports": [], "values": [], "subproperties": ["color"] },
                },
                "from": actor.context.name(),
            })
            .to_string()
        );
    }
}
