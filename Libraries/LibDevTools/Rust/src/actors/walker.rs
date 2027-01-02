/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::mem;
use std::rc::{Rc, Weak};

use libwebcommon_rust::json::{Members, integer};
use serde_json::{Value, json};

use crate::actor::{Actor, ActorContext, ActorSlot, weak_callback};
use crate::actors::accessibility_node::AccessibilityNodeActor;
use crate::actors::layout_inspector::{FlexItemActor, FlexboxActor, GridActor, LayoutInspectorActor};
use crate::actors::node::NodeActor;
use crate::actors::node_list::NodeListActor;
use crate::dom_nodes::{DomChanges, DomNode, DomNodeKind, KnownNodes, read_nodes};
use crate::host::dom::{NodeIdentifier, NodePickerEvent, NodePickerEventType};
use crate::host::{InspectedTab, NodeId, Subscription};
use crate::json::Object;
use crate::node_tree::identifier_of;
use crate::reply::{IntoObject, Reply, Request, error};

/// More results of a search than anyone goes through.
const MAXIMUM_LIST_LENGTH: usize = 10_000;

/// The DOM tree of the page, which the page tells of as the client asks for it. Each node gets its actor once the client
/// is told of the node. So a node without one is of no interest to the client, and neither is what happens to it.
pub struct WalkerActor {
    context: Rc<ActorContext>,
    tab: InspectedTab,
    /// Nothing between two pages.
    root: RefCell<Option<DomNode>>,
    /// Counts the documents, so that an answer of the last one is told from those of this one.
    document: Cell<u64>,
    nodes: RefCell<KnownNodes>,
    /// The nodes that left the page since the client last asked for the changes, and those that it heard of then. It
    /// may still ask about the latter until it asks for the changes again.
    gone_nodes: RefCell<HashSet<NodeIdentifier>>,
    announced_gone_nodes: RefCell<HashSet<NodeIdentifier>>,
    node_lists: RefCell<Vec<Weak<NodeListActor>>>,
    layout_inspector: ActorSlot<LayoutInspectorActor>,
    dom_changes: RefCell<Subscription>,
    /// The changes that the client has yet to ask for.
    pending_changes: RefCell<DomChanges>,
    has_announced_changes: Cell<bool>,
    /// The node picker is on for as long as this is there.
    node_picker: RefCell<Option<Subscription>>,
    /// Counts the times that the picker started.
    node_picker_generation: Cell<u64>,
    picker_hovered_node: Cell<Option<NodeId>>,
}

impl WalkerActor {
    /// The walker has no document to begin with.
    pub fn register(parent: &Rc<ActorContext>, tab: &InspectedTab) -> Rc<Self> {
        let walker = parent.register_child("walker", |context| Self {
            context,
            tab: tab.clone(),
            root: RefCell::default(),
            document: Cell::new(0),
            nodes: RefCell::default(),
            gone_nodes: RefCell::default(),
            announced_gone_nodes: RefCell::default(),
            node_lists: RefCell::default(),
            layout_inspector: ActorSlot::default(),
            dom_changes: RefCell::default(),
            pending_changes: RefCell::default(),
            has_announced_changes: Cell::new(false),
            node_picker: RefCell::default(),
            node_picker_generation: Cell::default(),
            picker_hovered_node: Cell::new(None),
        });
        let dom_changes = tab.listen_for_dom_changes(weak_callback(&walker, |walker, changes| {
            walker.did_change_dom(changes);
        }));
        drop(walker.dom_changes.replace(dom_changes));
        walker
    }

    // --- The document

    pub fn has_document(&self) -> bool {
        self.root.borrow().is_some()
    }

    /// Asks for the document of the page, and calls `on_loaded` with whether there is one or what is wrong.
    pub fn load_document(self: &Rc<Self>, on_loaded: impl FnOnce(&Rc<Self>, Result<(), String>) + 'static) {
        let walker = self.clone();
        self.tab
            .answer_request(&json!({ "type": "root" }), move |answer| match answer {
                // NB: Another request may have brought it meanwhile.
                Ok(_) if walker.has_document() => on_loaded(&walker, Ok(())),
                Ok(mut answer) => {
                    let root = answer.get_mut("node").map(Value::take).and_then(DomNode::read);
                    let result = match root {
                        Some(root) => {
                            walker.set_root(root);
                            Ok(())
                        }
                        None => Err("No page to inspect".to_owned()),
                    };
                    on_loaded(&walker, result);
                }
                Err(error) => on_loaded(&walker, Err(error.message)),
            });
    }

    fn set_root(&self, root: DomNode) {
        self.clear_document();
        self.root.replace(Some(root));
    }

    pub fn document_unloaded(self: &Rc<Self>) {
        if !self.has_document() {
            return;
        }
        let root = self.serialize_root();
        self.clear_document();
        self.context.emit(json!({ "type": "root-destroyed", "node": root }));
    }

    pub fn document_loaded(self: &Rc<Self>) {
        // What is there is of the last page, if nobody said that it went away.
        self.clear_document();
        self.load_document(|walker, result| {
            if result.is_ok() && walker.context.is_registered() {
                walker
                    .context
                    .emit(json!({ "type": "root-available", "node": walker.serialize_root() }));
            }
        });
    }

    fn clear_document(&self) {
        self.stop_node_picker();
        self.document.set(self.document.get() + 1);
        self.pending_changes.borrow_mut().clear();
        self.has_announced_changes.set(false);
        self.gone_nodes.take();
        self.announced_gone_nodes.take();
        let nodes = self.nodes.borrow_mut().take_all();
        for node in nodes {
            node.context().unregister();
        }
        for list in self.node_lists.take().iter().filter_map(Weak::upgrade) {
            list.context().unregister();
        }
        self.root.take();
    }

    fn is_root(&self, node: NodeIdentifier) -> bool {
        self.root.borrow().as_ref().is_some_and(|root| root.identifier == node)
    }

    /// The node of the actor, whose name may come from the client, unless it is one of the last page. Whether this page
    /// still has it, only the page knows.
    pub fn node(&self, actor: &str) -> Option<NodeIdentifier> {
        let actor = self.context.actor::<NodeActor>(actor)?;
        let identifier = actor.identifier();
        // NB: The actors of the last page are still registered for a moment, and the IDs of its nodes may come back.
        let is_current = Rc::ptr_eq(&self.nodes.borrow().actor(identifier)?, &actor);
        is_current.then_some(identifier)
    }

    /// The node of the actor. Replies if there is none.
    fn find_node(&self, actor: &str, reply: Reply) -> Option<(Reply, NodeIdentifier)> {
        let Some(node) = self.node(actor) else {
            reply.unknown_actor(actor);
            return None;
        };
        Some((reply, node))
    }

    /// The node of the actor, which has to be one of the DOM. Replies if there is none.
    pub fn find_dom_node(&self, actor: &str, reply: Reply) -> Option<(Reply, NodeId)> {
        let (reply, node) = self.find_node(actor, reply)?;
        // NB: A pseudo-element has the ID of the element that it belongs to, which is not what the client means.
        if node.pseudo_element.is_some() {
            reply.wrong_state("Not available for a pseudo-element");
            return None;
        }
        Some((reply, node.id))
    }

    /// As `find_node()`, for the node that a parameter names.
    fn required_node(&self, data: &Object, parameter: &str, reply: Reply) -> Option<(Reply, NodeIdentifier)> {
        let actor = reply.required::<&str>(data, parameter)?;
        self.find_node(actor, reply)
    }

    /// As `find_dom_node()`, for the node that a parameter names.
    fn required_dom_node(&self, data: &Object, parameter: &str, reply: Reply) -> Option<(Reply, NodeId)> {
        let actor = reply.required::<&str>(data, parameter)?;
        self.find_dom_node(actor, reply)
    }

    /// The name of the actor of the DOM node, which the page named. The client may not know of the node yet.
    pub fn actor_name_for(self: &Rc<Self>, node: NodeId) -> String {
        self.actor_name(NodeIdentifier::of_dom_node(node))
    }

    fn actor_name(self: &Rc<Self>, node: NodeIdentifier) -> String {
        if let Some(actor) = self.nodes.borrow().actor(node) {
            return actor.context().name().to_owned();
        }
        let actor = NodeActor::register(&self.context, &self.tab, node, Rc::downgrade(self));
        self.nodes.borrow_mut().add(node, &actor);
        actor.context().name().to_owned()
    }

    // --- Asking the page

    /// Lets the page answer the request, and calls `on_answer` with that. Replies if there is no answer, or if the page
    /// went away meanwhile.
    fn ask(self: &Rc<Self>, request: &Value, reply: Reply, on_answer: impl FnOnce(&Rc<Self>, Object, Reply) + 'static) {
        let walker = self.clone();
        let document = self.document.get();
        self.tab.answer_request(request, move |answer| match answer {
            Ok(answer) if walker.document.get() == document => on_answer(&walker, answer, reply),
            Ok(_) => reply.fail(error::UNKNOWN_ACTOR, "The page went away"),
            Err(error) => reply.refuse(&error),
        });
    }

    /// Asks for the node as it is now, and for those above it from its parent on.
    pub fn ask_for_node(
        self: &Rc<Self>,
        node: NodeId,
        reply: Reply,
        on_answer: impl FnOnce(&Rc<Self>, DomNode, Vec<DomNode>, Reply) + 'static,
    ) {
        self.ask(
            &json!({ "type": "node", "node": node }),
            reply,
            |walker, mut answer, reply| match answer.get_mut("node").map(Value::take).and_then(DomNode::read) {
                Some(node) => on_answer(walker, node, read_nodes(&mut answer, "ancestors"), reply),
                None => reply.fail(error::UNKNOWN_ERROR, "The page does not have this node any more"),
            },
        );
    }

    // --- Serialization

    /// The root, or null between two pages.
    pub fn serialize_root(self: &Rc<Self>) -> Value {
        let root = self.root.borrow();
        root.as_ref().map_or(Value::Null, |root| self.serialize_node(root))
    }

    /// The form of the node, which the client knows from now on.
    fn serialize_node(self: &Rc<Self>, node: &DomNode) -> Value {
        let identifier = node.identifier;
        let actor = self.actor_name(identifier);
        let parent = node.parent.map(|parent| self.actor_name(parent));
        let is_pseudo_element = node.kind == DomNodeKind::PseudoElement;
        let is_named = |name: &str| is_pseudo_element && node.name == name;
        let is_visible = {
            let mut nodes = self.nodes.borrow_mut();
            nodes.update(node);
            // NB: The page tells nothing but the name of a pseudo-element.
            match node.parent {
                Some(parent) if is_pseudo_element => nodes.is_visible(parent),
                _ => node.is_visible,
            }
        };
        self.gone_nodes.borrow_mut().remove(&identifier);
        self.announced_gone_nodes.borrow_mut().remove(&identifier);
        let is_top_level_document = self.is_root(identifier);
        let attributes = node
            .attributes
            .iter()
            .map(|(name, value)| json!({ "name": name, "value": value }));

        let mut form = json!({
            "actor": actor,
            "attrs": attributes.collect::<Vec<_>>(),
            "baseURI": self.tab.url(),
            "causesOverflow": false,
            "containerType": null,
            "displayName": node.display_name(),
            "displayType": node.display.as_deref().unwrap_or("block"),
            "hasEventListeners": false,
            "isAfterPseudoElement": is_named("::after"),
            "isAnonymous": false,
            "isBeforePseudoElement": is_named("::before"),
            "isDirectShadowHostChild": null,
            "isDisplayed": is_visible && !is_top_level_document,
            "isInHTMLDocument": true,
            "isMarkerPseudoElement": is_named("::marker"),
            "isNativeAnonymous": false,
            "isPseudoElement": is_pseudo_element,
            "isScrollable": node.is_scrollable,
            "isShadowHost": node.is_shadow_host,
            "isShadowRoot": node.kind == DomNodeKind::ShadowRoot,
            "isTopLevelDocument": is_top_level_document,
            "nodeName": node.name,
            "nodeType": if is_pseudo_element { ELEMENT_NODE } else { node.node_type },
            "nodeValue": node.value,
            "numChildren": node.child_count,
            "shadowRootMode": node.shadow_root_mode,
            "traits": {},
            "namespaceURI": node.namespace(),
        })
        .into_object();
        if let Some(parent) = parent {
            form.insert("parent".to_owned(), parent.into());
        }
        Value::Object(form)
    }

    fn serialize_nodes<'a>(self: &Rc<Self>, nodes: impl IntoIterator<Item = &'a DomNode>) -> Vec<Value> {
        nodes.into_iter().map(|node| self.serialize_node(node)).collect()
    }

    /// The node, and the nodes above it, which the client may not know of yet.
    pub fn serialize_disconnected_node(self: &Rc<Self>, node: &DomNode, ancestors: &[DomNode]) -> Value {
        let parents = ancestors.iter().filter(|ancestor| !self.is_root(ancestor.identifier));
        json!({
            "node": self.serialize_node(node),
            "newParents": self.serialize_nodes(parents),
        })
    }

    // --- Requests

    /// Replies with the sibling of the node that the request names, or null.
    fn sibling(self: &Rc<Self>, kind: &str, data: &Object, reply: Reply) {
        let Some((reply, node)) = self.required_dom_node(data, "node", reply) else {
            return;
        };
        self.ask(
            &json!({ "type": kind, "node": node }),
            reply,
            |walker, answer, reply| reply.send(json!({ "node": walker.serialize_answered_node(answer) })),
        );
    }

    /// The node that an answer has, or null.
    fn serialize_answered_node(self: &Rc<Self>, mut answer: Object) -> Value {
        let node = answer.get_mut("node").map(Value::take).and_then(DomNode::read);
        node.map_or(Value::Null, |node| self.serialize_node(&node))
    }

    fn children(self: &Rc<Self>, data: &Object, reply: Reply) {
        let Some((reply, node)) = self.required_node(data, "node", reply) else {
            return;
        };
        if node.pseudo_element.is_some() {
            reply.send(json!({ "hasFirst": true, "hasLast": true, "nodes": [] }));
            return;
        }
        let mut request = json!({ "type": "children", "node": node.id });
        if let Some(maximum_count) = data.integer::<usize>("maxNodes").filter(|count| *count > 0) {
            request["maximumCount"] = maximum_count.into();
        }
        let center = data.string("center").and_then(|center| self.node(center));
        if let Some(center) = center.filter(|center| center.pseudo_element.is_none()) {
            request["around"] = center.id.into();
        }
        self.ask(&request, reply, |walker, mut answer, reply| {
            let nodes = read_nodes(&mut answer, "nodes");
            let start = answer.integer::<usize>("start").unwrap_or(0);
            let count = answer.integer::<usize>("count").unwrap_or(0);
            reply.send(json!({
                "hasFirst": start == 0,
                "hasLast": start.saturating_add(nodes.len()) >= count,
                "nodes": walker.serialize_nodes(&nodes),
            }));
        });
    }

    /// Replies with those of the nodes with the IDs that are children of a node, each with the one before it. This is no
    /// request of Firefox. The IDs are those that a change lists as added.
    fn child_places(self: &Rc<Self>, data: &Object, reply: Reply) {
        let Some(ids) = reply.required::<&Vec<Value>>(data, "ids") else {
            return;
        };
        let ids: Vec<NodeId> = ids.iter().filter_map(integer).collect();
        let Some((reply, node)) = self.required_dom_node(data, "node", reply) else {
            return;
        };
        let request = json!({ "type": "childPlaces", "node": node, "ids": ids });
        self.ask(&request, reply, |walker, mut answer, reply| {
            let places = match answer.get_mut("places").map(Value::take) {
                Some(Value::Array(places)) => places,
                _ => Vec::new(),
            };
            let places = places.into_iter().filter_map(|mut place| {
                let node = DomNode::read(place.get_mut("node")?.take())?;
                let previous = place.get("previous").and_then(Value::as_object);
                // NB: A node that the client was not told of gets no actor for this, as it can not be in its list.
                let previous_actor = previous
                    .and_then(identifier_of)
                    .and_then(|previous| walker.nodes.borrow().actor(previous));
                Some(json!({
                    "node": walker.serialize_node(&node),
                    "previous": previous_actor.map(|actor| actor.context().name().to_owned()),
                    "isFirst": previous.is_none(),
                }))
            });
            let places: Vec<_> = places.collect();
            reply.send(json!({ "places": places, "count": answer.integer::<usize>("count") }));
        });
    }

    /// Inserts nodes into a parent: those of "html", or one with the data "text" or "comment". They come before the
    /// "sibling" or at the end, or take the place of the "replaced" one. Replies with the new nodes. This is no request of
    /// Firefox, which only ever replaces nodes and adds empty elements.
    fn insert_nodes(self: &Rc<Self>, data: &Object, mut reply: Reply) {
        let mut request = json!({ "type": "insertNodes" });
        for (parameter, is_required) in [("parent", true), ("sibling", false), ("replaced", false)] {
            if !is_required && data.string(parameter).is_none() {
                continue;
            }
            let Some((next_reply, node)) = self.required_dom_node(data, parameter, reply) else {
                return;
            };
            reply = next_reply;
            request[parameter] = node.into();
        }
        for content in ["html", "text", "comment"] {
            if let Some(content_data) = data.string(content) {
                request[content] = content_data.into();
            }
        }
        self.ask(&request, reply, |walker, mut answer, reply| {
            let nodes = read_nodes(&mut answer, "nodes");
            reply.send(json!({ "nodes": walker.serialize_nodes(&nodes) }));
        });
    }

    fn query_selector(self: &Rc<Self>, data: &Object, reply: Reply) {
        let Some(selector) = reply.required::<&str>(data, "selector") else {
            return;
        };
        let Some((reply, ancestor)) = self.required_dom_node(data, "node", reply) else {
            return;
        };
        let request = json!({ "type": "querySelector", "node": ancestor, "selector": selector });
        self.ask(&request, reply, move |walker, mut answer, reply| {
            let mut response = Object::new();
            if let Some(node) = answer.get_mut("node").map(Value::take).and_then(DomNode::read) {
                response.insert("node".to_owned(), walker.serialize_node(&node));
                let ancestor = NodeIdentifier::of_dom_node(ancestor);
                let ancestors = read_nodes(&mut answer, "ancestors");
                let new_parents = ancestors
                    .iter()
                    .take_while(|parent| parent.identifier != ancestor && !walker.is_root(parent.identifier));
                let new_parents = walker.serialize_nodes(new_parents);
                if !new_parents.is_empty() {
                    response.insert("newParents".to_owned(), new_parents.into());
                }
            }
            reply.send(response);
        });
    }

    fn search(self: &Rc<Self>, data: &Object, reply: Reply) {
        let Some(query) = reply.required::<&str>(data, "query") else {
            return;
        };
        let request = json!({ "type": "search", "text": query, "maximumCount": MAXIMUM_LIST_LENGTH });
        self.ask(&request, reply, |walker, answer, reply| {
            let nodes: Vec<NodeId> = answer.array("nodes").filter_map(integer).collect();
            let list = NodeListActor::register(&walker.context, Rc::downgrade(walker), nodes);
            {
                let mut lists = walker.node_lists.borrow_mut();
                lists.retain(|list| list.strong_count() > 0);
                lists.push(Rc::downgrade(&list));
            }
            reply.send(json!({ "list": { "list": list.serialize_list(), "metadata": [] } }));
        });
    }

    fn insert_adjacent_html(self: &Rc<Self>, data: &Object, reply: Reply) {
        // FIXME: This message also contains `value` and `position` parameters, containing the HTML to insert and the
        //        location to insert it. For the "Create New Node" action, this is always "<div></div>" and "beforeEnd",
        //        which is exactly what our WebView implementation currently supports.
        let Some((reply, node)) = self.required_dom_node(data, "node", reply) else {
            return;
        };
        let walker = self.clone();
        self.tab.create_child_element(node, move |node| match node {
            Ok(node) => walker.ask_for_node(node, reply, |walker, node, _, reply| {
                reply.send(json!({ "newParents": [], "nodes": [walker.serialize_node(&node)] }));
            }),
            Err(message) => reply.fail(error::UNKNOWN_ERROR, &message),
        });
    }

    fn insert_before(self: &Rc<Self>, data: &Object, reply: Reply) {
        let Some((reply, node)) = self.required_dom_node(data, "node", reply) else {
            return;
        };
        let Some((reply, parent)) = self.required_dom_node(data, "parent", reply) else {
            return;
        };
        let (reply, sibling) = match data.string("sibling") {
            Some(sibling) => {
                let Some((reply, sibling)) = self.find_node(sibling, reply) else {
                    return;
                };
                (reply, Some(sibling))
            }
            None => (reply, None),
        };
        match sibling {
            Some(sibling) if is_generated(sibling, self.nodes.borrow().kind(sibling)) => {
                // NB: Those that the DOM does not count among the children are the first ones, and `::after`.
                let request = json!({ "type": "children", "node": parent, "maximumCount": 16 });
                self.ask(&request, reply, move |walker, mut answer, reply| {
                    let children = read_nodes(&mut answer, "nodes");
                    let next = children
                        .iter()
                        .skip_while(|child| child.identifier != sibling)
                        .find(|child| !is_generated(child.identifier, child.kind));
                    let next = next.map(|child| child.identifier.id);
                    walker.tab.insert_dom_node_before(node, parent, next, reply.or_done());
                });
            }
            sibling => {
                let sibling = sibling.map(|sibling| sibling.id);
                self.tab.insert_dom_node_before(node, parent, sibling, reply.or_done());
            }
        }
    }

    fn remove_node(self: &Rc<Self>, data: &Object, reply: Reply) {
        let Some((reply, node)) = self.required_dom_node(data, "node", reply) else {
            return;
        };
        if self.is_root(NodeIdentifier::of_dom_node(node)) {
            reply.wrong_state("Not available for the document");
            return;
        }
        let request = json!({ "type": "nextSibling", "node": node });
        self.ask(&request, reply, move |walker, answer, reply| {
            let next_sibling = walker.serialize_answered_node(answer);
            walker
                .tab
                .remove_dom_node(node, reply.with(move |_| json!({ "nextSibling": next_sibling })));
        });
    }

    fn parent_grid(self: &Rc<Self>, data: &Object, reply: Reply) {
        let Some((reply, node)) = self.required_node(data, "node", reply) else {
            return;
        };
        let is_pseudo_element = node.pseudo_element.is_some();
        self.ask_for_node(node.id, reply, move |walker, node, ancestors, reply| {
            let element = is_pseudo_element.then_some(&node);
            let grid = nearest_grid(element.into_iter().chain(&ancestors));
            reply.send(json!({ "node": grid.map(|grid| walker.serialize_node(grid)) }));
        });
    }

    fn is_in_dom_tree(self: &Rc<Self>, data: &Object, reply: Reply) {
        let Some(actor) = reply.required::<&str>(data, "node") else {
            return;
        };
        let Some(node) = self.node(actor) else {
            reply.send(json!({ "attached": false }));
            return;
        };
        self.tab
            .answer_request(&json!({ "type": "node", "node": node.id }), move |answer| {
                reply.send(json!({ "attached": answer.is_ok() }));
            });
    }

    fn node_from_content_dom_reference(self: &Rc<Self>, data: &Object, reply: Reply) {
        let Some(reference) = reply.required::<&Object>(data, "contentDomReference") else {
            return;
        };
        let is_in_tab = reference.integer("browsingContextId") == Some(self.tab.id());
        let Some(node) = reference.integer("id").filter(|_| is_in_tab) else {
            reply.send(json!({ "nodeFront": null }));
            return;
        };
        self.find_element(node, move |_, element| {
            reply.send(json!({ "nodeFront": element.map(|element| element.1) }));
        });
    }

    /// The reverse of `node_from_content_dom_reference`, for the client that shows which layer an element is on.
    fn content_dom_references(&self, data: &Object, reply: Reply) {
        let Some(nodes) = reply.required::<&Vec<Value>>(data, "nodes") else {
            return;
        };
        let references: Vec<_> = nodes
            .iter()
            .map(|actor| {
                let node = self.node(actor.as_str()?)?;
                Some(json!({ "browsingContextId": self.tab.id(), "id": node.id }))
            })
            .collect();
        reply.send(json!({ "references": references }));
    }

    fn node_from_actor(self: &Rc<Self>, data: &Object, reply: Reply) {
        let Some(path) = reply.required::<&Vec<Value>>(data, "path") else {
            return;
        };
        let Some(actor) = reply.required::<&str>(data, "actorID") else {
            return;
        };
        let path: Vec<_> = path.iter().map(Value::as_str).collect();
        let node = match path[..] {
            [Some("rawAccessible"), Some("DOMNode")] => self
                .context
                .actor::<AccessibilityNodeActor>(actor)
                .map(|actor| actor.identifier().id),
            // Firefox asks for this on layout actors when the form did not include a containerNodeActorID.
            [Some("containerEl")] => {
                let grid = self.context.actor::<GridActor>(actor);
                let flexbox = self.context.actor::<FlexboxActor>(actor);
                grid.map(|grid| grid.container())
                    .or_else(|| flexbox.map(|flexbox| flexbox.container()))
            }
            // Firefox asks for this on a flex item when the form did not include a nodeActorID.
            [Some("element")] => self.context.actor::<FlexItemActor>(actor).map(|item| item.node()),
            _ => {
                reply.fail(
                    "unrecognizedNodePath",
                    &format!(
                        "Unrecognized or missing path for getNodeFromActor: '{}'",
                        Value::Object(data.clone())
                    ),
                );
                return;
            }
        };
        let Some(node) = node else {
            reply.unknown_actor(actor);
            return;
        };
        self.ask_for_node(node, reply, |walker, node, ancestors, reply| {
            reply.send(json!({ "node": walker.serialize_disconnected_node(&node, &ancestors) }));
        });
    }

    // --- Changes

    fn did_change_dom(self: &Rc<Self>, changes: Vec<Value>) {
        // NB: Of what comes between two pages, the next document already has what matters.
        if !self.has_document() {
            return;
        }
        let mut did_change = false;
        for change in changes {
            let Value::Object(mut change) = change else {
                continue;
            };
            let Some(target) = change.get_mut("target").map(Value::take).and_then(DomNode::read) else {
                continue;
            };
            if !self.nodes.borrow().contains(target.identifier) {
                continue;
            }
            self.nodes.borrow_mut().update(&target);
            if change.string("type") == Some("childList") {
                self.move_nodes(&change, target.identifier);
            }
            if let Some(root) = self.root.borrow_mut().as_mut()
                && root.identifier == target.identifier
            {
                root.child_count = target.child_count;
            }
            did_change |= self
                .pending_changes
                .borrow_mut()
                .note(change, target, &self.nodes.borrow());
        }
        if self.pending_changes.borrow().are_too_many() {
            self.document_unloaded();
            self.document_loaded();
            return;
        }
        if did_change && !self.has_announced_changes.replace(true) {
            self.context.emit(json!({ "type": "newMutations" }));
        }
    }

    /// Notes where the nodes went that came to the target or left it.
    fn move_nodes(&self, change: &Object, target: NodeIdentifier) {
        let mut nodes = self.nodes.borrow_mut();
        let mut gone_nodes = self.gone_nodes.borrow_mut();
        // NB: Only a page that lies says that the document moved.
        let is_movable = |node: &NodeIdentifier| !self.is_root(*node);
        for node in nodes.listed_in(change, "added").into_iter().filter(is_movable) {
            nodes.set_parent(node, Some(target));
            gone_nodes.remove(&node);
            self.announced_gone_nodes.borrow_mut().remove(&node);
        }
        for node in nodes.listed_in(change, "removed").into_iter().filter(is_movable) {
            // NB: It may have come to its next place already.
            if nodes.parent(node) == Some(target) {
                gone_nodes.insert(node);
            }
        }
    }

    fn take_changes(&self) -> Vec<Value> {
        self.has_announced_changes.set(false);
        for node in self.announced_gone_nodes.take() {
            let actors = self.nodes.borrow_mut().take(node);
            for actor in actors {
                actor.context().unregister();
            }
        }
        self.announced_gone_nodes
            .replace(mem::take(&mut self.gone_nodes.borrow_mut()));
        self.pending_changes.borrow_mut().take(&self.nodes.borrow())
    }

    // --- The node picker

    fn start_node_picker(self: &Rc<Self>) {
        self.picker_hovered_node.set(None);
        self.node_picker_generation.update(|generation| generation + 1);
        let node_picker = self.tab.start_node_picker(weak_callback(self, |walker, event| {
            walker.did_use_node_picker(event);
        }));
        drop(self.node_picker.replace(Some(node_picker)));
    }

    fn stop_node_picker(&self) {
        let node_picker = self.node_picker.take();
        if node_picker.is_some() {
            drop(node_picker);
            self.clear_node_picker();
        }
    }

    fn clear_node_picker(&self) {
        self.tab.clear_node_picker();
        self.picker_hovered_node.set(None);
    }

    /// Calls `on_found` with the element that the node is or is in, and its form, or nothing if the page has none.
    // NB: To match Firefox, text nodes cannot be picked, but the nearest element above them.
    fn find_element(
        self: &Rc<Self>,
        node: NodeId,
        on_found: impl FnOnce(&Rc<Self>, Option<(NodeIdentifier, Value)>) + 'static,
    ) {
        let walker = self.clone();
        let document = self.document.get();
        self.tab
            .answer_request(&json!({ "type": "node", "node": node }), move |answer| {
                let Ok(mut answer) = answer.map_err(|_| ()) else {
                    return on_found(&walker, None);
                };
                if walker.document.get() != document {
                    return on_found(&walker, None);
                }
                let node = answer.get_mut("node").map(Value::take).and_then(DomNode::read);
                let mut nodes: Vec<_> = node.into_iter().collect();
                nodes.extend(read_nodes(&mut answer, "ancestors"));
                let place = nodes.iter().position(|node| node.kind == DomNodeKind::Element);
                let element = place.map(|place| {
                    let form = walker.serialize_disconnected_node(&nodes[place], &nodes[place + 1..]);
                    (nodes[place].identifier, form)
                });
                on_found(&walker, element);
            });
    }

    fn did_use_node_picker(self: &Rc<Self>, event: NodePickerEvent) {
        let kind = match event.event_type {
            NodePickerEventType::Canceled => {
                self.stop_node_picker();
                self.context.emit(json!({ "type": "pickerNodeCanceled" }));
                return;
            }
            NodePickerEventType::Hovered => "pickerNodeHovered",
            NodePickerEventType::Picked => "pickerNodePicked",
            NodePickerEventType::Previewed => "pickerNodePreviewed",
        };
        let is_hover = event.event_type == NodePickerEventType::Hovered;
        let Some(node) = event.node_id.filter(|node| *node != 0) else {
            if is_hover {
                self.clear_node_picker();
            }
            return;
        };
        let generation = self.node_picker_generation.get();
        self.find_element(node, move |walker, element| {
            let Some((element, form)) = element else {
                return;
            };
            if walker.node_picker.borrow().is_none() || walker.node_picker_generation.get() != generation {
                return;
            }
            if is_hover {
                if walker.picker_hovered_node.replace(Some(element.id)) == Some(element.id) {
                    return;
                }
                walker.tab.highlight_dom_node(element);
            }
            walker.context.emit(json!({ "type": kind, "node": form }));
            if event.event_type == NodePickerEventType::Picked {
                walker.stop_node_picker();
            }
        });
    }
}

const ELEMENT_NODE: u16 = 1;

/// Whether the node is listed among the children of its parent, but is none of them in the DOM.
fn is_generated(node: NodeIdentifier, kind: DomNodeKind) -> bool {
    node.pseudo_element.is_some() || kind == DomNodeKind::ShadowRoot
}

/// The grid that the first of the nodes, which each contain the one before, is the first box in.
fn nearest_grid<'a>(ancestors: impl Iterator<Item = &'a DomNode>) -> Option<&'a DomNode> {
    for ancestor in ancestors {
        let display = ancestor.display.as_deref()?;
        if display.contains("grid") {
            return Some(ancestor);
        }
        if display != "contents" {
            return None;
        }
    }
    None
}

impl Actor for WalkerActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, data, reply } = request;
        match kind.as_str() {
            "children" => self.children(&data, reply),
            "duplicateNode" => {
                if let Some((reply, node)) = self.required_dom_node(&data, "node", reply) {
                    self.tab.clone_dom_node(node, reply.or_done());
                }
            }
            "editTagName" => {
                let Some(tag_name) = reply.required::<&str>(&data, "tagName") else {
                    return;
                };
                if let Some((reply, node)) = self.required_dom_node(&data, "node", reply) {
                    self.tab.set_dom_node_tag(node, tag_name, reply.or_done());
                }
            }
            "getLayoutInspector" => {
                let layout_inspector = self
                    .layout_inspector
                    .get_or_register(|| LayoutInspectorActor::register(&self.context, &self.tab, Rc::downgrade(&self)));
                reply.send(json!({ "actor": { "actor": layout_inspector.context().name() } }));
            }
            "getMutations" => reply.send(json!({ "mutations": self.take_changes() })),
            "getChildPlaces" => self.child_places(&data, reply),
            "getContentDomReferences" => self.content_dom_references(&data, reply),
            "getNodeActorFromContentDomReference" => self.node_from_content_dom_reference(&data, reply),
            "getNodeFromActor" => self.node_from_actor(&data, reply),
            "getOffsetParent" => reply.send(json!({ "node": null })),
            "getParentGridNode" => self.parent_grid(&data, reply),
            "innerHTML" => {
                if let Some((reply, node)) = self.required_dom_node(&data, "node", reply) {
                    self.tab
                        .get_dom_node_inner_html(node, reply.with(|html| json!({ "value": html })));
                }
            }
            "insertAdjacentHTML" => self.insert_adjacent_html(&data, reply),
            "insertBefore" => self.insert_before(&data, reply),
            "insertNodes" => self.insert_nodes(&data, reply),
            "isInDOMTree" => self.is_in_dom_tree(&data, reply),
            "nextSibling" | "previousSibling" => self.sibling(&kind, &data, reply),
            "outerHTML" => {
                if let Some((reply, node)) = self.required_dom_node(&data, "node", reply) {
                    self.tab
                        .get_dom_node_outer_html(node, reply.with(|html| json!({ "value": html })));
                }
            }
            "pick" => {
                self.start_node_picker();
                reply.done();
            }
            "cancelPick" => {
                self.stop_node_picker();
                reply.done();
            }
            "clearPicker" => {
                self.clear_node_picker();
                reply.done();
            }
            "querySelector" => self.query_selector(&data, reply),
            "removeNode" => self.remove_node(&data, reply),
            "retainNode" => reply.done(),
            "search" => self.search(&data, reply),
            "setOuterHTML" => {
                let Some(html) = reply.required::<&str>(&data, "value") else {
                    return;
                };
                if let Some((reply, node)) = self.required_dom_node(&data, "node", reply) {
                    self.tab.set_dom_node_outer_html(node, html, reply.or_done());
                }
            }
            "watchRootNode" => {
                reply.send(json!({ "type": "root-available", "node": self.serialize_root() }));
                self.context.emit(Object::new());
            }
            _ => reply.unrecognized(&kind),
        }
    }

    fn closed(&self) {
        self.stop_node_picker();
        drop(self.dom_changes.take());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actors::accessibility::AccessibilityActor;
    use crate::actors::inspector::test_support::InspectedPage;
    use crate::fake_host::TAB;
    use crate::host::{HostCall, HostRequest, HostTopic};

    fn attribute_change(target: NodeId) -> Value {
        json!({
            "type": "attributes",
            "target": { "id": target, "type": "element", "name": "DIV", "parent-id": 3, "visible": true },
            "name": "class",
            "value": "updated",
        })
    }

    fn child_list_change(target: NodeId, added: Value, removed: Value, child_count: usize) -> Value {
        json!({
            "type": "childList",
            "target": { "id": target, "type": "element", "name": "BODY", "child-count": child_count },
            "added": added,
            "removed": removed,
        })
    }

    fn take_mutations(page: &InspectedPage) -> Value {
        page.walker(json!({ "type": "getMutations" }))["mutations"].take()
    }

    #[test]
    fn nodes_have_the_form_that_firefox_reads() {
        let page = InspectedPage::open();
        assert_eq!(
            page.root.to_string(),
            json!({
                "actor": page.root_actor(),
                "attrs": [],
                "baseURI": "https://example.com/",
                "causesOverflow": false,
                "containerType": null,
                "displayName": "#document",
                "displayType": "block",
                "hasEventListeners": false,
                "isAfterPseudoElement": false,
                "isAnonymous": false,
                "isBeforePseudoElement": false,
                "isDirectShadowHostChild": null,
                "isDisplayed": false,
                "isInHTMLDocument": true,
                "isMarkerPseudoElement": false,
                "isNativeAnonymous": false,
                "isPseudoElement": false,
                "isScrollable": false,
                "isShadowHost": false,
                "isShadowRoot": false,
                "isTopLevelDocument": true,
                "nodeName": "#document",
                "nodeType": 9,
                "nodeValue": null,
                "numChildren": 1,
                "shadowRootMode": null,
                "traits": {},
                "namespaceURI": "http://www.w3.org/1999/xhtml",
            })
            .to_string()
        );

        let div = page.find("div");
        let body = page.find("body");
        assert_eq!(div["parent"], body["actor"]);
        assert_eq!(div["displayName"], "div");
        assert_eq!(div["displayType"], "grid");
        assert_eq!(div["isDisplayed"], true);
        assert_eq!(div["isScrollable"], true);
        assert_eq!(
            div["attrs"],
            json!([{ "name": "id", "value": "target" }, { "name": "class", "value": "fixture" }])
        );

        let children = page.walker(json!({ "type": "children", "node": div["actor"] }));
        assert_eq!(children["hasFirst"], true);
        assert_eq!(children["hasLast"], true);
        let children = children["nodes"].as_array().unwrap();
        assert_eq!(div["numChildren"], children.len());
        let of_children = |name: &str| children.iter().map(|child| child[name].clone()).collect::<Vec<_>>();
        assert_eq!(
            of_children("nodeName"),
            ["#shadow-root", "::before", "#text", "#comment", "SECTION", "::after"]
        );
        assert_eq!(of_children("nodeType"), [0, 1, 3, 8, 1, 1]);
        assert_eq!(
            of_children("nodeValue"),
            [
                json!(null),
                json!(null),
                json!("Hello"),
                json!("Note"),
                json!(null),
                json!(null)
            ]
        );
        assert_eq!(div["isShadowHost"], true);
        assert_eq!(children[0]["shadowRootMode"], "open");
        assert_eq!(of_children("isShadowRoot"), [true, false, false, false, false, false]);
        assert_eq!(of_children("isPseudoElement"), [false, true, false, false, false, true]);
        assert_eq!(
            of_children("isBeforePseudoElement"),
            [false, true, false, false, false, false]
        );
        assert_eq!(
            of_children("isAfterPseudoElement"),
            [false, false, false, false, false, true]
        );
        assert_eq!(of_children("isDisplayed"), [false, true, false, false, true, true]);
    }

    #[test]
    fn the_client_finds_its_way_in_the_tree() {
        let page = InspectedPage::open();
        let (div, span, section) = (page.find("div"), page.find("span"), page.find("section"));

        let found = page.walker(json!({ "type": "querySelector", "node": page.root_actor(), "selector": "SecTion" }));
        let parents: Vec<_> = found["newParents"]
            .as_array()
            .unwrap()
            .iter()
            .map(|it| &it["nodeName"])
            .collect();
        assert_eq!(parents, ["DIV", "BODY", "HTML"]);
        let found = page.walker(json!({ "type": "querySelector", "node": div["actor"], "selector": "section" }));
        assert!(found.get("newParents").is_none());
        let found = page.walker(json!({ "type": "querySelector", "node": div["actor"], "selector": "span" }));
        assert!(found.get("node").is_none());
        let found = page.walker(json!({ "type": "querySelector", "node": div["actor"], "selector": "!" }));
        assert_eq!(found["error"], "invalidSelector");

        let node_of = |kind: &str, node: &Value| {
            page.walker(json!({ "type": kind, "node": node["actor"] }))["node"]["nodeName"].clone()
        };
        assert_eq!(node_of("previousSibling", &div), "SPAN");
        assert_eq!(node_of("previousSibling", &span), Value::Null);
        assert_eq!(node_of("previousSibling", &page.root), Value::Null);
        assert_eq!(node_of("nextSibling", &span), "DIV");
        assert_eq!(node_of("getParentGridNode", &section), "DIV");
        assert_eq!(node_of("getParentGridNode", &div), Value::Null);
        assert_eq!(node_of("getOffsetParent", &div), Value::Null);

        let attached = |actor: &Value| page.walker(json!({ "type": "isInDOMTree", "node": actor }))["attached"].clone();
        assert_eq!(attached(&div["actor"]), true);
        assert_eq!(attached(&json!("nobody")), false);
        assert_eq!(attached(&json!("root")), false);

        page.client.send(&json!({ "to": page.walker, "type": "watchRootNode" }));
        assert_eq!(
            page.client.take_packets(),
            [
                json!({ "type": "root-available", "node": page.root, "from": page.walker }),
                json!({ "from": page.walker }),
            ]
        );
    }

    #[test]
    fn only_nodes_that_the_client_knows_have_actors() {
        let page = InspectedPage::open();
        let node_count = || page.client.context().actors::<NodeActor>().len();
        assert_eq!(node_count(), 1);
        page.find("span");
        // The parents came along.
        assert_eq!(node_count(), 4);
        page.find("span");
        assert_eq!(node_count(), 4);
    }

    #[test]
    fn a_long_list_of_children_comes_in_part() {
        let page = InspectedPage::open();
        let div = page.find("div");
        let children = |options: Value| {
            let mut packet = options;
            packet["type"] = "children".into();
            packet["node"] = div["actor"].clone();
            let children = page.walker(packet);
            let names: Vec<_> = children.array("nodes").map(|node| node["nodeName"].clone()).collect();
            (names, children["hasFirst"] == true, children["hasLast"] == true)
        };
        assert_eq!(children(json!({ "maxNodes": 1 })).0, ["#shadow-root"]);
        assert!(!children(json!({ "maxNodes": 1 })).2);
        assert!(children(json!({ "maxNodes": 6 })).2);
        assert_eq!(children(json!({ "maxNodes": -1 })).0.len(), 6);
        let section = page.find("section")["actor"].clone();
        let around_section = children(json!({ "maxNodes": 2, "center": section }));
        assert_eq!(
            around_section,
            (vec![json!("#comment"), json!("SECTION")], false, false)
        );
    }

    #[test]
    fn a_search_gives_a_list() {
        let page = InspectedPage::open();
        let search = |query: &str| page.walker(json!({ "type": "search", "query": query }))["list"]["list"].take();
        let list = search("Hello");
        let actor = list["actor"].as_str().unwrap();
        // The text, and all that it is in.
        assert_eq!(list["length"], 5);
        let item = page.request(actor, json!({ "type": "item", "item": 4 }));
        assert_eq!(item["node"]["nodeValue"], "Hello");
        assert_eq!(item["newParents"][0]["nodeName"], "DIV");
        assert_eq!(item["newParents"].as_array().unwrap().len(), 3);
        let error = |packet: Value| page.request(actor, packet)["error"].clone();
        assert_eq!(error(json!({ "type": "item" })), error::MISSING_PARAMETER);
        assert_eq!(error(json!({ "type": "item", "item": -1 })), error::MISSING_PARAMETER);
        assert_eq!(error(json!({ "type": "item", "item": 5 })), error::UNKNOWN_ERROR);
        page.request(actor, json!({ "type": "release" }));
        assert_eq!(error(json!({ "type": "item", "item": 0 })), error::UNKNOWN_ACTOR);

        // What is found is of this page alone.
        let list = search("Hello");
        page.inspector.on_navigation_started();
        page.bench.pump();
        page.client.take_packets();
        let item = page.request(list["actor"].as_str().unwrap(), json!({ "type": "item", "item": 0 }));
        assert_eq!(item["error"], error::UNKNOWN_ACTOR);
    }

    #[test]
    fn bad_requests_get_one_error_each() {
        let page = InspectedPage::open();
        let div = page.find("div");
        for kind in [
            "children",
            "duplicateNode",
            "getParentGridNode",
            "innerHTML",
            "insertAdjacentHTML",
            "insertBefore",
            "isInDOMTree",
            "nextSibling",
            "outerHTML",
            "previousSibling",
            "removeNode",
        ] {
            assert_eq!(page.walker(json!({ "type": kind }))["error"], error::MISSING_PARAMETER);
            assert_eq!(
                page.walker(json!({ "type": kind, "node": 5 }))["error"],
                error::MISSING_PARAMETER
            );
            if kind != "isInDOMTree" {
                assert_eq!(
                    page.walker(json!({ "type": kind, "node": "root" }))["error"],
                    error::UNKNOWN_ACTOR
                );
            }
        }
        let error = |packet: Value| page.walker(packet)["error"].clone();
        assert_eq!(
            error(json!({ "type": "editTagName", "node": div["actor"] })),
            error::MISSING_PARAMETER
        );
        assert_eq!(
            error(json!({ "type": "setOuterHTML", "node": div["actor"] })),
            error::MISSING_PARAMETER
        );
        assert_eq!(
            error(json!({ "type": "querySelector", "node": div["actor"] })),
            error::MISSING_PARAMETER
        );
        assert_eq!(
            error(json!({ "type": "removeNode", "node": page.root_actor() })),
            error::WRONG_STATE
        );
        assert_eq!(error(json!({ "type": "nonsense" })), error::UNRECOGNIZED_PACKET_TYPE);
        assert!(page.bench.host.take_requests().is_empty());
    }

    #[test]
    fn edits_go_to_the_page() {
        let page = InspectedPage::open();
        let (div, span, section) = (page.find("div"), page.find("span"), page.find("section"));
        let edit = |packet: Value, request: HostRequest, answer: Value| {
            page.bench.host.set_answer(request, Ok(answer));
            let reply = page.walker(packet);
            let mut requests = page.bench.host.take_requests();
            assert_eq!(requests.len(), 1);
            let (last_request, _, arguments) = requests.remove(0);
            assert_eq!(last_request, request);
            (reply, arguments)
        };
        let done = json!({ "from": page.walker });
        let div = &div["actor"];

        assert_eq!(
            edit(
                json!({ "type": "duplicateNode", "node": div }),
                HostRequest::CloneDomNode,
                json!(4)
            ),
            (done.clone(), json!({ "nodeId": 4 }))
        );
        assert_eq!(
            edit(
                json!({ "type": "editTagName", "node": div, "tagName": "p" }),
                HostRequest::SetDomNodeTag,
                json!(4)
            ),
            (done.clone(), json!({ "nodeId": 4, "tag": "p" }))
        );
        assert_eq!(
            edit(
                json!({ "type": "setOuterHTML", "node": div, "value": "<p>" }),
                HostRequest::SetDomNodeOuterHtml,
                json!(4)
            ),
            (done, json!({ "nodeId": 4, "html": "<p>" }))
        );
        for (kind, request) in [
            ("innerHTML", HostRequest::GetDomNodeInnerHtml),
            ("outerHTML", HostRequest::GetDomNodeOuterHtml),
        ] {
            assert_eq!(
                edit(json!({ "type": kind, "node": div }), request, json!("<b>")),
                (json!({ "value": "<b>", "from": page.walker }), json!({ "nodeId": 4 }))
            );
        }

        let (reply, _) = edit(
            json!({ "type": "insertAdjacentHTML", "node": div }),
            HostRequest::CreateChildElement,
            json!(9),
        );
        assert_eq!(reply["newParents"], json!([]));
        assert_eq!(reply["nodes"], json!([section]));
        let (reply, _) = edit(
            json!({ "type": "insertAdjacentHTML", "node": div }),
            HostRequest::CreateChildElement,
            json!(99),
        );
        assert_eq!(reply["error"], error::UNKNOWN_ACTOR);

        let (reply, _) = edit(
            json!({ "type": "removeNode", "node": span["actor"] }),
            HostRequest::RemoveDomNode,
            json!(3),
        );
        assert_eq!(reply["nextSibling"]["actor"], *div);

        page.bench
            .host
            .set_answer(HostRequest::RemoveDomNode, Err("No such node"));
        let reply = page.walker(json!({ "type": "removeNode", "node": div }));
        assert_eq!(reply["message"], "No such node");
        assert_eq!(page.find("div")["actor"], *div);
    }

    #[test]
    fn a_node_moves_among_the_children_in_the_dom() {
        let page = InspectedPage::open();
        page.bench
            .host
            .set_answer(HostRequest::InsertDomNodeBefore, Ok(json!(8)));
        let (div, span) = (page.find("div"), page.find("span"));
        let children = page.walker(json!({ "type": "children", "node": div["actor"] }));
        let sibling_for = |sibling: &Value| {
            let mut packet = json!({ "type": "insertBefore", "node": span["actor"], "parent": div["actor"] });
            packet["sibling"] = sibling.clone();
            assert_eq!(page.walker(packet), json!({ "from": page.walker }));
            let arguments = page.bench.host.take_requests().remove(0).2;
            assert_eq!(arguments["nodeId"], 8);
            assert_eq!(arguments["parentNodeId"], 4);
            arguments["siblingNodeId"].clone()
        };
        let siblings: Vec<_> = children["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|it| sibling_for(&it["actor"]))
            .collect();
        assert_eq!(
            siblings,
            [json!(5), json!(5), json!(5), json!(6), json!(9), json!(null)]
        );
        assert_eq!(sibling_for(&Value::Null), Value::Null);
        let packet = json!({
            "type": "insertBefore", "node": span["actor"], "parent": div["actor"], "sibling": "nobody"
        });
        assert_eq!(page.walker(packet)["error"], error::UNKNOWN_ACTOR);
    }

    #[test]
    fn a_pseudo_element_is_not_taken_for_its_element() {
        let page = InspectedPage::open();
        let div = page.find("div");
        let children = page.walker(json!({ "type": "children", "node": div["actor"] }));
        let before = &children["nodes"][1]["actor"];
        for packet in [
            json!({ "type": "duplicateNode" }),
            json!({ "type": "removeNode" }),
            json!({ "type": "innerHTML" }),
            json!({ "type": "outerHTML" }),
            json!({ "type": "insertAdjacentHTML" }),
            json!({ "type": "insertBefore", "parent": div["actor"] }),
            json!({ "type": "editTagName", "tagName": "p" }),
            json!({ "type": "setOuterHTML", "value": "" }),
        ] {
            let mut packet = packet;
            packet["node"] = before.clone();
            assert_eq!(page.walker(packet)["error"], error::WRONG_STATE);
        }
        assert!(page.bench.host.take_requests().is_empty());
    }

    #[test]
    fn changes_are_announced_once_until_they_are_asked_for() {
        let page = InspectedPage::open();
        let div = page.find("div")["actor"].clone();
        let class_change = || json!([attribute_change(4)]);
        page.bench.event(HostTopic::DomChanges, &class_change(), &[]);
        // Only the last one of the same attribute is of interest.
        let mut next_change = attribute_change(4);
        next_change["value"] = json!("last");
        page.bench.event(HostTopic::DomChanges, &json!([next_change]), &[]);
        let new_mutations = json!({ "type": "newMutations", "from": page.walker });
        assert_eq!(page.client.take_packets(), std::slice::from_ref(&new_mutations));
        assert_eq!(
            take_mutations(&page).to_string(),
            json!([{ "target": div, "type": "attributes", "attributeName": "class", "newValue": "last" }]).to_string()
        );
        assert_eq!(take_mutations(&page), json!([]));

        page.bench.event(HostTopic::DomChanges, &class_change(), &[]);
        assert_eq!(page.client.take_packets(), [new_mutations]);
    }

    #[test]
    fn the_document_starts_over_after_too_many_changes() {
        let page = InspectedPage::open();
        let div = page.find("div")["actor"].clone();
        let changes: Vec<_> = (0..=10_000)
            .map(|index| {
                let mut change = attribute_change(4);
                change["name"] = json!(format!("data-{index}"));
                change
            })
            .collect();
        page.bench.event(HostTopic::DomChanges, &json!(changes), &[]);
        let packets = page.client.take_packets();
        let kinds: Vec<_> = packets.iter().map(|packet| &packet["type"]).collect();
        assert_eq!(kinds, ["root-destroyed", "root-available"]);
        assert_eq!(take_mutations(&page), json!([]));
        let children = page.walker(json!({ "type": "children", "node": div }));
        assert_eq!(children["error"], error::UNKNOWN_ACTOR);
    }

    #[test]
    fn a_changed_list_of_children_names_the_nodes_that_the_client_knows() {
        let page = InspectedPage::open();
        let (body, div, span) = (page.find("body"), page.find("div"), page.find("span"));
        let change = |change: Value| {
            page.bench.event(HostTopic::DomChanges, &json!([change]), &[]);
            page.client.take_packets();
        };
        change(child_list_change(3, json!([50]), json!([4, 10]), 2));
        change(child_list_change(3, json!([4]), json!([8]), 2));
        assert_eq!(
            take_mutations(&page).to_string(),
            json!([{
                "target": body["actor"],
                "type": "childList",
                "added": [div["actor"]],
                "removed": [span["actor"]],
                "addedIds": [50, 4],
                "numChildren": 2,
            }])
            .to_string()
        );
    }

    #[test]
    fn nodes_that_left_the_page_are_forgotten() {
        let page = InspectedPage::open();
        let (div, section, span) = (page.find("div"), page.find("section"), page.find("span"));
        let change = |changes: Value| {
            page.bench.event(HostTopic::DomChanges, &changes, &[]);
            page.client.take_packets();
            take_mutations(&page);
        };
        let error = |node: &Value| page.walker(json!({ "type": "children", "node": node["actor"] }))["error"].clone();
        // The DIV moves into the SPAN, which the page may tell of in either order.
        for changes in [
            json!([
                child_list_change(3, json!([]), json!([4]), 2),
                child_list_change(8, json!([4]), json!([]), 1),
            ]),
            json!([
                child_list_change(3, json!([4]), json!([]), 1),
                child_list_change(8, json!([]), json!([4]), 1),
            ]),
        ] {
            change(changes);
            take_mutations(&page);
            assert_eq!(error(&div), Value::Null);
        }
        // It leaves, which the client may not know until it asks.
        change(json!([child_list_change(3, json!([]), json!([4]), 2)]));
        assert_eq!(error(&div), Value::Null);
        assert_eq!(error(&section), Value::Null);
        let node_count = page.client.context().actors::<NodeActor>().len();
        page.find("div");
        take_mutations(&page);
        assert_eq!(error(&div), Value::Null, "the page still has it");
        change(json!([child_list_change(3, json!([]), json!([4]), 2)]));
        take_mutations(&page);
        assert_eq!(error(&div), error::UNKNOWN_ACTOR);
        assert_eq!(error(&section), error::UNKNOWN_ACTOR);
        assert_eq!(error(&span), Value::Null);
        assert_eq!(page.client.context().actors::<NodeActor>().len(), node_count - 7);
    }

    #[test]
    fn what_the_page_says_of_a_change_need_not_make_sense() {
        let page = InspectedPage::open();
        page.find("div");
        let with = |name: &str, value: Value| {
            let mut change = attribute_change(4);
            change[name] = value;
            json!([change])
        };
        for changes in [
            json!(null),
            json!({}),
            json!([null, {}, 5]),
            with("target", json!(4)),
            with("target", json!({ "type": "element", "name": "DIV" })),
            with("target", json!({ "id": 4, "type": "element" })),
            with("name", json!(null)),
            with("type", json!("nonsense")),
            // The client does not know of these.
            json!([attribute_change(1000)]),
            json!([attribute_change(9)]),
        ] {
            page.bench.event(HostTopic::DomChanges, &changes, &[]);
        }
        assert_eq!(page.client.take_packets(), Vec::<Value>::new());

        // A node that is its own ancestor.
        let changes = json!([
            child_list_change(4, json!([3, 4, "5"]), json!(7), 2),
            child_list_change(3, json!([2, 1]), json!([1, 2, 3, 4]), 2),
        ]);
        page.bench.event(HostTopic::DomChanges, &changes, &[]);
        page.bench.event(
            HostTopic::DomChanges,
            &json!([child_list_change(3, json!([]), json!([2]), 0)]),
            &[],
        );
        page.client.take_packets();
        for _ in 0..3 {
            take_mutations(&page);
        }
        page.find("div");
    }

    #[test]
    fn an_answer_of_the_last_page_is_not_one_of_this_page() {
        let page = InspectedPage::open();
        let div = page.find("div");
        page.bench.host.clear_page();
        page.client
            .send(&json!({ "to": page.walker, "type": "children", "node": div["actor"] }));
        page.inspector.on_navigation_started();
        page.client.take_packets();
        page.bench.complete(
            HostRequest::AnswerRequest,
            Ok(json!({ "count": 0, "start": 0, "nodes": [] })),
        );
        assert_eq!(page.client.take_packets()[0]["error"], error::UNKNOWN_ACTOR);
    }

    #[test]
    fn the_node_picker_tells_what_is_under_the_pointer() {
        let page = InspectedPage::open();
        let done = json!({ "from": page.walker });
        let pick = || {
            assert_eq!(page.walker(json!({ "type": "pick" })), done);
            assert!(page.bench.host.is_subscribed(HostTopic::NodePicker));
            page.bench.host.take_calls();
        };
        let event = |kind: &str, node: Value| {
            page.bench
                .event(HostTopic::NodePicker, &json!({ "type": kind, "nodeId": node }), &[]);
            page.client.take_packets()
        };
        let clear = (HostCall::ClearNodePicker, TAB, json!({}));
        let highlight = (
            HostCall::HighlightDomNode,
            TAB,
            json!({ "nodeId": 4, "pseudoElement": null }),
        );
        pick();

        // The text is not picked, but the element around it.
        let hovered = event("hovered", json!(5));
        assert_eq!(hovered[0]["type"], "pickerNodeHovered");
        assert_eq!(hovered[0]["node"]["node"]["nodeName"], "DIV");
        assert_eq!(hovered[0]["node"]["newParents"][0]["nodeName"], "BODY");
        assert_eq!(hovered[0]["node"]["newParents"][1]["nodeName"], "HTML");
        assert!(hovered[0]["node"]["newParents"].get(2).is_none());
        assert_eq!(event("hovered", json!(4)).len(), 0);
        assert_eq!(page.bench.host.take_calls(), std::slice::from_ref(&highlight));

        // The pointer leaves the element, and comes back.
        assert_eq!(event("hovered", json!(null)).len(), 0);
        assert_eq!(event("hovered", json!(4)).len(), 1);
        assert_eq!(page.bench.host.take_calls(), [clear.clone(), highlight]);

        assert_eq!(event("hovered", json!(1000)).len(), 0);
        assert_eq!(event("previewed", json!(8))[0]["type"], "pickerNodePreviewed");
        assert_eq!(event("picked", json!(0)).len(), 0);
        assert!(page.bench.host.is_subscribed(HostTopic::NodePicker));
        assert_eq!(event("picked", json!(5))[0]["type"], "pickerNodePicked");
        assert!(!page.bench.host.is_subscribed(HostTopic::NodePicker));
        assert_eq!(page.bench.host.take_calls(), std::slice::from_ref(&clear));

        pick();
        let canceled = event("canceled", json!(null));
        assert_eq!(canceled, [json!({ "type": "pickerNodeCanceled", "from": page.walker })]);
        assert!(!page.bench.host.is_subscribed(HostTopic::NodePicker));

        pick();
        pick();
        assert_eq!(page.walker(json!({ "type": "clearPicker" })), done);
        assert!(page.bench.host.is_subscribed(HostTopic::NodePicker));
        assert_eq!(page.walker(json!({ "type": "cancelPick" })), done);
        assert!(!page.bench.host.is_subscribed(HostTopic::NodePicker));
        assert_eq!(page.bench.host.take_calls(), [clear.clone(), clear]);
    }

    #[test]
    fn a_walker_that_goes_away_leaves_the_next_one_alone() {
        let page = InspectedPage::open();
        let old_walker = page.client.context().actor::<WalkerActor>(&page.walker).unwrap();
        assert!(page.bench.host.is_subscribed(HostTopic::DomChanges));
        let walker = WalkerActor::register(&page.client.context(), &page.client.inspected_tab(TAB));
        walker.load_document(|_, _| ());
        page.bench.pump();
        assert!(walker.has_document());
        walker.start_node_picker();
        page.bench.host.take_calls();
        old_walker.context().unregister();
        page.bench.pump();
        assert!(page.bench.host.is_subscribed(HostTopic::DomChanges));
        assert!(page.bench.host.is_subscribed(HostTopic::NodePicker));
        assert_eq!(page.bench.host.take_calls(), []);

        page.client.close();
        assert!(!page.bench.host.is_subscribed(HostTopic::DomChanges));
        assert!(!page.bench.host.is_subscribed(HostTopic::NodePicker));
        assert!(
            page.bench
                .host
                .take_calls()
                .iter()
                .any(|call| call.0 == HostCall::ClearNodePicker)
        );
    }

    #[test]
    fn nodes_are_found_from_elsewhere() {
        let page = InspectedPage::open();
        let front = |reference: Value| {
            let packet = json!({ "type": "getNodeActorFromContentDomReference", "contentDomReference": reference });
            page.walker(packet)["nodeFront"].clone()
        };
        let found = front(json!({ "browsingContextId": TAB, "id": 5 }));
        assert_eq!(found["node"]["nodeName"], "DIV");
        assert_eq!(found["newParents"].as_array().unwrap().len(), 2);
        assert_eq!(front(json!({ "browsingContextId": TAB + 1, "id": 5 })), Value::Null);
        assert_eq!(front(json!({ "browsingContextId": TAB, "id": 1000 })), Value::Null);
        assert_eq!(front(json!({ "browsingContextId": TAB })), Value::Null);
        // Nothing is around the document.
        assert_eq!(front(json!({ "browsingContextId": TAB, "id": 1 })), Value::Null);

        // The client has the element around a text node instead of the node.
        let references = |nodes: Value| page.walker(json!({ "type": "getContentDomReferences", "nodes": nodes }));
        assert_eq!(
            references(json!([found["node"]["actor"], "root", 7]))["references"],
            json!([{ "browsingContextId": TAB, "id": 4 }, null, null])
        );
        assert_eq!(references(json!("root"))["error"], error::MISSING_PARAMETER);

        let accessibility = AccessibilityActor::register(&page.client.context(), &page.client.inspected_tab(TAB));
        let node = json!({ "id": 4, "type": "element", "role": "button", "children": [
            { "id": 1000, "type": "text", "role": "text leaf" },
        ] });
        page.bench
            .host
            .set_answer(HostRequest::InspectAccessibilityTree, Ok(node));
        let request = |to: &Value, kind: &str| page.client.request(json!({ "to": to, "type": kind }));
        let walker = request(&accessibility.context().name().into(), "getWalker");
        let root = request(&walker["walker"]["actor"], "children")["children"][0]["actor"].clone();
        let child = request(&root, "children")["children"][0]["actor"].clone();

        let from_actor = |actor: &Value, path: Value| {
            page.walker(json!({ "type": "getNodeFromActor", "actorID": actor, "path": path }))
        };
        let path = json!(["rawAccessible", "DOMNode"]);
        assert_eq!(from_actor(&root, path.clone())["node"]["node"]["nodeName"], "DIV");
        assert_eq!(from_actor(&child, path.clone())["error"], error::UNKNOWN_ACTOR);
        assert_eq!(from_actor(&json!("root"), path)["error"], error::UNKNOWN_ACTOR);
        assert_eq!(from_actor(&root, json!(["element"]))["error"], error::UNKNOWN_ACTOR);
        for path in [
            json!([]),
            json!([1]),
            json!(["rawAccessible"]),
            json!(["DOMNode", "rawAccessible"]),
        ] {
            assert_eq!(from_actor(&root, path)["error"], "unrecognizedNodePath");
        }
        assert_eq!(from_actor(&root, json!("element"))["error"], error::MISSING_PARAMETER);
    }
}
