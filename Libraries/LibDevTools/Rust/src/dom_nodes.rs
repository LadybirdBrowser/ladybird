/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The nodes of a page that a client knows of, and what happens to them until the client asks.
//!
//! The page keeps the tree, as a large one is too much to send. So the server only ever has the nodes that the client
//! was told of. The page may be compromised, so nothing it says about a node is relied on.

use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};

use libwebcommon_rust::json::{Members, integer};
use serde_json::{Value, json};

use crate::actor::Actor;
use crate::actors::node::NodeActor;
use crate::host::NodeId;
use crate::host::dom::NodeIdentifier;
use crate::json::Object;
use crate::node_tree::{dom_node_type, identifier_of, take_string};

/// How many changes wait for the client. There is one for each attribute that the page ever gave a node.
const MAXIMUM_PENDING_CHANGE_COUNT: usize = 10_000;

/// How many new children of a node a change names. A client that hears of more asks for all children.
const MAXIMUM_ADDED_CHILD_COUNT: usize = 1000;

const HTML_NAMESPACE: &str = "http://www.w3.org/1999/xhtml";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DomNodeKind {
    Element,
    ShadowRoot,
    PseudoElement,
    #[default]
    Other,
}

/// A node as the page describes it.
pub struct DomNode {
    pub identifier: NodeIdentifier,
    pub parent: Option<NodeIdentifier>,
    pub kind: DomNodeKind,
    pub node_type: u16,
    pub name: String,
    pub namespace: Option<String>,
    /// What a text or a comment says.
    pub value: Option<String>,
    pub attributes: Vec<(String, String)>,
    pub display: Option<String>,
    pub shadow_root_mode: Option<String>,
    pub is_visible: bool,
    pub is_scrollable: bool,
    pub is_shadow_host: bool,
    pub child_count: usize,
}

impl DomNode {
    /// Returns nothing if the JSON is not that of a node.
    pub fn read(node: Value) -> Option<Self> {
        let Value::Object(mut node) = node else {
            return None;
        };
        let identifier = identifier_of(&node)?;
        let name = take_string(&mut node, "name")?;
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
            identifier,
            parent: node.integer("parent-id").map(NodeIdentifier::of_dom_node),
            kind,
            node_type,
            name,
            namespace: take_string(&mut node, "namespace"),
            value: value_name.and_then(|value_name| take_string(&mut node, value_name)),
            attributes,
            display: take_string(&mut node, "display"),
            shadow_root_mode: take_string(&mut node, "mode"),
            is_visible: node.bool("visible").unwrap_or(false),
            is_scrollable: node.bool("scrollable").unwrap_or(false),
            is_shadow_host: node.bool("shadow-host").unwrap_or(false),
            child_count: node.integer("child-count").unwrap_or(0),
        })
    }

    pub fn namespace(&self) -> &str {
        self.namespace.as_deref().unwrap_or(HTML_NAMESPACE)
    }

    /// The name as it is shown. Only the names of HTML do not tell capitals apart.
    pub fn display_name(&self) -> String {
        if self.kind == DomNodeKind::Element && self.namespace() != HTML_NAMESPACE {
            return self.name.clone();
        }
        self.name.to_ascii_lowercase()
    }
}

/// The nodes that the member of an answer has.
pub fn read_nodes(answer: &mut Object, name: &str) -> Vec<DomNode> {
    match answer.get_mut(name).map(Value::take) {
        Some(Value::Array(nodes)) => nodes.into_iter().filter_map(DomNode::read).collect(),
        _ => Vec::new(),
    }
}

struct KnownNode {
    actor: Weak<NodeActor>,
    parent: Option<NodeIdentifier>,
    /// Those of its children that are known as well.
    children: HashSet<NodeIdentifier>,
    kind: DomNodeKind,
    is_visible: bool,
}

/// The nodes that have an actor, as the client was told of them.
#[derive(Default)]
pub struct KnownNodes(HashMap<NodeIdentifier, KnownNode>);

impl KnownNodes {
    pub fn actor(&self, node: NodeIdentifier) -> Option<Rc<NodeActor>> {
        self.0.get(&node)?.actor.upgrade()
    }

    pub fn contains(&self, node: NodeIdentifier) -> bool {
        self.0.contains_key(&node)
    }

    /// The nodes among those that the member of a change lists.
    pub fn listed_in(&self, change: &Object, name: &str) -> Vec<NodeIdentifier> {
        let nodes = change.array(name).filter_map(integer::<NodeId>);
        let nodes = nodes.map(NodeIdentifier::of_dom_node);
        nodes.filter(|node| self.contains(*node)).collect()
    }

    pub fn add(&mut self, node: NodeIdentifier, actor: &Rc<NodeActor>) {
        let known_node = KnownNode {
            actor: Rc::downgrade(actor),
            parent: None,
            children: HashSet::new(),
            kind: DomNodeKind::default(),
            is_visible: false,
        };
        self.0.insert(node, known_node);
    }

    pub fn kind(&self, node: NodeIdentifier) -> DomNodeKind {
        self.0.get(&node).map(|node| node.kind).unwrap_or_default()
    }

    pub fn is_visible(&self, node: NodeIdentifier) -> bool {
        self.0.get(&node).is_some_and(|node| node.is_visible)
    }

    /// Keeps what matters of what the page says of a node, if it is known.
    pub fn update(&mut self, node: &DomNode) {
        let Some(known_node) = self.0.get_mut(&node.identifier) else {
            return;
        };
        known_node.kind = node.kind;
        known_node.is_visible = node.is_visible;
        self.set_parent(node.identifier, node.parent);
    }

    pub fn set_parent(&mut self, node: NodeIdentifier, parent: Option<NodeIdentifier>) {
        let Some(known_node) = self.0.get_mut(&node) else {
            return;
        };
        let old_parent = std::mem::replace(&mut known_node.parent, parent);
        if old_parent == parent {
            return;
        }
        if let Some(old_parent) = old_parent.and_then(|parent| self.0.get_mut(&parent)) {
            old_parent.children.remove(&node);
        }
        if let Some(parent) = parent.and_then(|parent| self.0.get_mut(&parent)) {
            parent.children.insert(node);
        }
    }

    pub fn parent(&self, node: NodeIdentifier) -> Option<NodeIdentifier> {
        self.0.get(&node)?.parent
    }

    /// Forgets the node and all below it, and gives their actors.
    pub fn take(&mut self, node: NodeIdentifier) -> Vec<Rc<NodeActor>> {
        self.set_parent(node, None);
        let mut actors = Vec::new();
        let mut nodes = vec![node];
        while let Some(node) = nodes.pop() {
            if let Some(node) = self.0.remove(&node) {
                nodes.extend(node.children);
                actors.extend(node.actor.upgrade());
            }
        }
        actors
    }

    pub fn take_all(&mut self) -> Vec<Rc<NodeActor>> {
        let nodes = std::mem::take(&mut self.0);
        nodes.into_values().filter_map(|node| node.actor.upgrade()).collect()
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum ChangedPart {
    Attribute(String),
    CharacterData,
    ChildList,
}

enum Change {
    Value(Option<String>),
    ChildList {
        added: Vec<NodeIdentifier>,
        removed: Vec<NodeIdentifier>,
        /// All nodes that were added, as the client may not know of them. Nothing where the page does not say which
        /// children changed, or where there are too many.
        added_ids: Option<Vec<NodeId>>,
        child_count: usize,
    },
}

/// The changes that the client has yet to ask for. Those of the same part of a node become one, so that a page that
/// changes all the time does not fill the memory while the client is busy.
#[derive(Default)]
pub struct DomChanges {
    changes: Vec<(NodeIdentifier, ChangedPart, Change)>,
    places: HashMap<(NodeIdentifier, ChangedPart), usize>,
}

impl DomChanges {
    /// Notes what the page says happened, with the node as it is now. Returns whether that was a change.
    pub fn note(&mut self, mut change: Object, target: DomNode, known_nodes: &KnownNodes) -> bool {
        let node = target.identifier;
        let (part, change) = match change.string("type") {
            Some("attributes") => {
                let Some(name) = take_string(&mut change, "name") else {
                    return false;
                };
                let value = take_string(&mut change, "value");
                (ChangedPart::Attribute(name), Change::Value(value))
            }
            Some("characterData") => (ChangedPart::CharacterData, Change::Value(target.value)),
            Some("childList") => {
                let added_ids: Vec<NodeId> = change.array("added").filter_map(integer).collect();
                let is_named = !added_ids.is_empty() || change.array("removed").next().is_some();
                let child_list = Change::ChildList {
                    added: known_nodes.listed_in(&change, "added"),
                    removed: known_nodes.listed_in(&change, "removed"),
                    added_ids: Some(added_ids).filter(|ids| is_named && ids.len() <= MAXIMUM_ADDED_CHILD_COUNT),
                    child_count: target.child_count,
                };
                (ChangedPart::ChildList, child_list)
            }
            _ => return false,
        };
        let count = self.changes.len();
        let place = *self.places.entry((node, part.clone())).or_insert(count);
        match self.changes.get_mut(place) {
            Some((_, _, old_change)) => old_change.follow_with(change),
            None => self.changes.push((node, part, change)),
        }
        true
    }

    /// Whether there are more changes than a client should still get.
    pub fn are_too_many(&self) -> bool {
        self.changes.len() > MAXIMUM_PENDING_CHANGE_COUNT
    }

    /// The changes as the client reads them. Nodes that it does not know of are left out.
    pub fn take(&mut self, nodes: &KnownNodes) -> Vec<Value> {
        self.places.clear();
        let actor_name = |node: NodeIdentifier| Some(nodes.actor(node)?.context().name().to_owned());
        let actor_names = |nodes: Vec<NodeIdentifier>| nodes.into_iter().filter_map(actor_name).collect::<Vec<_>>();
        let changes = std::mem::take(&mut self.changes).into_iter();
        let changes = changes.filter_map(|(target, part, change)| {
            let target = actor_name(target)?;
            Some(match (part, change) {
                (ChangedPart::Attribute(name), Change::Value(value)) => json!({
                    "target": target,
                    "type": "attributes",
                    "attributeName": name,
                    "newValue": value,
                }),
                (_, Change::Value(value)) => json!({
                    "target": target,
                    "type": "characterData",
                    "newValue": value,
                }),
                (
                    _,
                    Change::ChildList {
                        added,
                        removed,
                        added_ids,
                        child_count,
                    },
                ) => json!({
                    "target": target,
                    "type": "childList",
                    "added": actor_names(added),
                    "removed": actor_names(removed),
                    // NB: Firefox does not know this one. It is for the client that puts the new children into a long list
                    //     without asking for all of it.
                    "addedIds": added_ids,
                    "numChildren": child_count,
                }),
            })
        });
        changes.collect()
    }

    pub fn clear(&mut self) {
        self.changes.clear();
        self.places.clear();
    }
}

impl Change {
    fn follow_with(&mut self, next: Change) {
        if let (
            Change::ChildList {
                added,
                removed,
                added_ids,
                child_count,
            },
            Change::ChildList {
                added: next_added,
                removed: next_removed,
                added_ids: next_added_ids,
                child_count: next_child_count,
            },
        ) = (&mut *self, &next)
        {
            // NB: One that left again stays listed, and then has no place among the children.
            let all_added_ids = added_ids.take().zip(next_added_ids.as_ref());
            let all_added_ids = all_added_ids.map(|(mut ids, next_ids)| {
                let listed: HashSet<_> = ids.iter().copied().collect();
                ids.extend(next_ids.iter().filter(|id| !listed.contains(id)));
                ids
            });
            *added_ids = all_added_ids.filter(|ids| ids.len() <= MAXIMUM_ADDED_CHILD_COUNT);

            let newer: HashSet<_> = next_added.iter().chain(next_removed).copied().collect();
            added.retain(|node| !newer.contains(node));
            removed.retain(|node| !newer.contains(node));
            added.extend(next_added);
            removed.extend(next_removed);
            *child_count = *next_child_count;
            return;
        }
        *self = next;
    }
}
