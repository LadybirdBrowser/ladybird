/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use libwebcommon_rust::json::Members;
use serde_json::{Value, json};

use crate::actor::{Actor, ActorContext, ActorMap, ActorSlot, weak_callback};
use crate::actors::accessibility_node::AccessibilityNodeActor;
use crate::actors::layout_inspector::{FlexItemActor, FlexboxActor, GridActor, LayoutInspectorActor};
use crate::actors::node::NodeActor;
use crate::host::dom::{DomMutation, DomMutationType, NodeIdentifier, NodePickerEvent, NodePickerEventType};
use crate::host::{InspectedTab, NodeId, Subscription};
use crate::json::{self, Object};
use crate::node_tree::{NodeData, NodeTree, dom_node_type, is_whitespace, take_string};
use crate::reply::{IntoObject, Reply, Request, error};

#[derive(Clone, Copy, PartialEq, Eq)]
enum DomNodeKind {
    Element,
    ShadowRoot,
    PseudoElement,
    Other,
}

struct DomNode {
    kind: DomNodeKind,
    node_type: u16,
    name: String,
    /// What a text or a comment says.
    value: Option<String>,
    attributes: Vec<(String, String)>,
    display: Option<String>,
    is_visible: bool,
    is_scrollable: bool,
}

impl NodeData for DomNode {
    fn read(node: &mut Object) -> Option<Self> {
        let name = take_string(node, "name")?;
        let type_name = node.string("type")?;
        let node_type = dom_node_type(type_name);
        let (kind, value_name) = match type_name {
            "element" => (DomNodeKind::Element, None),
            "shadow-root" => (DomNodeKind::ShadowRoot, None),
            "pseudo-element" => (DomNodeKind::PseudoElement, None),
            "text" => (DomNodeKind::Other, Some("text")),
            "comment" => (DomNodeKind::Other, Some("data")),
            _ => (DomNodeKind::Other, None),
        };
        let attributes = match node.get_mut("attributes").map(Value::take) {
            Some(Value::Object(attributes)) => attributes
                .into_iter()
                .filter_map(|(name, value)| match value {
                    Value::String(value) => Some((name, value)),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        Some(Self {
            kind,
            node_type,
            name,
            value: value_name.and_then(|value_name| take_string(node, value_name)),
            attributes,
            display: take_string(node, "display"),
            is_visible: node.bool("visible").unwrap_or(false),
            is_scrollable: node.bool("scrollable").unwrap_or(false),
        })
    }

    fn is_shown(&self) -> bool {
        !self.value.as_deref().is_some_and(is_whitespace)
    }
}

/// The DOM tree of the page. Each node gets its actor once the client is told of the node. So a node without one is of
/// no interest to the client, and neither is what happens to it.
pub struct WalkerActor {
    context: Rc<ActorContext>,
    tab: InspectedTab,
    /// Nothing between two pages.
    tree: RefCell<Option<NodeTree<DomNode>>>,
    node_actors: ActorMap<NodeIdentifier, NodeActor>,
    layout_inspector: ActorSlot<LayoutInspectorActor>,
    dom_mutations: RefCell<Subscription>,
    /// The mutations that the client has yet to ask for.
    mutations: RefCell<Vec<Value>>,
    has_announced_mutations: Cell<bool>,
    /// The node picker is on for as long as this is there.
    node_picker: RefCell<Option<Subscription>>,
    picker_hovered_node: Cell<Option<NodeId>>,
}

fn dom_node(id: NodeId) -> NodeIdentifier {
    NodeIdentifier {
        id,
        pseudo_element: None,
    }
}

impl WalkerActor {
    /// The walker has no tree to begin with.
    pub fn register(parent: &Rc<ActorContext>, tab: &InspectedTab) -> Rc<Self> {
        let walker = parent.register_child("walker", |context| Self {
            context,
            tab: tab.clone(),
            tree: RefCell::default(),
            node_actors: ActorMap::default(),
            layout_inspector: ActorSlot::default(),
            dom_mutations: RefCell::default(),
            mutations: RefCell::default(),
            has_announced_mutations: Cell::new(false),
            node_picker: RefCell::default(),
            picker_hovered_node: Cell::new(None),
        });
        let dom_mutations = tab.listen_for_dom_mutations(weak_callback(&walker, |walker, mutation| {
            walker.did_mutate_dom(mutation);
        }));
        drop(walker.dom_mutations.replace(dom_mutations));
        walker
    }

    // --- The tree

    pub fn has_dom_tree(&self) -> bool {
        self.tree.borrow().is_some()
    }

    /// Returns whether this is a DOM tree. If not, the walker keeps what it has.
    pub fn set_dom_tree(&self, dom_tree: Value) -> bool {
        let Some(tree) = NodeTree::read(dom_tree) else {
            return false;
        };
        self.clear_dom_tree();
        self.tree.replace(Some(tree));
        true
    }

    pub fn document_unloaded(self: &Rc<Self>) {
        if !self.has_dom_tree() {
            return;
        }
        let root = self.serialize_root();
        self.clear_dom_tree();
        self.context.emit(json!({ "type": "root-destroyed", "node": root }));
    }

    pub fn replace_dom_tree(self: &Rc<Self>, dom_tree: Value) {
        if self.context.is_registered() && self.set_dom_tree(dom_tree) {
            self.context
                .emit(json!({ "type": "root-available", "node": self.serialize_root() }));
        }
    }

    fn clear_dom_tree(&self) {
        self.stop_node_picker();
        self.mutations.take();
        self.has_announced_mutations.set(false);
        self.node_actors.unregister_all();
        self.tree.take();
    }

    /// The node of the actor, whose name may come from the client, if the page still has it.
    pub fn node(&self, actor: &str) -> Option<NodeIdentifier> {
        let actor = self.context.actor::<NodeActor>(actor)?;
        let identifier = actor.identifier();
        // NB: The actors of the last page are still registered for a moment, and the IDs of its nodes may come back.
        let is_current = Rc::ptr_eq(&self.node_actors.get(&identifier)?, &actor);
        let tree = self.tree.borrow();
        (is_current && tree.as_ref()?.contains(identifier)).then_some(identifier)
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

    /// The name of the actor of the DOM node, if the page has it.
    pub fn actor_name_for(self: &Rc<Self>, node: NodeId) -> Option<String> {
        let node = dom_node(node);
        let tree = self.tree.borrow();
        tree.as_ref()?.contains(node).then(|| self.actor_name(node))
    }

    fn actor_name(self: &Rc<Self>, node: NodeIdentifier) -> String {
        let actor = self.node_actors.get_or_register(node, || {
            NodeActor::register(&self.context, &self.tab, node, Rc::downgrade(self))
        });
        actor.context().name().to_owned()
    }

    /// The name of the actor of the DOM node, if the client knows the node.
    fn known_actor_name(&self, node: NodeId) -> Option<String> {
        let actor = self.node_actors.get(&dom_node(node))?;
        Some(actor.context().name().to_owned())
    }

    /// The name of the node as it is shown.
    pub fn display_name(&self, node: NodeIdentifier) -> Option<String> {
        let tree = self.tree.borrow();
        Some(tree.as_ref()?.data(node)?.name.to_ascii_lowercase())
    }

    // --- Serialization

    /// The root, or null between two pages.
    pub fn serialize_root(self: &Rc<Self>) -> Value {
        let tree = self.tree.borrow();
        tree.as_ref()
            .map_or(Value::Null, |tree| self.serialize_node(tree, tree.root()))
    }

    fn serialize_node(self: &Rc<Self>, tree: &NodeTree<DomNode>, identifier: NodeIdentifier) -> Value {
        let Some(node) = tree.data(identifier) else {
            return Value::Null;
        };
        let parent = tree.parent(identifier);
        let is_top_level_document = identifier == tree.root();
        let is_pseudo_element = node.kind == DomNodeKind::PseudoElement;
        let is_named = |name: &str| is_pseudo_element && node.name == name;
        // NB: The page tells nothing but the name of a pseudo-element.
        let (node_type, is_visible) = match parent.and_then(|parent| tree.data(parent)) {
            Some(parent) if is_pseudo_element => (parent.node_type, parent.is_visible),
            _ => (node.node_type, node.is_visible),
        };
        let attributes = node
            .attributes
            .iter()
            .map(|(name, value)| json!({ "name": name, "value": value }));

        let mut form = json!({
            "actor": self.actor_name(identifier),
            "attrs": attributes.collect::<Vec<_>>(),
            "baseURI": self.tab.url(),
            "causesOverflow": false,
            "containerType": null,
            "displayName": node.name.to_ascii_lowercase(),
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
            "isShadowHost": false,
            "isShadowRoot": node.kind == DomNodeKind::ShadowRoot,
            "isTopLevelDocument": is_top_level_document,
            "nodeName": node.name,
            "nodeType": node_type,
            "nodeValue": node.value,
            "numChildren": tree.children(identifier).len(),
            "shadowRootMode": null,
            "traits": {},
            "namespaceURI": "http://www.w3.org/1999/xhtml",
        })
        .into_object();
        if let Some(parent) = parent {
            form.insert("parent".to_owned(), self.actor_name(parent).into());
        }
        Value::Object(form)
    }

    fn serialize_nodes(
        self: &Rc<Self>,
        tree: &NodeTree<DomNode>,
        nodes: impl Iterator<Item = NodeIdentifier>,
    ) -> Vec<Value> {
        nodes.map(|node| self.serialize_node(tree, node)).collect()
    }

    /// The node, and the nodes above it, which the client may not know of yet.
    fn serialize_disconnected_node(self: &Rc<Self>, tree: &NodeTree<DomNode>, node: NodeIdentifier) -> Value {
        let parents = tree.ancestors(node).filter(|ancestor| *ancestor != tree.root());
        json!({
            "node": self.serialize_node(tree, node),
            "newParents": self.serialize_nodes(tree, parents),
        })
    }

    // --- Requests

    /// Replies with what `answer` makes of the tree and the node that the request names, null included.
    fn reply_with_node(
        self: &Rc<Self>,
        data: &Object,
        reply: Reply,
        find: impl FnOnce(&NodeTree<DomNode>, NodeIdentifier) -> Option<NodeIdentifier>,
    ) {
        let Some((reply, node)) = self.required_node(data, "node", reply) else {
            return;
        };
        let tree = self.tree.borrow();
        let node = tree.as_ref().and_then(|tree| {
            let found_node = find(tree, node)?;
            Some(self.serialize_node(tree, found_node))
        });
        reply.send(json!({ "node": node }));
    }

    fn children(self: &Rc<Self>, data: &Object, reply: Reply) {
        let Some((reply, node)) = self.required_node(data, "node", reply) else {
            return;
        };
        let tree = self.tree.borrow();
        let nodes = tree.as_ref().map_or_else(Vec::new, |tree| {
            self.serialize_nodes(tree, tree.children(node).iter().copied())
        });
        reply.send(json!({
            "hasFirst": !nodes.is_empty(),
            "hasLast": !nodes.is_empty(),
            "nodes": nodes,
        }));
    }

    // FIXME: This only finds elements by their name.
    fn query_selector(self: &Rc<Self>, data: &Object, reply: Reply) {
        let Some(selector) = reply.required::<&str>(data, "selector") else {
            return;
        };
        let Some((reply, ancestor)) = self.required_node(data, "node", reply) else {
            return;
        };
        let mut response = Object::new();
        if let Some(tree) = &*self.tree.borrow() {
            let found_node = tree.inclusive_descendants(ancestor).find(|node| {
                tree.data(*node)
                    .is_some_and(|node| node.name.eq_ignore_ascii_case(selector))
            });
            if let Some(node) = found_node {
                response.insert("node".to_owned(), self.serialize_node(tree, node));
                let new_parents = self.serialize_nodes(
                    tree,
                    tree.ancestors(node)
                        .take_while(|parent| *parent != ancestor && *parent != tree.root()),
                );
                if !new_parents.is_empty() {
                    response.insert("newParents".to_owned(), new_parents.into());
                }
            }
        }
        reply.send(response);
    }

    fn insert_adjacent_html(self: &Rc<Self>, data: &Object, reply: Reply) {
        // FIXME: This message also contains `value` and `position` parameters, containing the HTML to insert and the
        //        location to insert it. For the "Create New Node" action, this is always "<div></div>" and "beforeEnd",
        //        which is exactly what our WebView implementation currently supports.
        let Some((reply, node)) = self.required_dom_node(data, "node", reply) else {
            return;
        };
        let walker = self.clone();
        let reply = reply.with(move |node| {
            let tree = walker.tree.borrow();
            let node = tree
                .as_ref()
                .filter(|tree| tree.contains(dom_node(node)))
                .map(|tree| walker.serialize_node(tree, dom_node(node)));
            json!({ "newParents": [], "nodes": Vec::from_iter(node) })
        });
        self.tab.create_child_element(node, reply);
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
                (reply, self.dom_node_at_or_after(sibling))
            }
            None => (reply, None),
        };
        self.tab.insert_dom_node_before(node, parent, sibling, reply.or_done());
    }

    /// The node, or else its next sibling, that is a child of its parent in the DOM. Those among the children that are
    /// not are pseudo-elements and the shadow root.
    fn dom_node_at_or_after(&self, node: NodeIdentifier) -> Option<NodeId> {
        let tree = self.tree.borrow();
        let tree = tree.as_ref()?;
        let siblings = tree.children(tree.parent(node)?);
        let found_node = siblings.iter().skip(tree.index_in_parent(node)?).find(|sibling| {
            tree.data(**sibling)
                .is_some_and(|node| !matches!(node.kind, DomNodeKind::PseudoElement | DomNodeKind::ShadowRoot))
        })?;
        Some(found_node.id)
    }

    fn remove_node(self: &Rc<Self>, data: &Object, reply: Reply) {
        let Some((reply, node)) = self.required_dom_node(data, "node", reply) else {
            return;
        };
        let next_sibling = {
            let tree = self.tree.borrow();
            let Some(tree) = tree.as_ref().filter(|tree| tree.root() != dom_node(node)) else {
                reply.wrong_state("Not available for the document");
                return;
            };
            sibling(tree, dom_node(node), 1).map(|sibling| self.serialize_node(tree, sibling))
        };
        // NB: The node leaves the tree with the mutation that this leads to.
        self.tab
            .remove_dom_node(node, reply.with(move |_| json!({ "nextSibling": next_sibling })));
    }

    fn node_from_content_dom_reference(self: &Rc<Self>, data: &Object, reply: Reply) {
        let Some(reference) = reply.required::<&Object>(data, "contentDomReference") else {
            return;
        };
        let is_in_tab = reference.integer("browsingContextId") == Some(self.tab.id());
        let node = reference.integer("id").filter(|_| is_in_tab);
        reply.send(json!({ "nodeFront": node.and_then(|node| self.serialize_picked_node(node)).map(|node| node.1) }));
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
        let tree = self.tree.borrow();
        match tree.as_ref().filter(|tree| tree.contains(dom_node(node))) {
            Some(tree) => reply.send(json!({ "node": self.serialize_disconnected_node(tree, dom_node(node)) })),
            None => reply.fail(error::UNKNOWN_ERROR, "The page does not have this node any more"),
        }
    }

    // --- Mutations

    fn did_mutate_dom(self: &Rc<Self>, mutation: DomMutation) {
        let target = dom_node(mutation.target);
        let child_count = {
            let mut tree = self.tree.borrow_mut();
            // NB: Of what comes between two pages, the next tree already has what matters.
            let Some(tree) = tree.as_mut() else {
                return;
            };
            let Ok(serialized_target) = json::parse_tree(&mutation.serialized_target) else {
                return;
            };
            if !tree.replace(serialized_target, target) {
                return;
            }
            tree.children(target).len()
        };
        let Some(actor) = self.known_actor_name(mutation.target) else {
            return;
        };
        let known_actor_names = |nodes: Vec<NodeId>| {
            let names = nodes.into_iter().filter_map(|node| self.known_actor_name(node));
            names.collect::<Vec<_>>()
        };
        self.mutations.borrow_mut().push(match mutation.mutation {
            DomMutationType::Attribute {
                attribute_name,
                new_value,
            } => json!({
                "target": actor,
                "type": "attributes",
                "attributeName": attribute_name,
                "newValue": new_value,
            }),
            DomMutationType::CharacterData { new_value } => json!({
                "target": actor,
                "type": "characterData",
                "newValue": new_value,
            }),
            // NB: The count of the page includes the children that the tree leaves out.
            DomMutationType::ChildList {
                added,
                removed,
                target_child_count: _,
            } => json!({
                "target": actor,
                "type": "childList",
                "added": known_actor_names(added),
                "removed": known_actor_names(removed),
                "numChildren": child_count,
            }),
        });
        if !self.has_announced_mutations.replace(true) {
            self.context.emit(json!({ "type": "newMutations" }));
        }
    }

    // --- The node picker

    fn start_node_picker(self: &Rc<Self>) {
        self.picker_hovered_node.set(None);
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

    /// The node as it can be picked, and its form.
    fn serialize_picked_node(self: &Rc<Self>, node: NodeId) -> Option<(NodeIdentifier, Value)> {
        let tree = self.tree.borrow();
        let tree = tree.as_ref()?;
        // To match Firefox, don't make text nodes pickable. Instead, find their nearest ancestor element node.
        let node = std::iter::once(dom_node(node))
            .chain(tree.ancestors(dom_node(node)))
            .find(|node| tree.data(*node).is_some_and(|node| node.kind == DomNodeKind::Element))?;
        Some((node, self.serialize_disconnected_node(tree, node)))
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
        let Some((node, form)) = self.serialize_picked_node(node) else {
            return;
        };
        if is_hover {
            if self.picker_hovered_node.replace(Some(node.id)) == Some(node.id) {
                return;
            }
            self.tab.highlight_dom_node(node);
        }
        self.context.emit(json!({ "type": kind, "node": form }));
        if event.event_type == NodePickerEventType::Picked {
            self.stop_node_picker();
        }
    }
}

/// The sibling that is that many places after the node.
fn sibling(tree: &NodeTree<DomNode>, node: NodeIdentifier, offset: isize) -> Option<NodeIdentifier> {
    let index = tree.index_in_parent(node)?.checked_add_signed(offset)?;
    tree.children(tree.parent(node)?).get(index).copied()
}

fn parent_grid(tree: &NodeTree<DomNode>, node: NodeIdentifier) -> Option<NodeIdentifier> {
    for ancestor in tree.ancestors(node) {
        let display = tree.data(ancestor)?.display.as_deref()?;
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
            "getMutations" => {
                self.has_announced_mutations.set(false);
                reply.send(json!({ "mutations": self.mutations.take() }));
            }
            "getNodeActorFromContentDomReference" => self.node_from_content_dom_reference(&data, reply),
            "getNodeFromActor" => self.node_from_actor(&data, reply),
            "getOffsetParent" => reply.send(json!({ "node": null })),
            "getParentGridNode" => self.reply_with_node(&data, reply, parent_grid),
            "innerHTML" => {
                if let Some((reply, node)) = self.required_dom_node(&data, "node", reply) {
                    self.tab
                        .get_dom_node_inner_html(node, reply.with(|html| json!({ "value": html })));
                }
            }
            "insertAdjacentHTML" => self.insert_adjacent_html(&data, reply),
            "insertBefore" => self.insert_before(&data, reply),
            "isInDOMTree" => {
                let Some(actor) = reply.required::<&str>(&data, "node") else {
                    return;
                };
                reply.send(json!({ "attached": self.node(actor).is_some() }));
            }
            "outerHTML" => {
                if let Some((reply, node)) = self.required_dom_node(&data, "node", reply) {
                    self.tab
                        .get_dom_node_outer_html(node, reply.with(|html| json!({ "value": html })));
                }
            }
            "previousSibling" => self.reply_with_node(&data, reply, |tree, node| sibling(tree, node, -1)),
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
        drop(self.dom_mutations.take());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actors::accessibility::AccessibilityActor;
    use crate::actors::inspector::test_support::{InspectedPage, dom_tree};
    use crate::fake_host::TAB;
    use crate::host::{HostCall, HostRequest, HostTopic};

    fn attribute_mutation(target: NodeId) -> Value {
        json!({
            "target": target,
            "serializedTarget": json!({
                "id": target,
                "type": "element",
                "name": "DIV",
                "visible": true,
                "attributes": { "class": "updated" },
            })
            .to_string(),
            "mutation": { "type": "attribute", "attributeName": "class", "newValue": "updated" },
        })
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

        let node_of = |kind: &str, node: &Value| {
            page.walker(json!({ "type": kind, "node": node["actor"] }))["node"]["nodeName"].clone()
        };
        assert_eq!(node_of("previousSibling", &div), "SPAN");
        assert_eq!(node_of("previousSibling", &span), Value::Null);
        assert_eq!(node_of("previousSibling", &page.root), Value::Null);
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
        assert_eq!(reply["nodes"], json!([]));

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
    fn mutations_are_announced_once_until_they_are_asked_for() {
        let page = InspectedPage::open();
        let div = page.find("div")["actor"].clone();
        page.bench.event(HostTopic::DomMutations, &attribute_mutation(4), &[]);
        page.bench.event(HostTopic::DomMutations, &attribute_mutation(4), &[]);
        let new_mutations = json!({ "type": "newMutations", "from": page.walker });
        assert_eq!(page.client.take_packets(), std::slice::from_ref(&new_mutations));

        let mutations = page.walker(json!({ "type": "getMutations" }));
        assert_eq!(mutations["mutations"].as_array().unwrap().len(), 2);
        assert_eq!(
            mutations["mutations"][0].to_string(),
            json!({ "target": div, "type": "attributes", "attributeName": "class", "newValue": "updated" }).to_string()
        );
        assert_eq!(
            page.find("div")["attrs"],
            json!([{ "name": "class", "value": "updated" }])
        );
        assert_eq!(page.walker(json!({ "type": "getMutations" }))["mutations"], json!([]));

        page.bench.event(HostTopic::DomMutations, &attribute_mutation(4), &[]);
        assert_eq!(page.client.take_packets(), [new_mutations]);
    }

    #[test]
    fn a_changed_list_of_children_names_the_nodes_that_the_client_knows() {
        let page = InspectedPage::open();
        let (body, div, span) = (page.find("body"), page.find("div"), page.find("span"));
        // The page counts a child that is nothing but whitespace, which the tree leaves out.
        let target = json!({
            "id": 3,
            "type": "element",
            "name": "BODY",
            "children": [
                { "id": 4, "type": "element", "name": "DIV" },
                { "id": 50, "type": "element", "name": "NAV" },
                { "id": 51, "type": "text", "name": "#text", "text": " " },
            ],
        });
        let mutation = json!({
            "target": 3,
            "serializedTarget": target.to_string(),
            "mutation": { "type": "childList", "added": [4, 50], "removed": [8, 10], "targetChildCount": 3 },
        });
        page.bench.event(HostTopic::DomMutations, &mutation, &[]);
        page.client.take_packets();
        assert_eq!(
            page.walker(json!({ "type": "getMutations" }))["mutations"][0].to_string(),
            json!({
                "target": body["actor"],
                "type": "childList",
                "added": [div["actor"]],
                "removed": [span["actor"]],
                "numChildren": 2,
            })
            .to_string()
        );
        let attached = page.walker(json!({ "type": "isInDOMTree", "node": span["actor"] }));
        assert_eq!(attached["attached"], false);
    }

    #[test]
    fn what_the_page_says_of_a_mutation_need_not_make_sense() {
        let page = InspectedPage::open();
        page.find("div");
        let with_target = |target: Value| {
            let mut mutation = attribute_mutation(4);
            mutation["serializedTarget"] = target;
            mutation
        };
        for mutation in [
            json!(null),
            json!({ "target": "4" }),
            with_target(json!("")),
            with_target(json!("7")),
            with_target(json!("{}")),
            with_target(json!(r#"{"id":5,"type":"text","name":"b"}"#)),
            with_target(json!(r#"{"id":4,"type":"element"}"#)),
            with_target(json!("[".repeat(100_000))),
            attribute_mutation(1000),
            // The client does not know of this one.
            attribute_mutation(9),
        ] {
            page.bench.event(HostTopic::DomMutations, &mutation, &[]);
        }
        assert_eq!(page.client.take_packets(), Vec::<Value>::new());
        assert_eq!(page.find("div")["displayType"], "grid");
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
        assert!(page.bench.host.is_subscribed(HostTopic::DomMutations));
        let walker = WalkerActor::register(&page.client.context(), &page.client.inspected_tab(TAB));
        assert!(walker.set_dom_tree(dom_tree()));
        walker.start_node_picker();
        page.bench.host.take_calls();
        old_walker.context().unregister();
        page.bench.pump();
        assert!(page.bench.host.is_subscribed(HostTopic::DomMutations));
        assert!(page.bench.host.is_subscribed(HostTopic::NodePicker));
        assert_eq!(page.bench.host.take_calls(), []);

        page.client.close();
        assert!(!page.bench.host.is_subscribed(HostTopic::DomMutations));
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
        assert_eq!(from_actor(&child, path.clone())["error"], error::UNKNOWN_ERROR);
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
