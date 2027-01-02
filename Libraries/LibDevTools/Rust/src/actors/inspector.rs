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
        if let Some(page_style) = self.page_style.get() {
            page_style.document_unloaded();
        }
        for highlighter in self.highlighters.borrow().iter().filter_map(Weak::upgrade) {
            highlighter.clear_current_highlight();
        }
        self.tab.reset_selected_node();
    }

    pub fn on_navigation_finished(&self) {
        if let Some(walker) = self.walker() {
            walker.document_loaded();
        }
    }

    fn get_walker(&self, reply: Reply) {
        // NB: The walker is there before the document, so that it hears of each change from then on.
        let walker = self
            .walker
            .get_or_register(|| WalkerActor::register(&self.context, &self.tab));
        if walker.has_document() {
            reply.send(serialize_walker(&walker));
            return;
        }
        walker.load_document(|walker, result| match result {
            Ok(()) => reply.send(serialize_walker(walker)),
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
            "shadow-host": true,
            "children": [
                { "id": 20, "type": "shadow-root", "name": "#shadow-root", "mode": "open" },
                { "type": "pseudo-element", "name": "::before", "parent-id": 4, "pseudo-element": BEFORE },
                { "id": 5, "type": "text", "name": "#text", "text": "Hello" },
                { "id": 6, "type": "comment", "name": "#comment", "data": "Note" },
                { "id": 9, "type": "element", "name": "SECTION", "visible": true, "display": "grid" },
                { "type": "pseudo-element", "name": "::after", "parent-id": 4, "pseudo-element": 0 },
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

    /// The nodes of the tree, each with those above it, from its parent on.
    fn nodes_of(tree: &Value) -> Vec<Vec<&Value>> {
        let mut nodes = Vec::new();
        let mut next_nodes = vec![vec![tree]];
        while let Some(path) = next_nodes.pop() {
            for child in path[0].array("children").collect::<Vec<_>>().into_iter().rev() {
                next_nodes.push([&[child], &path[..]].concat());
            }
            nodes.push(path);
        }
        nodes
    }

    /// The node as the page tells of it, without what is below it.
    pub(crate) fn told(path: &[&Value]) -> Value {
        let mut node = path[0].as_object().unwrap().clone();
        let child_count = path[0].array("children").count();
        node.remove("children");
        if !node.contains_key("pseudo-element") {
            node.insert("child-count".to_owned(), child_count.into());
            if let Some(parent) = path.get(1) {
                node.insert("parent-id".to_owned(), parent["id"].clone());
            }
        }
        node.into()
    }

    /// What a page with that tree answers to a request about it. Its selectors are the names of elements.
    pub(crate) fn answer_from(tree: &Value, request: &Value) -> Value {
        let nodes = nodes_of(tree);
        let is_node = |path: &&Vec<&Value>| path[0]["id"] == request["node"] && request["node"].is_i64();
        let with_ancestors = |path: &[&Value]| {
            let ancestors: Vec<_> = (1..path.len()).map(|index| told(&path[index..])).collect();
            json!({ "node": told(path), "ancestors": ancestors })
        };
        let kind = request["type"].as_str().unwrap();
        match kind {
            "root" => return with_ancestors(&nodes[0]),
            "search" => {
                let text = request["text"].as_str().unwrap();
                let found = nodes.iter().filter(|path| path[0].to_string().contains(text));
                let found: Vec<_> = found.filter_map(|path| path[0].get("id")).collect();
                return json!({ "count": found.len(), "nodes": found });
            }
            _ => {}
        }
        let Some(path) = nodes.iter().find(is_node) else {
            return json!({ "error": "noSuchNode" });
        };
        match kind {
            "node" => with_ancestors(path),
            "children" => {
                let children = path[0].array("children").collect::<Vec<_>>();
                let maximum_count = request.integer("maximumCount").unwrap_or(children.len());
                let around = request.get("around");
                let around = around.and_then(|around| children.iter().position(|child| child["id"] == *around));
                let start = around.map_or(0, |around| around.saturating_sub(maximum_count / 2));
                let shown = children.iter().skip(start).take(maximum_count);
                let shown: Vec<_> = shown.map(|child| told(&[&[*child], &path[..]].concat())).collect();
                json!({ "count": children.len(), "start": start, "nodes": shown })
            }
            "nextSibling" | "previousSibling" => {
                let Some(parent) = path.get(1) else {
                    return json!({ "node": null });
                };
                let siblings = parent.array("children").collect::<Vec<_>>();
                let index = siblings.iter().position(|sibling| *sibling == path[0]).unwrap();
                let index = index.checked_add_signed(if kind == "nextSibling" { 1 } else { -1 });
                let sibling = index.and_then(|index| siblings.get(index));
                json!({ "node": sibling.map(|sibling| told(&[sibling, *parent])) })
            }
            "querySelector" => {
                let selector = request["selector"].as_str().unwrap();
                if selector.contains('!') {
                    return json!({ "error": "invalidSelector" });
                }
                let found = nodes.iter().find(|found| {
                    let is_below = found[1..].iter().any(|ancestor| *ancestor == path[0]);
                    is_below
                        && found[0]
                            .string("name")
                            .is_some_and(|name| name.eq_ignore_ascii_case(selector))
                });
                found.map_or(json!({ "node": null }), |found| with_ancestors(found))
            }
            _ => json!({ "error": "invalidRequest" }),
        }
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
            let tree = dom_tree();
            bench.host.set_page(move |request| answer_from(&tree, request));
            let walker = client.request(json!({ "to": inspector.context.name(), "type": "getWalker" }));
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
    use super::test_support::{InspectedPage, answer_from, dom_tree};
    use super::*;
    use crate::fake_host::{TAB, TestBench};
    use crate::host::{HostCall, HostRequest, HostTopic};
    use crate::scope::Scope;

    fn root_answer() -> Value {
        answer_from(&dom_tree(), &json!({ "type": "root" }))
    }

    #[test]
    fn there_is_one_walker() {
        let page = InspectedPage::open();
        let walker = page.inspector(json!({ "type": "getWalker" }));
        assert_eq!(walker["walker"], json!({ "actor": page.walker, "root": page.root }));
        assert!(page.bench.host.take_requests().is_empty());
    }

    #[test]
    fn a_page_without_a_document_has_no_walker() {
        let bench = TestBench::new();
        let client = bench.open(Scope::AllTabs);
        let inspector = InspectorActor::register(&client.context(), &client.inspected_tab(TAB), Weak::new());
        let request = || client.request(json!({ "to": inspector.context.name(), "type": "getWalker" }));
        for answer in [
            json!(null),
            json!({}),
            json!({ "node": "text" }),
            json!({ "node": { "type": "document", "name": "#document" } }),
            json!({ "node": { "id": 1, "type": "document" } }),
            json!({ "error": "invalidRequest" }),
        ] {
            bench.host.set_answer(HostRequest::AnswerRequest, Ok(answer));
            assert_eq!(request()["error"], error::UNKNOWN_ERROR);
        }
        bench
            .host
            .set_answer(HostRequest::AnswerRequest, Err("The tab is gone"));
        assert_eq!(request()["message"], "The tab is gone");
        bench.host.set_answer(HostRequest::AnswerRequest, Ok(root_answer()));
        assert!(request()["walker"]["root"].is_object());
    }

    #[test]
    fn changes_are_heard_of_from_before_the_document_comes() {
        let bench = TestBench::new();
        let client = bench.open(Scope::AllTabs);
        let inspector = InspectorActor::register(&client.context(), &client.inspected_tab(TAB), Weak::new());
        let get_walker = json!({ "to": inspector.context.name(), "type": "getWalker" });
        client.send(&get_walker);
        client.send(&get_walker);
        assert!(bench.host.is_subscribed(HostTopic::DomChanges));
        bench.complete(HostRequest::AnswerRequest, Ok(root_answer()));
        bench.complete(HostRequest::AnswerRequest, Ok(root_answer()));
        let walkers = client.take_packets();
        assert_eq!(walkers.len(), 2);
        assert_eq!(walkers[0], walkers[1]);
    }

    #[test]
    fn navigation_replaces_the_document() {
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
    fn a_document_that_comes_after_the_target_switch_is_ignored() {
        let bench = TestBench::new();
        let client = bench.open(Scope::AllTabs);
        let tab = client.inspected_tab(TAB);
        let inspector = InspectorActor::register(&client.context(), &tab, Weak::new());
        client.send(&json!({ "to": inspector.context.name(), "type": "getWalker" }));
        bench.complete(HostRequest::AnswerRequest, Ok(root_answer()));
        client.take_packets();
        inspector.on_navigation_started();
        inspector.on_navigation_finished();
        inspector.context.unregister();
        bench.pump();
        client.take_packets();

        let next_inspector = InspectorActor::register(&client.context(), &tab, Weak::new());
        client.send(&json!({ "to": next_inspector.context.name(), "type": "getWalker" }));
        drop(inspector);
        bench.complete(HostRequest::AnswerRequest, Ok(root_answer()));
        assert_eq!(client.take_packets(), Vec::<Value>::new());
        assert!(bench.host.is_subscribed(HostTopic::DomChanges));
        bench.complete(HostRequest::AnswerRequest, Ok(root_answer()));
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
