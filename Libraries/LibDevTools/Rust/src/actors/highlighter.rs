/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::Cell;
use std::rc::{Rc, Weak};

use serde_json::{Value, json};

use crate::actor::{Actor, ActorContext};
use crate::actors::inspector::InspectorActor;
use crate::host::dom::NodeIdentifier;
use crate::host::{InspectedTab, NodeId};
use crate::json::Object;
use crate::reply::Request;

#[derive(Clone, Copy, PartialEq, Eq)]
enum HighlighterType {
    BoxModel,
    Flexbox,
    Grid,
}

pub struct HighlighterActor {
    context: Rc<ActorContext>,
    tab: InspectedTab,
    inspector: Weak<InspectorActor>,
    highlighter_type: HighlighterType,
    highlighted_node: Cell<Option<NodeId>>,
}

impl HighlighterActor {
    pub fn register(
        parent: &Rc<ActorContext>,
        tab: &InspectedTab,
        inspector: Weak<InspectorActor>,
        type_name: &str,
    ) -> Rc<Self> {
        parent.register_child("highlighter", |context| Self {
            context,
            tab: tab.clone(),
            inspector,
            highlighter_type: match type_name {
                "FlexboxHighlighter" => HighlighterType::Flexbox,
                "CssGridHighlighter" => HighlighterType::Grid,
                _ => HighlighterType::BoxModel,
            },
            highlighted_node: Cell::new(None),
        })
    }

    pub fn clear_current_highlight(&self) {
        let Some(node) = self.highlighted_node.take() else {
            return;
        };
        match self.highlighter_type {
            HighlighterType::BoxModel => self.tab.clear_highlighted_dom_node(),
            HighlighterType::Flexbox => self.tab.clear_flexbox_highlight(node),
            HighlighterType::Grid => self.tab.clear_grid_highlight(node),
        }
    }

    /// Returns whether the node can be highlighted.
    fn highlight(&self, node: NodeIdentifier, options: &Value) -> bool {
        // NB: A highlight of the whole box replaces the last one by itself.
        if self.highlighter_type != HighlighterType::BoxModel {
            if node.pseudo_element.is_some() {
                return false;
            }
            if self.highlighted_node.get() != Some(node.id) {
                self.clear_current_highlight();
            }
        }
        match self.highlighter_type {
            HighlighterType::BoxModel => self.tab.highlight_dom_node(node),
            HighlighterType::Flexbox => self.tab.highlight_flexbox(node.id, options),
            HighlighterType::Grid => self.tab.highlight_grid(node.id, options),
        }
        self.highlighted_node.set(Some(node.id));
        true
    }
}

impl Actor for HighlighterActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, data, reply } = request;
        match kind.as_str() {
            "show" => {
                let Some(actor) = reply.required::<&str>(&data, "node") else {
                    return;
                };
                let no_options = Value::Object(Object::new());
                let options = data.get("options").unwrap_or(&no_options);
                let walker = self.inspector.upgrade().and_then(|inspector| inspector.walker());
                let node = walker.and_then(|walker| walker.node(actor));
                let is_shown = node.is_some_and(|node| self.highlight(node, options));
                reply.send(json!({ "value": is_shown }));
            }
            "hide" => {
                self.clear_current_highlight();
                reply.done();
            }
            "release" => {
                self.clear_current_highlight();
                reply.done();
                self.context.unregister();
            }
            "finalize" => {
                reply.none();
                self.clear_current_highlight();
                self.context.unregister();
            }
            _ => reply.unrecognized(&kind),
        }
    }

    fn closed(&self) {
        self.clear_current_highlight();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actors::inspector::test_support::{BEFORE, InspectedPage};
    use crate::fake_host::TAB;
    use crate::host::HostCall;
    use crate::reply::error;

    fn get_highlighter(page: &InspectedPage, type_name: &str) -> String {
        let highlighter = page.inspector(json!({ "type": "getHighlighterByType", "typeName": type_name }));
        page.bench.host.take_calls();
        highlighter["highlighter"]["actor"].as_str().unwrap().to_owned()
    }

    #[test]
    fn the_box_of_a_node_is_highlighted() {
        let page = InspectedPage::open();
        let highlighter = get_highlighter(&page, "BoxModelHighlighter");
        let before = page.find_before("div");
        let show = |node: &Value| page.request(&highlighter, json!({ "type": "show", "node": node }));
        assert_eq!(show(&before["actor"]), json!({ "value": true, "from": highlighter }));
        assert_eq!(show(&json!("nobody"))["value"], false);
        assert_eq!(show(&json!(null))["error"], error::MISSING_PARAMETER);
        for _ in 0..2 {
            assert_eq!(
                page.request(&highlighter, json!({ "type": "hide" })),
                json!({ "from": highlighter })
            );
        }
        assert_eq!(
            page.bench.host.take_calls(),
            [
                (
                    HostCall::HighlightDomNode,
                    TAB,
                    json!({ "nodeId": 4, "pseudoElement": BEFORE })
                ),
                (HostCall::ClearHighlightedDomNode, TAB, json!({})),
            ]
        );
    }

    #[test]
    fn each_highlighter_has_one_layout() {
        for (type_name, highlight, clear) in [
            (
                "FlexboxHighlighter",
                HostCall::HighlightFlexbox,
                HostCall::ClearFlexboxHighlight,
            ),
            (
                "CssGridHighlighter",
                HostCall::HighlightGrid,
                HostCall::ClearGridHighlight,
            ),
        ] {
            let page = InspectedPage::open();
            let highlighter = get_highlighter(&page, type_name);
            assert_ne!(get_highlighter(&page, type_name), highlighter);
            let (div, span) = (page.find("div")["actor"].clone(), page.find("span")["actor"].clone());
            let show = |node: &Value, options: Value| {
                page.request(
                    &highlighter,
                    json!({ "type": "show", "node": node, "options": options }),
                )["value"]
                    .clone()
            };
            assert_eq!(show(&div, json!({ "color": "red" })), true);
            assert_eq!(show(&div, json!({})), true);
            assert_eq!(show(&span, json!({})), true);
            assert_eq!(show(&page.find_before("div")["actor"], json!({})), false);
            assert_eq!(
                page.request(&highlighter, json!({ "type": "release" })),
                json!({ "from": highlighter })
            );
            let node = |id: i64, options: Value| json!({ "nodeId": id, "options": options });
            assert_eq!(
                page.bench.host.take_calls(),
                [
                    (highlight, TAB, node(4, json!({ "color": "red" }))),
                    (highlight, TAB, node(4, json!({}))),
                    (clear, TAB, json!({ "nodeId": 4 })),
                    (highlight, TAB, node(8, json!({}))),
                    (clear, TAB, json!({ "nodeId": 8 })),
                ]
            );
            assert_eq!(
                page.request(&highlighter, json!({ "type": "hide" }))["error"],
                error::UNKNOWN_ACTOR
            );
        }
    }

    #[test]
    fn a_highlight_ends_with_its_highlighter() {
        let page = InspectedPage::open();
        let highlighter = get_highlighter(&page, "CssGridHighlighter");
        let div = page.find("div");
        page.request(&highlighter, json!({ "type": "show", "node": div["actor"] }));
        page.client.send(&json!({ "to": highlighter, "type": "finalize" }));
        assert_eq!(page.client.take_packets(), Vec::<Value>::new());
        let clear = (HostCall::ClearGridHighlight, TAB, json!({ "nodeId": 4 }));
        assert_eq!(page.bench.host.take_calls().pop(), Some(clear.clone()));

        let highlighter = get_highlighter(&page, "CssGridHighlighter");
        page.request(&highlighter, json!({ "type": "show", "node": div["actor"] }));
        page.bench.host.take_calls();
        page.client.close();
        assert!(page.bench.host.take_calls().contains(&clear));
    }
}
