/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The accessibility tree, as a page describes it, and what it has in common with the DOM.
//!
//! The page may be compromised, so nothing it says about a tree is relied on. A node without a valid identifier is left
//! out, along with its children. So is one that is its own ancestor, or that the same description has twice.

use std::collections::HashMap;

use libwebcommon_rust::json::{Members, integer};
use serde_json::Value;

use crate::host::dom::NodeIdentifier;
use crate::json::Object;

/// What a tree keeps of a node, other than its place.
pub trait NodeData: Sized {
    /// Reads, and may take apart, the JSON of the node. Returns nothing if it is not that of a node.
    fn read(node: &mut Object) -> Option<Self>;

    /// Whether there is anything to see of the node.
    fn is_shown(&self) -> bool;
}

struct TreeNode<T> {
    data: T,
    parent: Option<NodeIdentifier>,
    children: Vec<NodeIdentifier>,
}

pub struct NodeTree<T> {
    root: NodeIdentifier,
    nodes: HashMap<NodeIdentifier, TreeNode<T>>,
}

/// What a page names the node by.
pub fn identifier_of(node: &Object) -> Option<NodeIdentifier> {
    match node.get("pseudo-element") {
        Some(pseudo_element) => Some(NodeIdentifier {
            id: node.integer("parent-id")?,
            pseudo_element: Some(integer(pseudo_element)?),
        }),
        None => Some(NodeIdentifier {
            id: node.integer("id")?,
            pseudo_element: None,
        }),
    }
}

fn take_children(node: &mut Object) -> Vec<Value> {
    match node.get_mut("children").map(Value::take) {
        Some(Value::Array(children)) => children,
        _ => Vec::new(),
    }
}

/// The string that the JSON of a node has under that name.
pub fn take_string(node: &mut Object, name: &str) -> Option<String> {
    match node.get_mut(name)?.take() {
        Value::String(string) => Some(string),
        _ => None,
    }
}

/// Whether the text is nothing but whitespace, as it is between most tags.
pub fn is_whitespace(text: &str) -> bool {
    text.bytes().all(|byte| matches!(byte, b'\t'..=b'\r' | b' '))
}

/// The `nodeType` of the DOM for the type of a node in the JSON, or 0 if that is not one of the DOM.
pub fn dom_node_type(type_name: &str) -> u16 {
    match type_name {
        "element" => 1,
        "text" => 3,
        "comment" => 8,
        "document" => 9,
        _ => 0,
    }
}

impl<T: NodeData> NodeTree<T> {
    /// Returns nothing if the JSON is not that of a node.
    pub fn read(root: Value) -> Option<Self> {
        let Value::Object(mut root) = root else {
            return None;
        };
        let identifier = identifier_of(&root)?;
        let node = TreeNode {
            data: T::read(&mut root).filter(T::is_shown)?,
            parent: None,
            children: Vec::new(),
        };
        let mut tree = Self {
            root: identifier,
            nodes: HashMap::from([(identifier, node)]),
        };
        tree.add_descendants(identifier, take_children(&mut root));
        Some(tree)
    }

    fn add_descendants(&mut self, parent: NodeIdentifier, children: Vec<Value>) {
        let mut to_add = vec![(parent, children)];
        while let Some((parent, children)) = to_add.pop() {
            let mut added = Vec::new();
            for child in children {
                let Value::Object(mut child) = child else {
                    continue;
                };
                let Some(identifier) = identifier_of(&child).filter(|child| !self.contains(*child)) else {
                    continue;
                };
                let Some(data) = T::read(&mut child).filter(T::is_shown) else {
                    continue;
                };
                let node = TreeNode {
                    data,
                    parent: Some(parent),
                    children: Vec::new(),
                };
                self.nodes.insert(identifier, node);
                added.push(identifier);
                to_add.push((identifier, take_children(&mut child)));
            }
            if let Some(parent) = self.nodes.get_mut(&parent) {
                parent.children = added;
            }
        }
    }

    pub fn root(&self) -> NodeIdentifier {
        self.root
    }

    pub fn contains(&self, node: NodeIdentifier) -> bool {
        self.nodes.contains_key(&node)
    }

    pub fn data(&self, node: NodeIdentifier) -> Option<&T> {
        self.nodes.get(&node).map(|node| &node.data)
    }

    pub fn parent(&self, node: NodeIdentifier) -> Option<NodeIdentifier> {
        self.nodes.get(&node)?.parent
    }

    pub fn children(&self, node: NodeIdentifier) -> &[NodeIdentifier] {
        self.nodes.get(&node).map_or(&[], |node| &node.children)
    }

    /// The place of the node among the children of its parent.
    pub fn index_in_parent(&self, node: NodeIdentifier) -> Option<usize> {
        let siblings = self.children(self.parent(node)?);
        siblings.iter().position(|sibling| *sibling == node)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct TestNode(String);

    impl NodeData for TestNode {
        fn read(node: &mut Object) -> Option<Self> {
            take_string(node, "name").map(Self)
        }

        fn is_shown(&self) -> bool {
            !is_whitespace(&self.0)
        }
    }

    fn id(id: i64) -> NodeIdentifier {
        NodeIdentifier {
            id,
            pseudo_element: None,
        }
    }

    fn node(id: i64, children: &[Value]) -> Value {
        json!({ "id": id, "name": format!("n{id}"), "children": children })
    }

    fn in_order(tree: &NodeTree<TestNode>) -> Vec<i64> {
        let mut nodes = Vec::new();
        let mut next_nodes = vec![tree.root()];
        while let Some(node) = next_nodes.pop() {
            nodes.push(node.id);
            next_nodes.extend(tree.children(node).iter().rev());
        }
        assert_eq!(
            nodes.len(),
            tree.nodes.len(),
            "nodes that are not reached from the root"
        );
        for (identifier, node) in &tree.nodes {
            for child in &node.children {
                assert_eq!(tree.parent(*child), Some(*identifier));
            }
        }
        nodes
    }

    #[test]
    fn nodes_that_make_no_sense_are_left_out() {
        for root in [
            json!(null),
            json!([]),
            json!({}),
            json!({ "id": 1 }),
            json!({ "name": "a" }),
            json!({ "id": "1", "name": "a" }),
            json!({ "id": 1.5, "name": "a" }),
            json!({ "id": 1, "name": " \n" }),
        ] {
            assert!(NodeTree::<TestNode>::read(root).is_none());
        }

        let tree = NodeTree::<TestNode>::read(node(
            1,
            &[
                json!(5),
                json!({ "name": "no identifier", "children": [node(10, &[])] }),
                json!({ "id": 2, "name": "b", "children": 7 }),
                json!({ "id": 3, "name": "" }),
                json!({ "name": "no parent", "pseudo-element": 1 }),
                json!({ "name": "a number too large", "pseudo-element": 256, "parent-id": 1 }),
                json!({ "name": "not a number", "pseudo-element": "1", "parent-id": 1 }),
                json!({ "name": "fine", "pseudo-element": 1, "parent-id": 1 }),
                node(1, &[node(11, &[])]),
                node(2, &[node(12, &[])]),
                node(4, &[]),
            ],
        ))
        .unwrap();
        assert_eq!(in_order(&tree), [1, 2, 1, 4]);
        assert_eq!(tree.index_in_parent(id(4)), Some(2));
        assert_eq!(tree.index_in_parent(id(1)), None);
        assert_eq!(tree.index_in_parent(id(12)), None);
    }
}
