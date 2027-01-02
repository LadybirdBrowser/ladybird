/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::rc::{Rc, Weak};

use libwebcommon_rust::json::Members;
use serde_json::{Value, json};

use crate::actor::{Actor, ActorContext};
use crate::actors::walker::WalkerActor;
use crate::host::dom::{Attribute, NodeIdentifier};
use crate::host::{InspectedTab, NodeId};
use crate::reply::{Reply, Request};

pub struct NodeActor {
    context: Rc<ActorContext>,
    tab: InspectedTab,
    identifier: NodeIdentifier,
    walker: Weak<WalkerActor>,
}

impl NodeActor {
    pub fn register(
        parent: &Rc<ActorContext>,
        tab: &InspectedTab,
        identifier: NodeIdentifier,
        walker: Weak<WalkerActor>,
    ) -> Rc<Self> {
        parent.register_child("node", |context| Self {
            context,
            tab: tab.clone(),
            identifier,
            walker,
        })
    }

    pub fn identifier(&self) -> NodeIdentifier {
        self.identifier
    }

    /// The node to edit, if the page still has it. Replies if it does not.
    fn dom_node(&self, reply: Reply) -> Option<(Reply, NodeId)> {
        match self.walker.upgrade() {
            Some(walker) => walker.find_dom_node(self.context.name(), reply),
            None => {
                reply.unknown_actor(self.context.name());
                None
            }
        }
    }

    fn modify_attributes(&self, modifications: &[Value], reply: Reply) {
        let mut removed = Vec::new();
        let mut set = Vec::new();
        for modification in modifications {
            let Some(name) = modification.string("attributeName") else {
                continue;
            };
            match modification.string("newValue") {
                Some(value) => set.push(Attribute {
                    name: name.to_owned(),
                    value: value.to_owned(),
                }),
                None => removed.push(name),
            }
        }
        let Some((reply, node)) = self.dom_node(reply) else {
            return;
        };
        match removed.split_first() {
            // NB: The new attributes go where the first old one was. The reply waits for the last request.
            Some((name, other_names)) => {
                for name in other_names {
                    self.tab.replace_dom_node_attribute(node, name, &[], |_| {});
                }
                self.tab.replace_dom_node_attribute(node, name, &set, reply.or_done());
            }
            None if set.is_empty() => reply.done(),
            None => self.tab.add_dom_node_attributes(node, &set, reply.or_done()),
        }
    }
}

impl Actor for NodeActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, data, reply } = request;
        match kind.as_str() {
            "getUniqueSelector" => {
                let walker = self.walker.upgrade();
                let Some(walker) = walker.filter(|walker| walker.node(self.context.name()).is_some()) else {
                    reply.unknown_actor(self.context.name());
                    return;
                };
                // FIXME: This is the name of the element, which others may have as well.
                walker.ask_for_node(self.identifier.id, reply, |_, node, _, reply| {
                    reply.send(json!({ "value": node.display_name() }));
                });
            }
            "modifyAttributes" => {
                let Some(modifications) = reply.required::<&Vec<Value>>(&data, "modifications") else {
                    return;
                };
                self.modify_attributes(modifications, reply);
            }
            "setNodeValue" => {
                let Some(value) = reply.required::<&str>(&data, "value") else {
                    return;
                };
                let Some((reply, node)) = self.dom_node(reply) else {
                    return;
                };
                self.tab.set_dom_node_text(node, value, reply.or_done());
            }
            _ => reply.unrecognized(&kind),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actors::inspector::test_support::InspectedPage;
    use crate::host::HostRequest;
    use crate::reply::error;

    #[test]
    fn attributes_are_added_replaced_and_removed() {
        let page = InspectedPage::open();
        let div = page.find("div")["actor"].as_str().unwrap().to_owned();
        for request in [HostRequest::AddDomNodeAttributes, HostRequest::ReplaceDomNodeAttribute] {
            page.bench.host.set_answer(request, Ok(json!(4)));
        }
        let modify = |modifications: Value| {
            let reply = page.request(
                &div,
                json!({ "type": "modifyAttributes", "modifications": modifications }),
            );
            assert_eq!(reply, json!({ "from": div }));
            let requests = page.bench.host.take_requests();
            requests.into_iter().map(|it| (it.0, it.2)).collect::<Vec<_>>()
        };
        let replace = |name: &str, attributes: Value| {
            (
                HostRequest::ReplaceDomNodeAttribute,
                json!({ "nodeId": 4, "name": name, "attributes": attributes }),
            )
        };
        let set = json!({ "attributeName": "id", "newValue": "a" });
        let id = json!([{ "name": "id", "value": "a" }]);
        let class = json!({ "attributeName": "class", "newValue": null });
        assert_eq!(
            modify(json!([set])),
            [(
                HostRequest::AddDomNodeAttributes,
                json!({ "nodeId": 4, "attributes": id })
            )]
        );
        assert_eq!(modify(json!([class])), [replace("class", json!([]))]);
        assert_eq!(modify(json!([class, set])), [replace("class", id.clone())]);
        assert_eq!(modify(json!([set, class])), [replace("class", id.clone())]);
        assert_eq!(
            modify(json!([class, { "attributeName": "title" }, set])),
            [replace("title", json!([])), replace("class", id)]
        );
        assert_eq!(modify(json!([])), []);
        assert_eq!(modify(json!([1, {}, { "attributeName": 1 }])), []);
    }

    #[test]
    fn nodes_answer_while_the_page_has_them() {
        let page = InspectedPage::open();
        let div = page.find("div")["actor"].as_str().unwrap().to_owned();
        let before = page.find_before("div")["actor"].as_str().unwrap().to_owned();
        assert_eq!(
            page.request(&div, json!({ "type": "getUniqueSelector" }))["value"],
            "div"
        );
        assert_eq!(
            page.request(&div, json!({ "type": "setNodeValue" }))["error"],
            error::MISSING_PARAMETER
        );
        assert_eq!(
            page.request(&div, json!({ "type": "modifyAttributes" }))["error"],
            error::MISSING_PARAMETER
        );
        assert_eq!(
            page.request(&before, json!({ "type": "setNodeValue", "value": "a" }))["error"],
            error::WRONG_STATE
        );
        page.bench
            .host
            .set_answer(HostRequest::SetDomNodeText, Err("Not a text"));
        let reply = page.request(&div, json!({ "type": "setNodeValue", "value": "a" }));
        assert_eq!(reply["message"], "Not a text");
        assert_eq!(
            page.bench.host.take_requests()[0].2,
            json!({ "nodeId": 4, "text": "a" })
        );
    }
}
