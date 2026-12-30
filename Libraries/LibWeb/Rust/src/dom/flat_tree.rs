/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Boundary points in the flat tree, and what lies between them, as the user sees a selection: into shadow trees, and
//! with slotted nodes where their slot shows them. The assigned nodes of every slot must be up to date.
//!
//! The main thread walks the nodes of the document, and a clock lane walks those the style engine mirrors, by the same
//! steps, so that both highlight the same nodes.

use core::cmp::Ordering;

use super::editability::is_editable_or_editing_host;
use super::highlight_states::child_at_index;
use super::node_class::NodeClassId;
use super::node_core::NodeType;
use super::node_ref::NodeRef;
use super::queries::flat_tree_parent;
use super::slots::{assigned_node, assigned_node_count, is_slot};
use crate::painting::paintable_data::{
    SELECTION_STATE_END, SELECTION_STATE_FULL, SELECTION_STATE_START, SELECTION_STATE_START_AND_END,
};
use crate::stage::MainThread;

pub(crate) trait FlatTree: Copy {
    type Node: Copy + PartialEq;

    /// The parent of `node` in the flat tree, if it is in one and is not its root. That of a shadow root is its host.
    fn parent(self, node: Self::Node) -> Option<Self::Node>;
    fn children(self, node: Self::Node) -> impl Iterator<Item = Self::Node>;
    fn dom_parent(self, node: Self::Node) -> Option<Self::Node>;
    fn first_dom_child(self, node: Self::Node) -> Option<Self::Node>;
    fn is_character_data(self, node: Self::Node) -> bool;

    /// The children of `node` after its child `after`, or all of them for none.
    fn children_after(self, node: Self::Node, after: Option<Self::Node>) -> impl Iterator<Item = Self::Node> {
        let mut children = self.children(node);
        if let Some(after) = after {
            children.find(|&child| child == after);
        }
        children
    }

    /// Whether the child `a` of `node` comes before its child `b`.
    fn has_child_before(self, node: Self::Node, a: Self::Node, b: Self::Node) -> bool {
        self.children(node).find(|&child| child == a || child == b) == Some(a)
    }

    /// `node` and its ancestors in the flat tree.
    fn inclusive_ancestors(self, node: Self::Node) -> impl Iterator<Item = Self::Node> {
        core::iter::successors(Some(node), move |&node| self.parent(node))
    }
}

/// The flat tree of a document.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Document {
    /// With all shadow trees, and without the nodes that no slot shows.
    Rendered,
    /// With each user agent internal shadow tree as a flat tree of its own, and with the DOM children of its host in
    /// the host, so that a selection around a form control or a details element reaches no internals of it. Nodes that
    /// no slot shows have their place at the end of the host.
    Selectable,
    /// The DOM itself, without any shadow trees.
    Dom,
}

impl FlatTree for Document {
    type Node = NodeRef;

    fn parent(self, node: NodeRef) -> Option<NodeRef> {
        if self == Self::Dom {
            return node.parent();
        }
        if self == Self::Selectable {
            let is_internal = |node: NodeRef| node.is_user_agent_internal_shadow_root();
            let parent = node.parent();
            if is_internal(node)
                || parent.is_some_and(|parent| is_internal(parent) || parent.shadow_root().is_some_and(is_internal))
            {
                return parent;
            }
        }
        flat_tree_parent(node)
    }

    #[inline(always)]
    fn children(self, node: NodeRef) -> impl Iterator<Item = NodeRef> {
        self.children_after(node, None)
    }

    #[inline(always)]
    fn children_after(self, node: NodeRef, after: Option<NodeRef>) -> impl Iterator<Item = NodeRef> {
        // OPTIMIZATION: The next siblings of a node that is not assigned to a slot of this tree follow it here too,
        //               which saves the walk to it from the first child.
        if let Some(after) = after
            && self.slot_around(after).is_none()
        {
            return Children::From(after.next_sibling());
        }
        let is_left_out = |shadow_root: NodeRef| match self {
            Self::Rendered => false,
            Self::Selectable => shadow_root.is_user_agent_internal_shadow_root(),
            Self::Dom => true,
        };
        let assigned_count = match is_slot(node) && !is_left_out(node.root()) {
            true => assigned_node_count(node),
            false => 0,
        };
        let mut children = match assigned_count {
            0 => {
                let parent = node.shadow_root().filter(|&root| !is_left_out(root)).unwrap_or(node);
                Children::From(parent.first_child())
            }
            _ => Children::Assigned(node, 0..assigned_count),
        };
        if let Some(after) = after {
            children.find(|&child| child == after);
        }
        children
    }

    fn has_child_before(self, node: NodeRef, a: NodeRef, b: NodeRef) -> bool {
        // OPTIMIZATION: A walk on from both children at once is short if they are near each other, or near the last
        //               child.
        let (mut after_a, mut after_b) = (self.children_after(node, Some(a)), self.children_after(node, Some(b)));
        loop {
            match (after_a.next(), after_b.next()) {
                (Some(child), _) if child == b => return true,
                (_, Some(child)) if child == a => return false,
                (Some(_), Some(_)) => {}
                (after_a, _) => return after_a.is_some(),
            }
        }
    }

    fn dom_parent(self, node: NodeRef) -> Option<NodeRef> {
        node.parent()
    }

    fn first_dom_child(self, node: NodeRef) -> Option<NodeRef> {
        self.skip_comments_of_host(node.first_child())
    }

    fn is_character_data(self, node: NodeRef) -> bool {
        node.class_id().is_a(NodeClassId::CharacterData)
    }
}

/// The children of a node in the flat tree of a document.
enum Children {
    /// The nodes assigned to a slot, at the indices left.
    Assigned(NodeRef, core::ops::Range<usize>),
    /// A node and its next siblings.
    From(Option<NodeRef>),
}

impl Iterator for Children {
    type Item = NodeRef;

    #[inline(always)]
    fn next(&mut self) -> Option<NodeRef> {
        match self {
            Self::Assigned(slot, indices) => indices.next().map(|index| assigned_node(*slot, index)),
            Self::From(next) => {
                let child = (*next)?;
                *next = child.next_sibling();
                Some(child)
            }
        }
    }
}

impl Document {
    /// The tree whose order decides which of two points in `a` and `b` a selection starts at. The selection in an editing
    /// host is a range of the DOM, whatever order slots show its nodes in.
    pub(crate) fn ordering_selection_between(main_thread: &MainThread<'_>, a: NodeRef, b: NodeRef) -> Self {
        // A node that was just removed from an editing host can still count as editable, without having a host.
        let host_of = |node: NodeRef| {
            node.inclusive_ancestors()
                .skip_while(|&ancestor| !is_editable_or_editing_host(main_thread, ancestor))
                .take_while(|&ancestor| is_editable_or_editing_host(main_thread, ancestor))
                .last()
        };
        let host = host_of(a);
        match host.is_some() && host == host_of(b) {
            true => Self::Dom,
            false => Self::Selectable,
        }
    }

    /// `child`, or where that is a comment or processing instruction in a host, the sibling after it that is neither.
    /// No slot takes them, so they must not decide where the edge of a selection beside them is, and the style engine
    /// does not know of them.
    fn skip_comments_of_host(self, child: Option<NodeRef>) -> Option<NodeRef> {
        let is_skipped = |node: NodeRef| {
            self == Self::Selectable
                && matches!(
                    node.node_type(),
                    NodeType::COMMENT_NODE | NodeType::PROCESSING_INSTRUCTION_NODE
                )
                && self.parent(node).is_none()
        };
        core::iter::successors(child, |node| node.next_sibling()).find(|&node| !is_skipped(node))
    }

    /// How the boundary point `a` compares to `b`, or none where they are not in the same flat tree.
    pub(crate) fn compare(self, a: (NodeRef, u32), b: (NodeRef, u32)) -> Option<Ordering> {
        let leaves_out = |node| {
            core::iter::successors(Some(node), |&node| self.parent(node))
                .last()
                .is_some_and(|root| root.parent().is_some())
        };
        if self == Self::Rendered && (leaves_out(a.0) || leaves_out(b.0)) {
            return None;
        }
        BoundaryPlace::of_boundary_point(self, a).compare(self, &BoundaryPlace::of_boundary_point(self, b))
    }

    /// Whether `a` and `b` are in the same flat tree, or among nodes that no slot shows in it.
    pub(crate) fn has_both(self, a: NodeRef, b: NodeRef) -> bool {
        let place_of = |node| BoundaryPlace::of_boundary_point(self, (node, 0));
        place_of(a).is_in_tree_of(&place_of(b))
    }

    /// Whether `ancestor` is `node` or an ancestor of it.
    pub(crate) fn is_inclusive_ancestor(self, ancestor: NodeRef, node: NodeRef) -> bool {
        self.inclusive_ancestors(node).any(|node| node == ancestor)
    }

    /// The slot that has `node` among its assigned nodes in this tree.
    fn slot_around(self, node: NodeRef) -> Option<NodeRef> {
        node.assigned_slot().filter(|&slot| self.parent(node) == Some(slot))
    }

    /// Whether `node` has a next sibling once every slot is replaced by what it shows.
    pub(crate) fn has_next_sibling_outside_slots(self, node: NodeRef) -> bool {
        let shows_something = |node| !is_slot(node) || self.children(node).next().is_some();
        core::iter::successors(Some(node), |&node| self.parent(node).filter(|&parent| is_slot(parent))).any(|node| {
            match self.slot_around(node) {
                // OPTIMIZATION: The last nodes come first, as almost any of them answers this without a walk to `node`.
                Some(slot) => (0..assigned_node_count(slot))
                    .rev()
                    .map(|index| assigned_node(slot, index))
                    .take_while(|&sibling| sibling != node)
                    .any(shows_something),
                None => core::iter::successors(node.next_sibling(), |node| node.next_sibling()).any(shows_something),
            }
        })
    }

    /// The node after `node` in tree order, within `stay_within`.
    pub(crate) fn next(self, node: NodeRef, stay_within: Option<NodeRef>) -> Option<NodeRef> {
        let next_sibling = |node| match self.slot_around(node) {
            Some(slot) => self.children(slot).skip_while(|&sibling| sibling != node).nth(1),
            None => node.next_sibling(),
        };
        self.children(node).next().or_else(|| {
            core::iter::successors(Some(node), |&node| self.parent(node))
                .take_while(|&node| Some(node) != stay_within)
                .find_map(next_sibling)
        })
    }

    /// The node before `node` in tree order.
    pub(crate) fn previous(self, node: NodeRef) -> Option<NodeRef> {
        let parent = self.parent(node)?;
        let previous_sibling = match self.slot_around(node) {
            Some(slot) => self.children(slot).take_while(|&sibling| sibling != node).last(),
            None => node.previous_sibling(),
        };
        core::iter::successors(previous_sibling, |&node| self.children(node).last())
            .last()
            .or(Some(parent))
    }
}

/// A boundary point with its place in a tree.
pub(crate) struct BoundaryPlace<N = NodeRef> {
    pub(crate) container: N,
    /// The offset into the container, which only means something where the container is a text node.
    pub(crate) offset: u32,
    /// The child of the container that the boundary point is right before, or none after the last child.
    pub(crate) child: Option<N>,
    /// The inclusive ancestors of the container, from the root.
    path: Vec<N>,
}

impl BoundaryPlace {
    pub(crate) fn of_boundary_point(tree: Document, (node, offset): (NodeRef, u32)) -> Self {
        let child = tree.skip_comments_of_host(child_at_index(node, offset));
        Self::in_flat_tree(tree, node, offset, child)
    }
}

impl<N: Copy + PartialEq> BoundaryPlace<N> {
    /// The place in the flat tree of the boundary point (`node`, `offset`), which is right before `child`, or after the
    /// last child for none. The first and last boundary point in a host are around all it shows, and one before a child
    /// that no slot shows is at the end of the host.
    pub(crate) fn in_flat_tree(tree: impl FlatTree<Node = N>, mut node: N, offset: u32, mut child: Option<N>) -> Self {
        let mut container = node;
        if tree.dom_parent(node).is_none()
            && let Some(host) = tree.parent(node)
        {
            node = host;
            container = host;
        } else if child == tree.first_dom_child(node) && (child.is_some() || offset == 0) {
            child = tree.children(node).next();
        } else if let Some(parent) = child.and_then(|child| tree.parent(child)) {
            container = parent;
        } else {
            child = None;
        }

        // OPTIMIZATION: Room for the ancestors of most nodes saves growing the path as they are found.
        let mut path = Vec::with_capacity(32);
        path.push(container);
        let mut current = container;
        loop {
            if let Some(parent) = tree.parent(current) {
                path.push(parent);
                current = parent;
            } else if let Some(parent) = tree.dom_parent(current) {
                container = parent;
                child = None;
                path.clear();
                path.push(parent);
                current = parent;
            } else {
                break;
            }
        }
        path.reverse();
        Self {
            container,
            offset: if container == node { offset } else { u32::MAX },
            child,
            path,
        }
    }

    /// The child of `ancestor` that is an inclusive ancestor of the container.
    pub(crate) fn child_on_path_from(&self, ancestor: N) -> Option<N> {
        let index = self.path.iter().position(|&node| node == ancestor)?;
        self.path.get(index + 1).copied()
    }

    pub(crate) fn is_in_tree_of(&self, other: &Self) -> bool {
        self.path[0] == other.path[0]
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
            (Some(a), Some(b)) => match tree.has_child_before(common_ancestor, a, b) {
                true => Ordering::Less,
                false => Ordering::Greater,
            },
        };
        // A boundary point right before a child comes before everything in that child.
        Some(order.then(path_child.is_some().cmp(&other_path_child.is_some())))
    }

    /// Whether the focus of a selection anchored at this place takes `secondary` rather than `primary`, the places on
    /// both sides of an atomic box: the focus takes the side away from the anchor.
    pub(crate) fn focus_takes_secondary(
        &self,
        tree: impl FlatTree<Node = N>,
        primary: &Self,
        secondary: &Self,
    ) -> bool {
        let order = self.compare(tree, primary);
        order.is_some_and(Ordering::is_ne)
            && order == self.compare(tree, secondary)
            && (order == Some(Ordering::Less)) == (primary.compare(tree, secondary) == Some(Ordering::Less))
    }
}

/// What lies between two different places in a flat tree, in the order of that tree.
pub(crate) struct FlatRange<T: FlatTree = Document> {
    pub(crate) tree: T,
    pub(crate) start: BoundaryPlace<T::Node>,
    pub(crate) end: BoundaryPlace<T::Node>,
}

impl FlatRange {
    /// The range of `tree` between two boundary points in either order, or none where nothing can be between them.
    fn in_tree(tree: Document, a: (NodeRef, u32), b: (NodeRef, u32)) -> Option<Self> {
        let place_of = |point| BoundaryPlace::of_boundary_point(tree, point);
        Self::between_places(tree, place_of(a), place_of(b))
    }

    /// What a selection between two boundary points in either order holds, or none where nothing can be between them.
    pub(crate) fn between(main_thread: &MainThread<'_>, a: (NodeRef, u32), b: (NodeRef, u32)) -> Option<Self> {
        if a == b {
            return None;
        }
        let is_in_one_text = a.0 == b.0 && Document::Selectable.is_character_data(a.0);
        let tree = Document::ordering_selection_between(main_thread, a.0, b.0);
        if is_in_one_text || tree == Document::Selectable {
            return Self::in_tree(Document::Selectable, a, b);
        }
        // What the page shows between the ends has the text of shadow trees too, but slots can leave out what is selected.
        Self::shown_with_nodes_of_dom(a, b).or_else(|| Self::in_tree(tree, a, b))
    }

    /// What the page shows between two boundary points in one tree of the DOM, if it has the same nodes of that tree as
    /// the DOM range between them, in the same order. Nodes that no slot shows don't count.
    pub(crate) fn shown_with_nodes_of_dom(a: (NodeRef, u32), b: (NodeRef, u32)) -> Option<Self> {
        if Document::Selectable.compare(a, b) != Document::Dom.compare(a, b) {
            return None;
        }
        let shown = Self::in_tree(Document::Selectable, a, b)?;
        let mut shown_nodes = shown.nodes().into_iter();
        let root = a.0.root();
        let mut next_shown_node = || shown_nodes.find(|node| node.root() == root);
        let mut hidden: Option<NodeRef> = None;
        for node in Self::in_tree(Document::Dom, a, b)?.nodes() {
            if hidden.is_some_and(|hidden| hidden.is_ancestor_of(node)) {
                continue;
            }
            if Document::Selectable.parent(node).is_none() {
                hidden = Some(node);
            } else if next_shown_node() != Some(node) {
                return None;
            }
        }
        next_shown_node().is_none().then_some(shown)
    }

    /// Whether the boundary point is in the range, its start and end included.
    pub(crate) fn contains(&self, point: (NodeRef, u32)) -> bool {
        let place = BoundaryPlace::of_boundary_point(self.tree, point);
        let compare_to_place = |boundary: &BoundaryPlace| boundary.compare(self.tree, &place);
        compare_to_place(&self.start).is_some_and(Ordering::is_le)
            && compare_to_place(&self.end).is_some_and(Ordering::is_ge)
    }

    /// Whether the range starts at or before the start of `node`, and ends after it.
    pub(crate) fn contains_start_of(&self, node: NodeRef) -> bool {
        let place = BoundaryPlace::of_boundary_point(self.tree, (node, 0));
        self.contains((node, 0)) && self.end.compare(self.tree, &place) == Some(Ordering::Greater)
    }

    pub(crate) fn common_ancestor(&self) -> NodeRef {
        self.start.path[self.start.shared_path_length(&self.end) - 1]
    }

    /// The inclusive ancestors of the start container below the common ancestor.
    pub(crate) fn start_path_below_common_ancestor(&self) -> &[NodeRef] {
        &self.start.path[self.start.shared_path_length(&self.end)..]
    }
}

impl<T: FlatTree> FlatRange<T> {
    /// The range between two places in the flat tree in either order, or none where nothing can be between them.
    pub(crate) fn between_places(tree: T, a: BoundaryPlace<T::Node>, b: BoundaryPlace<T::Node>) -> Option<Self> {
        match a.compare(tree, &b)? {
            Ordering::Less => Some(Self { tree, start: a, end: b }),
            Ordering::Equal => None,
            Ordering::Greater => Some(Self { tree, start: b, end: a }),
        }
    }

    /// The nodes that start in the range, in the order of the flat tree. The end container is among them if it has
    /// children.
    pub(crate) fn nodes(&self) -> Vec<T::Node> {
        let Self { tree, start, end } = self;
        let mut children_from_start = tree.children_after(start.container, None).peekable();
        let is_before_start = |child: &T::Node| Some(*child) != start.child;
        while children_from_start.next_if(is_before_start).is_some() {}
        let mut nodes = Vec::new();
        // The nodes whose children are being walked, each with the children left.
        let mut levels = vec![(start.container, children_from_start)];
        while let Some((level, children)) = levels.last_mut() {
            let level = *level;
            if let Some(node) = children.next() {
                let mut children_of_node = tree.children_after(node, None).peekable();
                let is_empty_end = node == end.container && children_of_node.peek().is_none();
                if is_empty_end || (level == end.container && Some(node) == end.child) {
                    break;
                }
                nodes.push(node);
                levels.push((node, children_of_node));
                continue;
            }
            levels.pop();
            if level == end.container {
                break;
            }
            if levels.is_empty()
                && let Some(parent) = tree.parent(level)
            {
                levels.push((parent, tree.children_after(parent, Some(level)).peekable()));
            }
        }
        nodes
    }

    /// The nodes that a selection of the range highlights, each with its selection state.
    pub(crate) fn nodes_with_selection_state(&self) -> impl Iterator<Item = (T::Node, u8)> {
        let (start, end) = (self.start.container, self.end.container);
        let is_in_one_text = start == end && self.tree.is_character_data(start);
        let start_state = match self.tree.is_character_data(start) {
            true if is_in_one_text => SELECTION_STATE_START_AND_END,
            true => SELECTION_STATE_START,
            false => SELECTION_STATE_FULL,
        };
        let nodes = (!is_in_one_text).then(|| self.nodes()).into_iter().flatten();
        let ends_in_other_text = !is_in_one_text && self.tree.is_character_data(end);
        core::iter::once((start, start_state))
            .chain(nodes.map(|node| (node, SELECTION_STATE_FULL)))
            .chain(ends_in_other_text.then_some((end, SELECTION_STATE_END)))
    }
}
