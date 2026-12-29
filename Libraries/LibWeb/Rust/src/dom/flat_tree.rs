/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Boundary points in the flat tree. The assigned nodes of every slot must be up to date.

use core::cmp::Ordering;

use super::highlight_states::child_at_index;
use super::node_class::NodeClassId;
use super::node_ref::NodeRef;
use super::queries::flat_tree_parent;
use super::slots::{assigned_node, assigned_node_count, is_slot};

pub(crate) trait FlatTree: Copy {
    type Node: Copy + PartialEq;

    /// The parent of `node` in the flat tree, if it is in one and is not its root. That of a shadow root is its host.
    fn parent(self, node: Self::Node) -> Option<Self::Node>;
    fn children(self, node: Self::Node) -> impl Iterator<Item = Self::Node>;
    fn dom_parent(self, node: Self::Node) -> Option<Self::Node>;
    fn first_dom_child(self, node: Self::Node) -> Option<Self::Node>;
    fn is_character_data(self, node: Self::Node) -> bool;
}

/// The flat tree of a document.
#[derive(Clone, Copy)]
pub(crate) enum Document {
    /// With all shadow trees, and without the nodes that no slot shows.
    Rendered,
}

impl FlatTree for Document {
    type Node = NodeRef;

    fn parent(self, node: NodeRef) -> Option<NodeRef> {
        flat_tree_parent(node)
    }

    fn children(self, node: NodeRef) -> impl Iterator<Item = NodeRef> {
        let assigned_count = match is_slot(node) {
            true => assigned_node_count(node),
            false => 0,
        };
        let parent = node.shadow_root().unwrap_or(node);
        let children = (assigned_count == 0).then(|| parent.children());
        (0..assigned_count)
            .map(move |index| assigned_node(node, index))
            .chain(children.into_iter().flatten())
    }

    fn dom_parent(self, node: NodeRef) -> Option<NodeRef> {
        node.parent()
    }

    fn first_dom_child(self, node: NodeRef) -> Option<NodeRef> {
        node.first_child()
    }

    fn is_character_data(self, node: NodeRef) -> bool {
        node.class_id().is_a(NodeClassId::CharacterData)
    }
}

impl Document {
    /// How the boundary point `a` compares to `b`, or none where they are not in the same flat tree.
    pub(crate) fn compare(self, a: (NodeRef, u32), b: (NodeRef, u32)) -> Option<Ordering> {
        let leaves_out = |node| {
            core::iter::successors(Some(node), |&node| self.parent(node))
                .last()
                .is_some_and(|root| root.parent().is_some())
        };
        if leaves_out(a.0) || leaves_out(b.0) {
            return None;
        }
        BoundaryPlace::of_boundary_point(self, a).compare(self, &BoundaryPlace::of_boundary_point(self, b))
    }
}

/// A boundary point with its place in a tree.
pub(crate) struct BoundaryPlace<N = NodeRef> {
    /// The offset into the container, which only means something where the container is a text node.
    offset: u32,
    /// The child of the container that the boundary point is right before, or none after the last child.
    child: Option<N>,
    /// The inclusive ancestors of the container, from the root.
    path: Vec<N>,
}

impl BoundaryPlace {
    fn of_boundary_point(tree: Document, (node, offset): (NodeRef, u32)) -> Self {
        Self::in_flat_tree(tree, node, offset, child_at_index(node, offset))
    }
}

impl<N: Copy + PartialEq> BoundaryPlace<N> {
    /// The place in the flat tree of the boundary point (`node`, `offset`), which is right before `child`, or after the
    /// last child for none. The first and last boundary point in a host are around all it shows, and one before a child
    /// that no slot shows is at the end of the host.
    pub(crate) fn in_flat_tree(tree: impl FlatTree<Node = N>, node: N, offset: u32, mut child: Option<N>) -> Self {
        let mut container = node;
        if tree.dom_parent(node).is_none()
            && let Some(host) = tree.parent(node)
        {
            container = host;
        } else if child == tree.first_dom_child(node) {
            child = tree.children(node).next();
        } else if let Some(parent) = child.and_then(|child| tree.parent(child)) {
            container = parent;
        } else {
            child = None;
        }

        let mut path = vec![container];
        let mut current = container;
        loop {
            if let Some(parent) = tree.parent(current) {
                path.push(parent);
                current = parent;
            } else if let Some(parent) = tree.dom_parent(current) {
                container = parent;
                child = None;
                path = vec![parent];
                current = parent;
            } else {
                break;
            }
        }
        path.reverse();
        Self {
            offset: if container == node { offset } else { u32::MAX },
            child,
            path,
        }
    }

    /// How many nodes the paths to this place and `other` have in common.
    fn shared_path_length(&self, other: &Self) -> usize {
        self.path.iter().zip(&other.path).take_while(|(a, b)| a == b).count()
    }

    /// How this place compares to `other` in `tree`, or none where they are not in the same one.
    pub(crate) fn compare(&self, tree: impl FlatTree<Node = N>, other: &Self) -> Option<Ordering> {
        let shared = self.shared_path_length(other);
        let common_ancestor = *self.path.get(shared.checked_sub(1)?)?;
        if tree.is_character_data(common_ancestor) {
            return Some(self.offset.cmp(&other.offset));
        }
        let (path_child, other_path_child) = (self.path.get(shared).copied(), other.path.get(shared).copied());
        let order = match (path_child.or(self.child), other_path_child.or(other.child)) {
            (a, b) if a == b => Ordering::Equal,
            (None, _) => Ordering::Greater,
            (_, None) => Ordering::Less,
            (Some(a), Some(b)) => match tree.children(common_ancestor).find(|&child| child == a || child == b) {
                Some(first) if first == a => Ordering::Less,
                _ => Ordering::Greater,
            },
        };
        // A boundary point right before a child comes before everything in that child.
        Some(order.then(path_child.is_some().cmp(&other_path_child.is_some())))
    }
}
