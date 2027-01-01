/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use libwebcommon_rust::json::Members;
use serde_json::{Value, json};

use crate::actor::{Actor, ActorContext, ActorSlot};
use crate::actors::highlighter::HighlighterActor;
use crate::actors::page_style::PageStyleActor;
use crate::actors::style_sheets::StyleSheetsActor;
use crate::actors::walker::WalkerActor;
use crate::host::InspectedTab;
use crate::json::Object;
use crate::reply::{IntoObject, Reply, Request, error};

pub struct InspectorActor {
    context: Rc<ActorContext>,
    tab: InspectedTab,
    style_sheets: Weak<StyleSheetsActor>,
    walker: ActorSlot<WalkerActor>,
    page_style: ActorSlot<PageStyleActor>,
    highlighters: RefCell<Vec<Weak<HighlighterActor>>>,
}

impl InspectorActor {
    pub fn register(parent: &Rc<ActorContext>, tab: &InspectedTab, style_sheets: Weak<StyleSheetsActor>) -> Rc<Self> {
        parent.register_child("inspector", |context| Self {
            context,
            tab: tab.clone(),
            style_sheets,
            walker: ActorSlot::default(),
            page_style: ActorSlot::default(),
            highlighters: RefCell::default(),
        })
    }

    pub fn walker(&self) -> Option<Rc<WalkerActor>> {
        self.walker.get()
    }

    pub fn style_sheets(&self) -> Option<Rc<StyleSheetsActor>> {
        self.style_sheets.upgrade()
    }

    pub fn on_navigation_started(&self) {
        if let Some(walker) = self.walker() {
            walker.document_unloaded();
        }
        for highlighter in self.highlighters.borrow().iter().filter_map(Weak::upgrade) {
            highlighter.clear_current_highlight();
        }
        self.tab.reset_selected_node();
    }

    pub fn on_navigation_finished(self: &Rc<Self>) {
        let Some(walker) = self.walker() else {
            return;
        };
        self.tab.inspect_dom_tree(move |dom_tree| {
            if let Ok(dom_tree) = dom_tree {
                walker.replace_dom_tree(dom_tree);
            }
        });
    }

    fn get_walker(&self, reply: Reply) {
        // NB: The walker is there before the tree, so that it hears of each change that the tree does not have yet.
        let walker = self
            .walker
            .get_or_register(|| WalkerActor::register(&self.context, &self.tab));
        if walker.has_dom_tree() {
            reply.send(serialize_walker(&walker));
            return;
        }
        self.tab.inspect_dom_tree(move |dom_tree| match dom_tree {
            Ok(dom_tree) => {
                if walker.has_dom_tree() || walker.set_dom_tree(dom_tree) {
                    reply.send(serialize_walker(&walker));
                } else {
                    reply.fail(error::UNKNOWN_ERROR, "No page to inspect");
                }
            }
            Err(message) => reply.fail(error::UNKNOWN_ERROR, &message),
        });
    }

    fn get_highlighter(self: &Rc<Self>, type_name: &str) -> Object {
        let highlighter = HighlighterActor::register(&self.context, &self.tab, Rc::downgrade(self), type_name);
        let mut highlighters = self.highlighters.borrow_mut();
        highlighters.retain(|highlighter| highlighter.strong_count() > 0);
        highlighters.push(Rc::downgrade(&highlighter));
        json!({ "highlighter": { "actor": highlighter.context().name() } }).into_object()
    }

    fn resolve_url(&self, data: &Object, reply: Reply) {
        let Some(url) = reply.required::<&str>(data, "url") else {
            return;
        };
        let node = match data.string("node") {
            Some(actor) => {
                let Some(node) = self.walker().and_then(|walker| walker.node(actor)) else {
                    reply.unknown_actor(actor);
                    return;
                };
                Some(node.id)
            }
            None => None,
        };
        self.tab
            .resolve_dom_node_url(node, url, reply.with(|url| json!({ "value": url })));
    }
}

fn serialize_walker(walker: &Rc<WalkerActor>) -> Value {
    json!({
        "walker": {
            "actor": walker.context().name(),
            "root": walker.serialize_root(),
        },
    })
}

impl Actor for InspectorActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, data, reply } = request;
        match kind.as_str() {
            "getPageStyle" => {
                let page_style = self
                    .page_style
                    .get_or_register(|| PageStyleActor::register(&self.context, &self.tab, Rc::downgrade(&self)));
                reply.send(json!({ "pageStyle": page_style.serialize_style() }));
            }
            "getHighlighterByType" => {
                let Some(type_name) = reply.required::<&str>(&data, "typeName") else {
                    return;
                };
                reply.send(self.get_highlighter(type_name));
            }
            "getWalker" => self.get_walker(reply),
            "supportsHighlighters" => reply.send(json!({ "value": true })),
            "resolveRelativeURL" => self.resolve_url(&data, reply),
            _ => reply.unrecognized(&kind),
        }
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use crate::fake_host::{TAB, TestBench, TestClient};
    use crate::host::HostRequest;
    use crate::scope::Scope;

    /// The number that the host has for `::before`. Only the host knows what it means.
    pub(crate) const BEFORE: u8 = 7;

    pub(crate) fn dom_tree() -> Value {
        let div = json!({
            "id": 4,
            "type": "element",
            "name": "DIV",
            "visible": true,
            "scrollable": true,
            "display": "grid",
            "attributes": { "id": "target", "class": "fixture", "bad": 1 },
            "children": [
                { "id": 20, "type": "shadow-root", "name": "#shadow-root" },
                { "type": "pseudo-element", "name": "::before", "parent-id": 4, "pseudo-element": BEFORE },
                { "id": 5, "type": "text", "name": "#text", "text": "Hello" },
                { "id": 6, "type": "comment", "name": "#comment", "data": "Note" },
                { "id": 7, "type": "text", "name": "#text", "text": "  \n " },
                { "id": 9, "type": "element", "name": "SECTION", "visible": true, "display": "grid" },
                { "type": "pseudo-element", "name": "::after", "parent-id": 4, "pseudo-element": 0 },
                { "type": "element", "name": "NO-IDENTIFIER" },
                { "id": 30, "name": "NO-TYPE" },
                null,
            ],
        });
        let element = |id: i64, name: &str, children: Value| {
            let display = if name == "ASIDE" { "flex" } else { "block" };
            json!({
                "id": id,
                "type": "element",
                "name": name,
                "visible": true,
                "display": display,
                "children": children,
            })
        };
        let aside = element(
            10,
            "ASIDE",
            json!([element(11, "P", json!([])), element(12, "NAV", json!([]))]),
        );
        let body = element(3, "BODY", json!([element(8, "SPAN", json!([])), div, aside]));
        json!({
            "id": 1,
            "type": "document",
            "name": "#document",
            "visible": true,
            "children": [element(2, "HTML", json!([body]))],
        })
    }

    /// A client that has the walker of a page.
    pub(crate) struct InspectedPage {
        pub bench: TestBench,
        pub client: TestClient,
        pub inspector: Rc<InspectorActor>,
        pub style_sheets: Rc<StyleSheetsActor>,
        pub walker: String,
        pub root: Value,
    }

    impl InspectedPage {
        pub fn open() -> Self {
            let bench = TestBench::new();
            let client = bench.open(Scope::AllTabs);
            let tab = client.inspected_tab(TAB);
            let style_sheets = StyleSheetsActor::register(&client.context(), &tab);
            let inspector = InspectorActor::register(&client.context(), &tab, Rc::downgrade(&style_sheets));
            bench.host.set_answer(HostRequest::InspectTab, Ok(dom_tree()));
            let walker = client.request(json!({ "to": inspector.context.name(), "type": "getWalker" }));
            bench.host.take_requests();
            Self {
                bench,
                client,
                inspector,
                style_sheets,
                walker: walker["walker"]["actor"].as_str().unwrap().to_owned(),
                root: walker["walker"]["root"].clone(),
            }
        }

        /// A request to the walker.
        #[track_caller]
        pub fn walker(&self, packet: Value) -> Value {
            self.request(&self.walker, packet)
        }

        #[track_caller]
        pub fn inspector(&self, packet: Value) -> Value {
            self.request(self.inspector.context.name(), packet)
        }

        #[track_caller]
        pub fn request(&self, actor: &str, mut packet: Value) -> Value {
            packet["to"] = actor.into();
            self.client.request(packet)
        }

        pub fn root_actor(&self) -> &str {
            self.root["actor"].as_str().unwrap()
        }

        /// The form of the first element of that name.
        #[track_caller]
        pub fn find(&self, name: &str) -> Value {
            let packet = json!({ "type": "querySelector", "node": self.root_actor(), "selector": name });
            let node = self.walker(packet)["node"].take();
            assert!(node.is_object(), "no such element: {name}");
            node
        }

        /// The `::before` of the element whose children the walker gives.
        #[track_caller]
        pub fn find_before(&self, name: &str) -> Value {
            let children = self.walker(json!({ "type": "children", "node": self.find(name)["actor"] }));
            let children = children["nodes"].as_array().unwrap();
            let before = children.iter().find(|child| child["isBeforePseudoElement"] == true);
            before.expect("the element has one").clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{InspectedPage, dom_tree};
    use super::*;
    use crate::fake_host::{TAB, TestBench};
    use crate::host::{HostCall, HostRequest, HostTopic};
    use crate::scope::Scope;

    #[test]
    fn there_is_one_walker() {
        let page = InspectedPage::open();
        let walker = page.inspector(json!({ "type": "getWalker" }));
        assert_eq!(walker["walker"], json!({ "actor": page.walker, "root": page.root }));
        assert!(page.bench.host.take_requests().is_empty());
    }

    #[test]
    fn a_page_without_a_usable_tree_has_no_walker() {
        let bench = TestBench::new();
        let client = bench.open(Scope::AllTabs);
        let inspector = InspectorActor::register(&client.context(), &client.inspected_tab(TAB), Weak::new());
        let request = || client.request(json!({ "to": inspector.context.name(), "type": "getWalker" }));
        for tree in [
            json!(null),
            json!("text"),
            json!({ "type": "document", "name": "#document" }),
        ] {
            bench.host.set_answer(HostRequest::InspectTab, Ok(tree));
            assert_eq!(request()["error"], error::UNKNOWN_ERROR);
        }
        bench.host.set_answer(HostRequest::InspectTab, Err("The tab is gone"));
        assert_eq!(request()["message"], "The tab is gone");
        bench.host.set_answer(HostRequest::InspectTab, Ok(dom_tree()));
        assert!(request()["walker"]["root"].is_object());
    }

    #[test]
    fn changes_are_heard_of_from_before_the_tree_comes() {
        let bench = TestBench::new();
        let client = bench.open(Scope::AllTabs);
        let inspector = InspectorActor::register(&client.context(), &client.inspected_tab(TAB), Weak::new());
        let get_walker = json!({ "to": inspector.context.name(), "type": "getWalker" });
        client.send(&get_walker);
        client.send(&get_walker);
        assert!(bench.host.is_subscribed(HostTopic::DomMutations));
        bench.complete(HostRequest::InspectTab, Ok(dom_tree()));
        bench.complete(HostRequest::InspectTab, Ok(dom_tree()));
        let walkers = client.take_packets();
        assert_eq!(walkers.len(), 2);
        assert_eq!(walkers[0], walkers[1]);
    }

    #[test]
    fn navigation_replaces_the_tree() {
        let page = InspectedPage::open();
        let div = page.find("div");
        let highlighter = page.inspector(json!({ "type": "getHighlighterByType", "typeName": "CssGridHighlighter" }));
        let highlighter = highlighter["highlighter"]["actor"].as_str().unwrap();
        page.request(highlighter, json!({ "type": "show", "node": div["actor"] }));
        page.walker(json!({ "type": "pick" }));
        page.bench.host.take_calls();

        page.inspector.on_navigation_started();
        assert_eq!(
            page.client.take_packets(),
            [json!({ "type": "root-destroyed", "node": page.root, "from": page.walker })]
        );
        assert!(!page.bench.host.is_subscribed(HostTopic::NodePicker));
        let calls: Vec<_> = page.bench.host.take_calls().into_iter().map(|call| call.0).collect();
        assert_eq!(
            calls,
            [
                HostCall::ClearNodePicker,
                HostCall::ClearGridHighlight,
                HostCall::ClearHighlightedDomNode,
                HostCall::ClearInspectedDomNode,
            ]
        );
        page.inspector.on_navigation_started();
        assert_eq!(page.client.take_packets(), Vec::<Value>::new());

        let attached = page.walker(json!({ "type": "isInDOMTree", "node": div["actor"] }));
        assert_eq!(attached["attached"], false);
        assert_eq!(page.walker(json!({ "type": "getMutations" }))["mutations"], json!([]));
        assert_eq!(
            page.request(page.root_actor(), json!({ "type": "getUniqueSelector" }))["error"],
            error::UNKNOWN_ACTOR
        );

        // The nodes of the next page may have the same IDs, and still are others.
        page.inspector.on_navigation_finished();
        page.bench.pump();
        let packets = page.client.take_packets();
        assert_eq!(packets.len(), 1);
        assert_eq!(packets[0]["type"], "root-available");
        assert_ne!(packets[0]["node"]["actor"], page.root["actor"]);
        let children = page.walker(json!({ "type": "children", "node": page.root["actor"] }));
        assert_eq!(children["error"], error::UNKNOWN_ACTOR);
    }

    #[test]
    fn a_tree_that_comes_after_the_target_switch_is_ignored() {
        let bench = TestBench::new();
        let client = bench.open(Scope::AllTabs);
        let tab = client.inspected_tab(TAB);
        let inspector = InspectorActor::register(&client.context(), &tab, Weak::new());
        client.send(&json!({ "to": inspector.context.name(), "type": "getWalker" }));
        bench.complete(HostRequest::InspectTab, Ok(dom_tree()));
        client.take_packets();
        inspector.on_navigation_started();
        inspector.on_navigation_finished();
        inspector.context.unregister();
        bench.pump();
        client.take_packets();

        let next_inspector = InspectorActor::register(&client.context(), &tab, Weak::new());
        client.send(&json!({ "to": next_inspector.context.name(), "type": "getWalker" }));
        drop(inspector);
        bench.complete(HostRequest::InspectTab, Ok(dom_tree()));
        assert_eq!(client.take_packets(), Vec::<Value>::new());
        assert!(bench.host.is_subscribed(HostTopic::DomMutations));
        bench.complete(HostRequest::InspectTab, Ok(dom_tree()));
        assert_eq!(client.take_packets().len(), 1);
    }

    #[test]
    fn urls_are_resolved_by_the_document_of_the_node() {
        let page = InspectedPage::open();
        let absolute_url = "https://example.com/app.js";
        page.bench
            .host
            .set_answer(HostRequest::ResolveDomNodeUrl, Ok(json!(absolute_url)));
        let div = page.find("div");
        let reply = page.inspector(json!({ "type": "resolveRelativeURL", "url": "app.js", "node": div["actor"] }));
        assert_eq!(reply["value"], absolute_url);
        page.inspector(json!({ "type": "resolveRelativeURL", "url": "app.js" }));
        let arguments: Vec<_> = page.bench.host.take_requests().into_iter().map(|it| it.2).collect();
        assert_eq!(
            arguments,
            [
                json!({ "nodeId": 4, "url": "app.js" }),
                json!({ "nodeId": null, "url": "app.js" })
            ]
        );
        let error = |packet: Value| page.inspector(packet)["error"].clone();
        assert_eq!(error(json!({ "type": "resolveRelativeURL" })), error::MISSING_PARAMETER);
        assert_eq!(
            error(json!({ "type": "resolveRelativeURL", "url": "a", "node": "nobody" })),
            error::UNKNOWN_ACTOR
        );
        assert_eq!(
            error(json!({ "type": "getHighlighterByType" })),
            error::MISSING_PARAMETER
        );
        assert_eq!(page.inspector(json!({ "type": "supportsHighlighters" }))["value"], true);
    }
}
