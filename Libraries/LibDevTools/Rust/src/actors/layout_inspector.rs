/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use libwebcommon_rust::json::Members;
use serde_json::{Value, json};

use crate::actor::{Actor, ActorContext, ActorMap};
use crate::actors::walker::WalkerActor;
use crate::host::dom::NodeIdentifier;
use crate::host::{InspectedTab, NodeId};
use crate::json::Object;
use crate::reply::{Reply, Request};

const CONTAINER_KEY: &str = "containerNodeId";
const ITEM_KEY: &str = "nodeId";

/// What the page says of a layout or an item, with the actors in place of the IDs of nodes.
fn serialize(
    layout: &Object,
    left_out: &[&str],
    context: &ActorContext,
    walker: &Weak<WalkerActor>,
    (node_key, node): (&str, NodeId),
) -> Value {
    let mut form: Object = layout
        .iter()
        .filter(|(name, _)| !left_out.contains(&name.as_str()))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    form.insert("actor".to_owned(), context.name().into());
    if let Some(actor) = walker.upgrade().and_then(|walker| walker.actor_name_for(node)) {
        form.insert(node_key.to_owned(), actor.into());
    }
    Value::Object(form)
}

/// An item of a flex container.
pub struct FlexItemActor {
    context: Rc<ActorContext>,
    walker: Weak<WalkerActor>,
    node: NodeId,
    item: RefCell<Object>,
}

impl FlexItemActor {
    fn register(parent: &Rc<ActorContext>, walker: Weak<WalkerActor>, node: NodeId) -> Rc<Self> {
        parent.register_child("flex-item", |context| Self {
            context,
            walker,
            node,
            item: RefCell::default(),
        })
    }

    pub fn node(&self) -> NodeId {
        self.node
    }

    fn serialize_flex_item(&self) -> Value {
        serialize(
            &self.item.borrow(),
            &[ITEM_KEY],
            &self.context,
            &self.walker,
            ("nodeActorID", self.node),
        )
    }
}

impl Actor for FlexItemActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        request.reply.unrecognized(&request.kind);
    }
}

/// A flex container.
pub struct FlexboxActor {
    context: Rc<ActorContext>,
    walker: Weak<WalkerActor>,
    container: NodeId,
    layout: RefCell<Object>,
    items: ActorMap<NodeId, FlexItemActor>,
}

impl FlexboxActor {
    fn register(parent: &Rc<ActorContext>, walker: Weak<WalkerActor>, container: NodeId) -> Rc<Self> {
        parent.register_child("flexbox", |context| Self {
            context,
            walker,
            container,
            layout: RefCell::default(),
            items: ActorMap::default(),
        })
    }

    pub fn container(&self) -> NodeId {
        self.container
    }

    fn serialize_flexbox(&self) -> Value {
        serialize(
            &self.layout.borrow(),
            &[CONTAINER_KEY, "items"],
            &self.context,
            &self.walker,
            ("containerNodeActorID", self.container),
        )
    }

    fn serialize_flex_items(&self) -> Vec<Value> {
        let layout = self.layout.borrow();
        let items = layout.array("items").filter_map(|item| {
            let node = item.integer(ITEM_KEY)?;
            let actor = self.items.get_or_register(node, || {
                FlexItemActor::register(&self.context, self.walker.clone(), node)
            });
            actor.item.replace(item.as_object()?.clone());
            Some(actor.serialize_flex_item())
        });
        items.collect()
    }
}

impl Actor for FlexboxActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        match request.kind.as_str() {
            "getFlexItems" => request.reply.send(json!({ "flexitems": self.serialize_flex_items() })),
            _ => request.reply.unrecognized(&request.kind),
        }
    }
}

/// A grid container.
pub struct GridActor {
    context: Rc<ActorContext>,
    walker: Weak<WalkerActor>,
    container: NodeId,
    layout: RefCell<Object>,
}

impl GridActor {
    fn register(parent: &Rc<ActorContext>, walker: Weak<WalkerActor>, container: NodeId) -> Rc<Self> {
        parent.register_child("grid", |context| Self {
            context,
            walker,
            container,
            layout: RefCell::default(),
        })
    }

    pub fn container(&self) -> NodeId {
        self.container
    }

    fn serialize_grid(&self) -> Value {
        serialize(
            &self.layout.borrow(),
            &[CONTAINER_KEY],
            &self.context,
            &self.walker,
            ("containerNodeActorID", self.container),
        )
    }
}

impl Actor for GridActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        request.reply.unrecognized(&request.kind);
    }
}

pub struct LayoutInspectorActor {
    context: Rc<ActorContext>,
    tab: InspectedTab,
    walker: Weak<WalkerActor>,
    flexboxes: ActorMap<NodeId, FlexboxActor>,
    grids: ActorMap<NodeId, GridActor>,
}

impl LayoutInspectorActor {
    pub fn register(parent: &Rc<ActorContext>, tab: &InspectedTab, walker: Weak<WalkerActor>) -> Rc<Self> {
        parent.register_child("layout-inspector", |context| Self {
            context,
            tab: tab.clone(),
            walker,
            flexboxes: ActorMap::default(),
            grids: ActorMap::default(),
        })
    }

    fn serialize_flexbox_layout(&self, layout: Object) -> Option<Value> {
        let container = layout.integer(CONTAINER_KEY)?;
        let actor = self.flexboxes.get_or_register(container, || {
            FlexboxActor::register(&self.context, self.walker.clone(), container)
        });
        actor.layout.replace(layout);
        Some(actor.serialize_flexbox())
    }

    fn serialize_grid_layout(&self, layout: Object) -> Option<Value> {
        let container = layout.integer(CONTAINER_KEY)?;
        let actor = self.grids.get_or_register(container, || {
            GridActor::register(&self.context, self.walker.clone(), container)
        });
        actor.layout.replace(layout);
        Some(actor.serialize_grid())
    }

    /// The node that the parameter names. Replies if there is none.
    fn required_node(&self, data: &Object, parameter: &str, reply: Reply) -> Option<(Reply, NodeIdentifier)> {
        let actor = reply.required::<&str>(data, parameter)?;
        let Some(node) = self.walker.upgrade().and_then(|walker| walker.node(actor)) else {
            reply.unknown_actor(actor);
            return None;
        };
        Some((reply, node))
    }
}

impl Actor for LayoutInspectorActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, data, reply } = request;
        let layout_inspector = self.clone();
        // NB: The page knows no layout of a pseudo-element, and would tell that of its element.
        match kind.as_str() {
            "getCurrentFlexbox" => {
                let Some((reply, node)) = self.required_node(&data, "node", reply) else {
                    return;
                };
                if node.pseudo_element.is_some() {
                    reply.send(json!({ "flexbox": null }));
                    return;
                }
                let only_look_at_parents = data.bool("onlyLookAtParents").unwrap_or(false);
                let reply = reply.with(move |layout: Option<Object>| {
                    json!({ "flexbox": layout.and_then(|layout| layout_inspector.serialize_flexbox_layout(layout)) })
                });
                self.tab.inspect_current_flexbox(node.id, only_look_at_parents, reply);
            }
            "getCurrentGrid" => {
                let Some((reply, node)) = self.required_node(&data, "node", reply) else {
                    return;
                };
                if node.pseudo_element.is_some() {
                    reply.send(json!({ "grid": null }));
                    return;
                }
                let reply = reply.with(move |layout: Option<Object>| {
                    json!({ "grid": layout.and_then(|layout| layout_inspector.serialize_grid_layout(layout)) })
                });
                self.tab.inspect_current_grid(node.id, reply);
            }
            "getGrids" => {
                let Some((reply, node)) = self.required_node(&data, "rootNode", reply) else {
                    return;
                };
                if node.pseudo_element.is_some() {
                    reply.send(json!({ "grids": [] }));
                    return;
                }
                let reply = reply.with(move |layouts: Vec<Value>| {
                    let grids = layouts.into_iter().filter_map(|layout| match layout {
                        Value::Object(layout) => layout_inspector.serialize_grid_layout(layout),
                        _ => None,
                    });
                    json!({ "grids": grids.collect::<Vec<_>>() })
                });
                self.tab.inspect_grid_layouts(node.id, reply);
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

    fn get_layout_inspector(page: &InspectedPage) -> String {
        let layout_inspector = page.walker(json!({ "type": "getLayoutInspector" }));
        assert_eq!(page.walker(json!({ "type": "getLayoutInspector" })), layout_inspector);
        layout_inspector["actor"]["actor"].as_str().unwrap().to_owned()
    }

    #[test]
    fn flexboxes_and_their_items_link_to_their_nodes() {
        let page = InspectedPage::open();
        let layout_inspector = get_layout_inspector(&page);
        let (aside, item) = (page.find("aside"), page.find("p"));
        let layout = json!({
            "containerNodeId": 10,
            "properties": { "flex-direction": "row" },
            "items": [{ "nodeId": 11, "properties": {} }, { "nodeId": 1000 }, { "nodeId": "11" }, 5],
        });
        page.bench
            .host
            .set_answer(HostRequest::InspectCurrentFlexbox, Ok(layout));
        let get_flexbox = json!({ "type": "getCurrentFlexbox", "node": item["actor"], "onlyLookAtParents": true });
        let flexbox = page.request(&layout_inspector, get_flexbox.clone());
        assert_eq!(
            page.bench.host.take_requests()[0].2,
            json!({ "nodeId": 11, "onlyLookAtParents": true })
        );
        let actor = flexbox["flexbox"]["actor"].as_str().unwrap();
        assert_eq!(
            flexbox.to_string(),
            json!({
                "flexbox": {
                    "properties": { "flex-direction": "row" },
                    "actor": actor,
                    "containerNodeActorID": aside["actor"],
                },
                "from": layout_inspector,
            })
            .to_string()
        );
        assert_eq!(page.request(&layout_inspector, get_flexbox), flexbox);

        let items = page.request(actor, json!({ "type": "getFlexItems" }));
        let items = items["flexitems"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(
            items[0].to_string(),
            json!({ "properties": {}, "actor": items[0]["actor"], "nodeActorID": item["actor"] }).to_string()
        );
        assert!(items[1].get("nodeActorID").is_none());

        let node_from = |actor: &Value, path: &str| {
            page.walker(json!({ "type": "getNodeFromActor", "actorID": actor, "path": [path] }))
        };
        assert_eq!(node_from(&json!(actor), "containerEl")["node"]["node"], aside);
        assert_eq!(node_from(&items[0]["actor"], "element")["node"]["node"], item);
        assert_eq!(node_from(&items[1]["actor"], "element")["error"], error::UNKNOWN_ERROR);
        assert_eq!(
            node_from(&items[0]["actor"], "containerEl")["error"],
            error::UNKNOWN_ACTOR
        );
    }

    #[test]
    fn grids_link_to_their_nodes() {
        let page = InspectedPage::open();
        let layout_inspector = get_layout_inspector(&page);
        let div = page.find("div");
        let grid = json!({ "containerNodeId": 4, "direction": "ltr", "gridFragments": [] });
        page.bench.host.set_answer(
            HostRequest::InspectGridLayouts,
            Ok(json!([grid, {}, { "containerNodeId": null }, 5])),
        );
        let grids = page.request(
            &layout_inspector,
            json!({ "type": "getGrids", "rootNode": page.root_actor() }),
        );
        let grids = grids["grids"].as_array().unwrap();
        assert_eq!(grids.len(), 1);
        assert_eq!(
            grids[0].to_string(),
            json!({
                "direction": "ltr",
                "gridFragments": [],
                "actor": grids[0]["actor"],
                "containerNodeActorID": div["actor"],
            })
            .to_string()
        );
        page.bench.host.set_answer(HostRequest::InspectCurrentGrid, Ok(grid));
        let get_grid = json!({ "type": "getCurrentGrid", "node": div["actor"] });
        let current_grid = page.request(&layout_inspector, get_grid.clone());
        assert_eq!(current_grid["grid"], grids[0]);
        let path = json!(["containerEl"]);
        let node = page.walker(json!({ "type": "getNodeFromActor", "actorID": grids[0]["actor"], "path": path }));
        assert_eq!(node["node"]["node"], div);

        page.bench
            .host
            .set_answer(HostRequest::InspectCurrentGrid, Ok(json!(null)));
        assert_eq!(page.request(&layout_inspector, get_grid)["grid"], Value::Null);
    }

    #[test]
    fn a_node_without_a_layout_is_told_apart_from_no_node() {
        let page = InspectedPage::open();
        let layout_inspector = get_layout_inspector(&page);
        let before = page.find_before("div");
        for (kind, parameter, name, nothing) in [
            ("getCurrentFlexbox", "node", "flexbox", json!(null)),
            ("getCurrentGrid", "node", "grid", json!(null)),
            ("getGrids", "rootNode", "grids", json!([])),
        ] {
            let request = |node: &Value| {
                let mut packet = json!({ "type": kind });
                packet[parameter] = node.clone();
                page.request(&layout_inspector, packet)
            };
            assert_eq!(request(&before["actor"])[name], nothing);
            assert_eq!(request(&json!("nobody"))["error"], error::UNKNOWN_ACTOR);
            assert_eq!(request(&json!(null))["error"], error::MISSING_PARAMETER);
        }
        assert!(page.bench.host.take_requests().is_empty());
    }
}
