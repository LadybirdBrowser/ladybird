/*
 * Copyright (c) 2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::Cell;
use std::rc::Rc;

use serde_json::json;

use crate::actor::{Actor, ActorContext, ActorSlot};
use crate::actors::accessibility_walker::AccessibilityWalkerActor;
use crate::host::InspectedTab;
use crate::reply::{Reply, Request, error};

pub struct AccessibilityActor {
    context: Rc<ActorContext>,
    tab: InspectedTab,
    walker: ActorSlot<AccessibilityWalkerActor>,
    is_enabled: Cell<bool>,
}

impl AccessibilityActor {
    pub fn register(parent: &Rc<ActorContext>, tab: &InspectedTab) -> Rc<Self> {
        parent.register_child("accessibility", |context| Self {
            context,
            tab: tab.clone(),
            walker: ActorSlot::default(),
            is_enabled: Cell::new(false),
        })
    }

    /// The client wants to inspect accessibility.
    pub fn enable(&self) {
        if !self.is_enabled.replace(true) {
            self.context.emit(json!({ "type": "init" }));
        }
    }

    /// The client asks for the walker again to get the accessibility tree as it is now.
    fn get_walker(self: &Rc<Self>, reply: Reply) {
        let accessibility = self.clone();
        self.tab.inspect_accessibility_tree(move |tree| {
            let tree = match tree {
                Ok(tree) => tree,
                Err(message) => {
                    reply.fail(error::UNKNOWN_ERROR, &message);
                    return;
                }
            };
            let walker = accessibility
                .walker
                .get_or_register(|| AccessibilityWalkerActor::register(&accessibility.context));
            if walker.set_accessibility_tree(tree) {
                reply.send(json!({ "walker": { "actor": walker.context().name() } }));
            } else {
                reply.fail(error::UNKNOWN_ERROR, "No accessibility tree to inspect");
            }
        });
    }
}

impl Actor for AccessibilityActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, data: _, reply } = request;
        match kind.as_str() {
            "bootstrap" => reply.send(json!({ "state": { "enabled": self.is_enabled.get() } })),
            // FIXME: This would return a SimulatorActor for applying visual filters over the whole viewport.
            //        For now, return null.
            "getSimulator" => reply.send(json!({ "simulator": null })),
            "getTraits" => reply.send(json!({ "traits": { "tabbingOrder": true } })),
            "getWalker" => self.get_walker(reply),
            _ => reply.unrecognized(&kind),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;
    use crate::actors::parent_accessibility::ParentAccessibilityActor;
    use crate::fake_host::{TAB, TestBench, TestClient};
    use crate::host::HostRequest;
    use crate::scope::Scope;

    fn open() -> (TestBench, TestClient, Rc<AccessibilityActor>) {
        let bench = TestBench::new();
        let client = bench.open(Scope::AllTabs);
        let actor = AccessibilityActor::register(&client.context(), &client.inspected_tab(TAB));
        (bench, client, actor)
    }

    #[test]
    fn enabling_reaches_the_actor_of_each_page() {
        let (_bench, client, actor) = open();
        let name = actor.context.name();
        let request = |kind: &str| client.request(json!({ "to": name, "type": kind }));
        assert_eq!(request("bootstrap")["state"], json!({ "enabled": false }));
        assert_eq!(request("getTraits")["traits"], json!({ "tabbingOrder": true }));
        assert_eq!(request("getSimulator"), json!({ "simulator": null, "from": name }));

        let parent = ParentAccessibilityActor::register(&client.context());
        let parent = parent.context().name();
        assert_eq!(
            client.request(json!({ "to": parent, "type": "bootstrap" }))["state"],
            json!({ "canBeDisabled": true, "canBeEnabled": true })
        );
        client.send(&json!({ "to": parent, "type": "enable" }));
        let change = json!({ "canBeDisabled": true, "type": "canBeDisabledChange", "from": parent });
        let init = json!({ "type": "init", "from": name });
        assert_eq!(client.take_packets(), [change.clone(), json!({ "from": parent }), init]);
        client.send(&json!({ "to": parent, "type": "enable" }));
        assert_eq!(client.take_packets(), [change, json!({ "from": parent })]);
        assert_eq!(request("bootstrap")["state"], json!({ "enabled": true }));
    }

    #[test]
    fn the_tree_is_walked_from_its_root() {
        let (bench, client, actor) = open();
        let request = |to: &str, kind: &str| client.request(json!({ "to": to, "type": kind }));
        let tree = json!({ "id": 1, "type": "document", "role": "document", "children": [
            { "id": 2, "type": "element", "role": "button", "name": "Send", "description": "Sends it", "children": [] },
            { "id": 3, "type": "text", "role": "text leaf", "name": "a", "text": " " },
            { "type": "element", "role": "button" },
            { "id": 4, "type": "element" },
            7,
            { "id": 5, "type": "text", "role": "text leaf", "name": "b" },
        ] });
        bench
            .host
            .set_answer(HostRequest::InspectAccessibilityTree, Ok(tree.clone()));
        let walker = request(actor.context.name(), "getWalker");
        let walker = walker["walker"]["actor"].as_str().unwrap();

        let root = request(walker, "children")["children"][0].clone();
        let root_actor = root["actor"].as_str().unwrap();
        assert_eq!(
            root.to_string(),
            json!({
                "actor": root_actor,
                "name": "",
                "role": "document",
                "useChildTargetToFetchChildren": false,
                "childCount": 2,
                "checks": {},
            })
            .to_string()
        );
        let children = request(root_actor, "children");
        assert_eq!(children["children"].as_array().unwrap().len(), 2);
        assert_eq!(children["children"][0]["name"], "Send");
        let (button, text) = (&children["children"][0], &children["children"][1]);
        let button_actor = button["actor"].as_str().unwrap();
        let text_actor = text["actor"].as_str().unwrap();

        let embeds = json!({ "targets": [root], "type": "embeds" });
        let containing_document = json!({ "targets": [root], "type": "containing document" });
        assert_eq!(
            request(root_actor, "getRelations")["relations"],
            json!([embeds, containing_document])
        );
        assert_eq!(
            request(button_actor, "getRelations")["relations"],
            json!([containing_document])
        );
        assert_eq!(
            request(button_actor, "hydrate").to_string(),
            json!({
                "properties": {
                    "actions": [],
                    "attributes": {},
                    "description": "Sends it",
                    "domNodeType": 1,
                    "indexInParent": 0,
                    "keyboardShortcut": "",
                    "states": [],
                    "value": "",
                },
                "from": button_actor,
            })
            .to_string()
        );
        let text_properties = request(text_actor, "hydrate")["properties"].clone();
        assert_eq!(text_properties["domNodeType"], 3);
        assert_eq!(text_properties["indexInParent"], 1);

        client.send(&json!({ "to": button_actor, "type": "audit" }));
        assert_eq!(
            client.take_packets(),
            [
                json!({ "type": "audited", "audit": {}, "from": button_actor }),
                json!({ "audit": {}, "from": button_actor }),
            ]
        );
        for (kind, answer) in [
            ("hideTabbingOrder", json!({ "from": walker })),
            ("highlightAccessible", json!({ "value": false, "from": walker })),
            ("unhighlight", json!({ "from": walker })),
        ] {
            assert_eq!(request(walker, kind), answer);
        }

        // The client asks for the walker again, as the page has changed.
        let mut tree = tree;
        tree["children"] = json!([{ "id": 5, "type": "text", "role": "text leaf", "name": "b" }]);
        bench.host.set_answer(HostRequest::InspectAccessibilityTree, Ok(tree));
        assert_eq!(request(actor.context.name(), "getWalker")["walker"]["actor"], walker);
        assert_eq!(request(root_actor, "children")["children"], json!([text]));
        for kind in ["children", "getRelations", "hydrate"] {
            assert_eq!(request(button_actor, kind)["error"], error::UNKNOWN_ACTOR);
        }
    }

    #[test]
    fn a_page_without_a_usable_tree_has_no_walker() {
        let (bench, client, actor) = open();
        let request = || client.request(json!({ "to": actor.context.name(), "type": "getWalker" }));
        for tree in [Value::Null, json!({ "type": "element", "role": "document" })] {
            bench.host.set_answer(HostRequest::InspectAccessibilityTree, Ok(tree));
            assert_eq!(request()["error"], error::UNKNOWN_ERROR);
        }
        bench
            .host
            .set_answer(HostRequest::InspectAccessibilityTree, Err("The tab is gone"));
        assert_eq!(request()["message"], "The tab is gone");
    }
}
