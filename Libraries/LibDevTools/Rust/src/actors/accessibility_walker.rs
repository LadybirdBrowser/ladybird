/*
 * Copyright (c) 2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::RefCell;
use std::rc::Rc;

use libwebcommon_rust::json::Members;
use serde_json::{Value, json};

use crate::actor::{Actor, ActorContext, ActorMap};
use crate::actors::accessibility_node::AccessibilityNodeActor;
use crate::host::dom::NodeIdentifier;
use crate::json::Object;
use crate::node_tree::{NodeData, NodeTree, dom_node_type, is_whitespace, take_string};
use crate::reply::Request;

pub struct AccessibleNode {
    name: String,
    role: String,
    description: String,
    node_type: u16,
    is_shown: bool,
}

impl NodeData for AccessibleNode {
    fn read(node: &mut Object) -> Option<Self> {
        Some(Self {
            node_type: dom_node_type(node.string("type")?),
            is_shown: !node.string("text").is_some_and(is_whitespace),
            role: take_string(node, "role")?,
            name: take_string(node, "name").unwrap_or_default(),
            description: take_string(node, "description").unwrap_or_default(),
        })
    }

    fn is_shown(&self) -> bool {
        self.is_shown
    }
}

/// The accessibility tree, as it was when the client last asked for it.
pub struct AccessibilityWalkerActor {
    context: Rc<ActorContext>,
    tree: RefCell<Option<NodeTree<AccessibleNode>>>,
    node_actors: ActorMap<NodeIdentifier, AccessibilityNodeActor>,
}

impl AccessibilityWalkerActor {
    pub fn register(parent: &Rc<ActorContext>) -> Rc<Self> {
        parent.register_child("accessibility-walker", |context| Self {
            context,
            tree: RefCell::default(),
            node_actors: ActorMap::default(),
        })
    }

    /// Returns whether this is an accessibility tree. If not, the walker keeps what it has.
    pub fn set_accessibility_tree(&self, accessibility_tree: Value) -> bool {
        let Some(tree) = NodeTree::read(accessibility_tree) else {
            return false;
        };
        self.tree.replace(Some(tree));
        true
    }

    fn serialize_node(self: &Rc<Self>, tree: &NodeTree<AccessibleNode>, identifier: NodeIdentifier) -> Value {
        let Some(node) = tree.data(identifier) else {
            return Value::Null;
        };
        let actor = self.node_actors.get_or_register(identifier, || {
            AccessibilityNodeActor::register(&self.context, identifier, Rc::downgrade(self))
        });
        json!({
            "actor": actor.context().name(),
            "name": node.name,
            "role": node.role,
            "useChildTargetToFetchChildren": false,
            "childCount": tree.children(identifier).len(),
            "checks": {},
        })
    }

    fn serialize_root(self: &Rc<Self>) -> Value {
        let tree = self.tree.borrow();
        tree.as_ref()
            .map_or(Value::Null, |tree| self.serialize_node(tree, tree.root()))
    }

    /// The children of the node, if the tree has it.
    pub fn serialize_children(self: &Rc<Self>, node: NodeIdentifier) -> Option<Vec<Value>> {
        let tree = self.tree.borrow();
        let tree = tree.as_ref().filter(|tree| tree.contains(node))?;
        let children = tree.children(node).iter();
        Some(children.map(|child| self.serialize_node(tree, *child)).collect())
    }

    /// How the node relates to others, if the tree has it.
    pub fn serialize_relations(self: &Rc<Self>, node: NodeIdentifier) -> Option<Vec<Value>> {
        let tree = self.tree.borrow();
        let tree = tree.as_ref().filter(|tree| tree.contains(node))?;
        let relation_to_root =
            |relation: &str| json!({ "targets": [self.serialize_node(tree, tree.root())], "type": relation });
        let mut relations = Vec::new();
        // For the root node, list itself as an "embeds" relation.
        if node == tree.root() {
            relations.push(relation_to_root("embeds"));
        }
        // For all nodes, list the root as the "containing document" relation.
        relations.push(relation_to_root("containing document"));
        // FIXME: Figure out what other relations we need to report here.
        Some(relations)
    }

    /// The rest of what there is to know of the node, if the tree has it.
    pub fn serialize_properties(&self, identifier: NodeIdentifier) -> Option<Value> {
        let tree = self.tree.borrow();
        let tree = tree.as_ref()?;
        let node = tree.data(identifier)?;
        Some(json!({
            // FIXME: Populate the actions, attributes and states.
            "actions": [],
            "attributes": {},
            "description": node.description,
            "domNodeType": node.node_type,
            "indexInParent": tree.index_in_parent(identifier).unwrap_or(0),
            // FIXME: Value of the accesskey attribute
            "keyboardShortcut": "",
            "states": [],
            // FIXME: Implement
            "value": "",
        }))
    }
}

impl Actor for AccessibilityWalkerActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, data: _, reply } = request;
        match kind.as_str() {
            "children" => reply.send(json!({ "children": [self.serialize_root()] })),
            // Blank response is expected.
            "hideTabbingOrder" => reply.done(),
            // FIXME: Highlight things.
            "highlightAccessible" => reply.send(json!({ "value": false })),
            // FIXME: Unhighlight things.
            "unhighlight" => reply.done(),
            _ => reply.unrecognized(&kind),
        }
    }
}
