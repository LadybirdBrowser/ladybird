/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;

// The DOM shape layout, painting and style computation read from the style mirror. Every answer
// is an ID or a value, so readers do not depend on how the mirror stores its relations.
impl RetainedState {
    pub(crate) fn shadow_including_preorder(&self, node: StyleNodeID) -> impl Iterator<Item = StyleNodeID> + '_ {
        let root = std::iter::successors(Some(node), |&node| self.parent_or_shadow_host(node)).last();
        std::iter::successors(root, |&node| {
            if let Some(child) = self.shadow_root_of(node).or_else(|| self.first_element_child(node)) {
                return Some(child);
            }
            let mut current = node;
            loop {
                if let Some(host) = self.host_of(current) {
                    if let Some(light_child) = self.first_element_child(host) {
                        return Some(light_child);
                    }
                    current = host;
                } else {
                    if let Some(sibling) = self.next_element_sibling(current) {
                        return Some(sibling);
                    }
                    current = self.dom_parent(current)?;
                }
            }
        })
    }

    pub(crate) fn precedes_in_shadow_including_order(
        &self,
        a: StyleNodeID,
        b: StyleNodeID,
        remaining: &mut usize,
    ) -> Option<bool> {
        let mut chain = |node| {
            let mut path = smallvec::SmallVec::<[StyleNodeID; 16]>::new();
            let mut next = Some(node);
            while let Some(node) = next {
                *remaining = remaining.checked_sub(1)?;
                path.push(node);
                next = self.parent_or_shadow_host(node);
            }
            Some(path)
        };
        let (mut left, mut right) = (chain(a)?, chain(b)?);
        if left.last() != right.last() {
            return None;
        }
        while !left.is_empty() && left.last() == right.last() {
            left.pop();
            right.pop();
        }
        let (Some(&first), Some(&second)) = (left.last(), right.last()) else {
            return Some(left.is_empty() && !right.is_empty());
        };
        // The shadow root precedes every light child of its host, but isn't in the sibling chain.
        if self.host_of(first).is_some() {
            return Some(true);
        }
        if self.host_of(second).is_some() {
            return Some(false);
        }
        let (mut next_a, mut next_b) = (first, second);
        loop {
            *remaining = remaining.checked_sub(2)?;
            let Some(next) = self.next_element_sibling(next_a) else {
                return Some(false);
            };
            if next == second {
                return Some(true);
            }
            next_a = next;
            let Some(next) = self.next_element_sibling(next_b) else {
                return Some(true);
            };
            if next == first {
                return Some(false);
            }
            next_b = next;
        }
    }

    /// The DOM parent of an element, shadow root or the document element: an element, a shadow
    /// root or the document.
    #[must_use]
    pub fn dom_parent(&self, node: StyleNodeID) -> Option<StyleNodeID> {
        self.projection.parent(node)
    }

    /// The DOM parent of an element, where a shadow root stands for its host.
    #[must_use]
    pub fn parent_element_or_host(&self, node: StyleNodeID) -> Option<StyleNodeID> {
        self.projection
            .parent(node)
            .map(|parent| self.projection.host_of(parent).unwrap_or(parent))
    }

    /// The DOM parent of a node, or the host of a shadow root.
    #[must_use]
    pub fn parent_or_shadow_host(&self, node: StyleNodeID) -> Option<StyleNodeID> {
        self.projection.parent_or_shadow_host(node)
    }

    /// The tree scope the element is in.
    #[must_use]
    pub fn element_tree_scope(&self, node: StyleNodeID) -> TreeScopeID {
        self.projection.tree_scope(node)
    }

    #[must_use]
    pub fn first_element_child(&self, node: StyleNodeID) -> Option<StyleNodeID> {
        self.projection.first_element_child(node)
    }

    #[must_use]
    pub fn next_element_sibling(&self, node: StyleNodeID) -> Option<StyleNodeID> {
        self.projection.next_element_sibling(node)
    }

    /// Whether the node stands in the mirror only to carry relations, as the document and a
    /// shadow root do, rather than being an element.
    #[must_use]
    pub fn is_relation_only(&self, node: StyleNodeID) -> bool {
        self.tree.is_relation_only(node)
    }

    /// Whether `node` is `root` or is under it, crossing into shadow trees.
    #[must_use]
    pub fn is_in_shadow_including_subtree_of(&self, node: StyleNodeID, root: StyleNodeID) -> bool {
        if node == root {
            return true;
        }
        // A text node has no projection row, so it is answered for by the element it is linked
        // under.
        let element = match node.text_index() {
            Some(_) => match self.tree.text_parent(node) {
                Some(parent) => parent,
                None => return false,
            },
            None => node,
        };
        self.projection.is_in_shadow_including_subtree_of(element, root)
    }

    /// The shadow root the element `host` hosts, if any.
    #[must_use]
    pub fn shadow_root_of(&self, host: StyleNodeID) -> Option<StyleNodeID> {
        self.projection.shadow_root_of(host)
    }

    /// The host of the shadow root `shadow_root`, or none for any other node.
    #[must_use]
    pub fn host_of(&self, shadow_root: StyleNodeID) -> Option<StyleNodeID> {
        self.projection.host_of(shadow_root)
    }

    /// The host of the shadow tree the node is in, if any.
    #[must_use]
    pub fn shadow_host_of(&self, node: StyleNodeID) -> Option<StyleNodeID> {
        self.projection.shadow_host_of(node)
    }

    /// The slot the element or text node is assigned to, if any.
    #[must_use]
    pub fn assigned_slot_of(&self, node: StyleNodeID) -> Option<StyleNodeID> {
        self.projection.assigned_slot_of(node)
    }

    /// The two ways shadow DOM can supply an element's children, from the same row.
    pub(crate) fn shadow_root_and_assigned_nodes(&self, node: StyleNodeID) -> (Option<StyleNodeID>, &[StyleNodeID]) {
        self.projection.shadow_root_and_assigned_nodes(node)
    }

    /// How many nodes are assigned to the slot.
    #[must_use]
    pub fn assigned_node_count(&self, slot: StyleNodeID) -> usize {
        self.projection.assigned_nodes_of(slot).len()
    }

    /// The node at `index` among those assigned to the slot, in assignment order.
    #[must_use]
    pub fn assigned_node(&self, slot: StyleNodeID, index: usize) -> StyleNodeID {
        self.projection.assigned_nodes_of(slot)[index]
    }

    /// The nodes assigned to the slot, in assignment order.
    #[must_use]
    pub fn assigned_nodes_of(&self, slot: StyleNodeID) -> &[StyleNodeID] {
        self.projection.assigned_nodes_of(slot)
    }

    /// The element a node inherits from: the slot it is assigned to, its parent, or the host of the shadow root it is a
    /// child of.
    #[must_use]
    pub fn inheritance_parent(&self, node: StyleNodeID) -> Option<StyleNodeID> {
        if node.text_index().is_none() {
            return self.projection.inheritance_parent(node);
        }
        self.text_inheritance_parent(node, self.text_parent(node))
    }

    pub(super) fn text_inheritance_parent(
        &self,
        node: StyleNodeID,
        dom_parent: Option<StyleNodeID>,
    ) -> Option<StyleNodeID> {
        if let Some(slot) = self.assigned_slot_of(node) {
            return Some(slot);
        }
        let parent = dom_parent?;
        Some(self.host_of(parent).unwrap_or(parent))
    }

    #[must_use]
    pub(crate) fn text_flags(&self, node: StyleNodeID) -> super::tree::TextFlags {
        self.tree.text_flags(node)
    }

    /// The node's DOM children in order, text nodes included.
    pub fn dom_children(&self, node: StyleNodeID) -> impl Iterator<Item = StyleNodeID> + '_ {
        self.tree.dom_children(node)
    }

    /// The first node in the DOM child sequence of `node`, which [`Self::dom_children`] starts with.
    #[must_use]
    pub fn first_dom_child(&self, node: StyleNodeID) -> Option<StyleNodeID> {
        self.tree.first_dom_child(node)
    }

    #[must_use]
    pub fn next_sibling_in_dom_order(&self, node: StyleNodeID) -> Option<StyleNodeID> {
        self.tree.next_sibling_in_dom_order(node)
    }

    #[must_use]
    pub fn previous_sibling_in_dom_order(&self, node: StyleNodeID) -> Option<StyleNodeID> {
        self.tree.previous_sibling_in_dom_order(node)
    }

    /// The DOM parent of a text node, or none for anything else.
    #[must_use]
    pub fn text_parent(&self, node: StyleNodeID) -> Option<StyleNodeID> {
        self.tree.text_parent(node)
    }

    /// The element at `index` in the top layer, in the order the elements were added.
    #[must_use]
    pub fn top_layer_element(&self, index: usize) -> Option<StyleNodeID> {
        self.tree.top_layer().get(index).copied()
    }
}
