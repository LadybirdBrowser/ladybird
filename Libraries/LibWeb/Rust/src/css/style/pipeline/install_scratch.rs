/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a style installation works in, kept between installations so that one installing a few
//! elements allocates nothing for its bookkeeping.

use super::super::pointer_key::PointerKey;
use super::super::*;
use super::live::{KEPT_SCRATCH_CAPACITY, recycle};
use super::projection::Projection;

/// The environment minted for a store over an inherited environment.
pub(super) type MintedEnvironments =
    HashMap<PointerKey<std::sync::Arc<crate::css::custom_properties::CustomPropertyStore>, u64>, u64>;

/// The element is one the installation installs.
const LISTED: u32 = 1 << 0;
/// The element is above one the installation installs.
const HOLDING: u32 = 1 << 1;
/// Whether the element, or an ancestor of it, was display:none before the installation is known.
const HIDDEN_BEFORE_KNOWN: u32 = 1 << 2;
/// The element, or an ancestor of it, was display:none before the installation.
const HIDDEN_BEFORE: u32 = 1 << 3;
/// The element takes its first style in the installation.
const FIRST_STYLE: u32 = 1 << 4;
/// The effects of the element in the installation clear the styles of its descendants.
const EFFECTS_CLEAR_HIDDEN_DESCENDANTS: u32 = 1 << 5;
/// Whether the element, or an ancestor of it, clears the styles of its descendants in the installation is known.
const CLEARED_BELOW_KNOWN: u32 = 1 << 6;
/// The element, or an ancestor of it, clears the styles of its descendants in the installation.
const CLEARED_BELOW: u32 = 1 << 7;
const MARK_BITS: u32 = 8;
const LAST_GENERATION: u32 = u32::MAX >> MARK_BITS;

#[derive(Default)]
pub(super) struct InstallScratch {
    /// By element slot, the generation of the installation that last marked the element, above
    /// the marks it gave it. Marks of an earlier generation are no marks.
    marks: Vec<u32>,
    generation: u32,
    stack: Vec<(StyleNodeID, Option<StyleNodeID>)>,
    /// The elements to install in flat tree order, with the parents
    /// they inherit from. The walk already knows those parents.
    pub(super) ordered: Vec<(StyleNodeID, Option<StyleNodeID>)>,
    /// The ancestors of an element whose answer to whether it was hidden before is not known yet.
    pub(super) chain: Vec<StyleNodeID>,
    pub(super) minted: MintedEnvironments,
    pub(super) installed: HashMap<PointerKey<std::sync::Arc<super::Record>>, computed::FinalStyleRecordID>,
    /// The elements the installation let go of the animation overlay of, with its view.
    pub(super) released_compositions: Vec<(StyleNodeID, super::live::HeldComposition)>,
    /// The elements that installed a copy of their records, which they keep in place of their own,
    /// by the address of their own.
    pub(super) adopted: Vec<(StyleNodeID, usize, std::sync::Arc<super::Record>)>,
    any_effects_clear_hidden_descendants: bool,
}

impl InstallScratch {
    /// The bytes the scratch keeps on the heap between installations.
    pub(super) fn heap_size(&self) -> usize {
        use crate::heap_size::{map_bytes, vec_bytes};
        vec_bytes(&self.marks)
            + vec_bytes(&self.stack)
            + vec_bytes(&self.ordered)
            + vec_bytes(&self.chain)
            + map_bytes(&self.minted)
            + map_bytes(&self.installed)
            + vec_bytes(&self.released_compositions)
            + vec_bytes(&self.adopted)
    }

    /// Starts an installation in `tree`, with no element marked.
    pub(super) fn start(&mut self, tree: &Projection) {
        let slot_count = tree.element_slot_count();
        if self.marks.len() < slot_count {
            self.marks.resize(slot_count, 0);
        }
        #[cfg_attr(
            ladybird_gc_lints,
            expect(raw_generation_counter, reason = "the marks are cleared below as it runs out")
        )]
        {
            self.generation += 1;
        }
        if self.generation > LAST_GENERATION {
            self.marks.fill(0);
            self.generation = 1;
        }
        self.any_effects_clear_hidden_descendants = false;
    }

    fn marks_mut(&mut self, node: StyleNodeID) -> Option<&mut u32> {
        let marks = self.marks.get_mut(node.element_slot())?;
        if *marks >> MARK_BITS != self.generation {
            *marks = self.generation << MARK_BITS;
        }
        Some(marks)
    }

    /// Gives the node a mark and returns the marks it already had in this installation.
    fn mark(&mut self, node: StyleNodeID, mark: u32) -> Option<u32> {
        let marks = self.marks_mut(node)?;
        let previous = *marks;
        *marks |= mark;
        Some(previous)
    }

    fn set_answer(&mut self, node: StyleNodeID, known: u32, bit: u32, answer: bool) {
        if let Some(marks) = self.marks_mut(node) {
            *marks = (*marks & !bit) | known | if answer { bit } else { 0 };
        }
    }

    fn marks_of(&self, node: StyleNodeID) -> u32 {
        match self.marks.get(node.element_slot()) {
            Some(&marks) if marks >> MARK_BITS == self.generation => marks,
            _ => 0,
        }
    }

    /// Orders the live elements of `nodes` in flat tree order into `ordered`, each after the
    /// parent it inherits from, visiting only the subtrees that hold one.
    pub(super) fn order(&mut self, tree: &Projection, root: StyleNodeID, nodes: impl IntoIterator<Item = StyleNodeID>) {
        self.ordered.clear();
        let mut listed = 0usize;
        let mut last_listed = (root, None);
        let mut last_reaches_root = false;
        for node in nodes {
            if !tree.is_live(node) {
                continue;
            }
            let Some(previous) = self.mark(node, LISTED) else {
                continue;
            };
            if previous & LISTED != 0 {
                continue;
            }
            listed += 1;
            // Each listed element and each ancestor holding one already marked
            // the path above it. Only the new part of the path needs a walk.
            if previous & HOLDING != 0 {
                continue;
            }
            let mut top = node;
            let mut ancestor = tree.inheritance_parent(node);
            last_listed = (node, ancestor);
            while let Some(current) = ancestor
                && self
                    .mark(current, HOLDING)
                    .is_some_and(|previous| previous & (LISTED | HOLDING) == 0)
            {
                top = current;
                ancestor = tree.inheritance_parent(current);
            }
            last_reaches_root = ancestor.is_none() && top == root;
        }
        if listed == 0 {
            return;
        }
        // One element under the root is in order by itself.
        if listed == 1 && last_reaches_root {
            self.ordered.push(last_listed);
            return;
        }
        self.stack.clear();
        self.stack.push((root, tree.inheritance_parent(root)));
        while let Some((node, parent)) = self.stack.pop() {
            let marks = self.marks_of(node);
            if marks & LISTED != 0 {
                self.ordered.push((node, parent));
            }
            if marks & HOLDING != 0 {
                let first = self.stack.len();
                for child in tree.style_children(node) {
                    if self.marks_of(child) & (LISTED | HOLDING) != 0 {
                        self.stack.push((child, Some(node)));
                    }
                }
                self.stack[first..].reverse();
            }
        }
    }

    /// Whether `node`, or an ancestor of it, was display:none before the installation, where
    /// known.
    pub(super) fn hidden_before(&self, node: StyleNodeID) -> Option<bool> {
        let marks = self.marks_of(node);
        (marks & HIDDEN_BEFORE_KNOWN != 0).then_some(marks & HIDDEN_BEFORE != 0)
    }

    pub(super) fn note_hidden_before(&mut self, node: StyleNodeID, hidden: bool) {
        self.set_answer(node, HIDDEN_BEFORE_KNOWN, HIDDEN_BEFORE, hidden);
    }

    /// Notes that `node` takes its first style in the installation.
    pub(super) fn note_first_style(&mut self, node: StyleNodeID) {
        self.mark(node, FIRST_STYLE);
    }

    /// Whether `node` takes its first style in the installation, as noted so far.
    pub(super) fn takes_first_style(&self, node: StyleNodeID) -> bool {
        self.marks_of(node) & FIRST_STYLE != 0
    }

    /// Notes that the effects of `node` in the installation clear the styles of its descendants.
    pub(super) fn note_effects_clear_hidden_descendants(&mut self, node: StyleNodeID) {
        self.mark(node, EFFECTS_CLEAR_HIDDEN_DESCENDANTS);
        self.any_effects_clear_hidden_descendants = true;
    }

    /// Whether the effects of any element in the installation clear the styles of its descendants, as noted so far.
    pub(super) fn any_effects_clear_hidden_descendants(&self) -> bool {
        self.any_effects_clear_hidden_descendants
    }

    /// Whether the effects of `node` in the installation clear the styles of its descendants, as noted so far.
    pub(super) fn effects_clear_hidden_descendants(&self, node: StyleNodeID) -> bool {
        self.marks_of(node) & EFFECTS_CLEAR_HIDDEN_DESCENDANTS != 0
    }

    /// Whether `node`, or an ancestor of it, clears the styles of its descendants in the installation, where known.
    pub(super) fn cleared_below(&self, node: StyleNodeID) -> Option<bool> {
        let marks = self.marks_of(node);
        (marks & CLEARED_BELOW_KNOWN != 0).then_some(marks & CLEARED_BELOW != 0)
    }

    pub(super) fn note_cleared_below(&mut self, node: StyleNodeID, cleared: bool) {
        self.set_answer(node, CLEARED_BELOW_KNOWN, CLEARED_BELOW, cleared);
    }

    /// Empties the scratch for the next installation, keeping its room up to
    /// `KEPT_SCRATCH_CAPACITY` entries in each collection.
    pub(super) fn recycle(&mut self) {
        recycle(&mut self.stack);
        recycle(&mut self.ordered);
        recycle(&mut self.chain);
        recycle(&mut self.adopted);
        self.minted.clear();
        if self.minted.capacity() > KEPT_SCRATCH_CAPACITY {
            self.minted.shrink_to(KEPT_SCRATCH_CAPACITY);
        }
        self.installed.clear();
        if self.installed.capacity() > KEPT_SCRATCH_CAPACITY {
            self.installed.shrink_to(KEPT_SCRATCH_CAPACITY);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::*;
    use super::*;

    /// Builds `root -> [first, a, b, c]`, where `first` arrived after the others, so that its
    /// identity sorts last, with a rule that styles the children of `.x`, owned by the engine.
    fn document_with_a_late_first_child() -> (StyleEngine, Vec<StyleNodeID>) {
        let (mut engine, mut nodes) = linear_document();
        let sheet = add_sheet(&mut engine, TreeScopeID::DOCUMENT);
        add_rules(&mut engine, sheet, ".x > div { color: rgb(0, 128, 0); }");
        start_live(&mut engine, nodes[0]);
        let first = allocate_nodes(&mut engine, 1)[0];
        engine.record_tree_delta(first, None, Some(relations(Some(nodes[0]), None, Some(nodes[1]))));
        set_tag(&mut engine, first, "div");
        run_style_update(&mut engine, nodes[0]);
        engine.take_installation();
        nodes.insert(1, first);
        (engine, nodes)
    }

    #[test]
    fn orders_each_live_element_once_in_tree_order() {
        let (engine, nodes) = document_with_a_late_first_child();
        let tree = &engine.retained.projection;
        let mut scratch = InstallScratch::default();
        scratch.start(tree);
        scratch.order(tree, nodes[0], [nodes[4], nodes[2], nodes[1], nodes[4], nodes[2]]);
        assert_eq!(
            scratch.ordered,
            [nodes[1], nodes[2], nodes[4]].map(|node| (node, tree.inheritance_parent(node)))
        );

        // What one installation marked is not marked in the next.
        scratch.note_hidden_before(nodes[3], true);
        assert_eq!(scratch.hidden_before(nodes[3]), Some(true));
        scratch.recycle();
        scratch.start(tree);
        assert_eq!(scratch.hidden_before(nodes[3]), None);
        scratch.order(tree, nodes[0], [nodes[3]]);
        assert_eq!(
            scratch.ordered,
            [nodes[3]].map(|node| (node, tree.inheritance_parent(node)))
        );

        // Nor once the generations wrapped around.
        scratch.note_hidden_before(nodes[3], false);
        scratch.generation = LAST_GENERATION;
        scratch.start(tree);
        assert_eq!(scratch.hidden_before(nodes[3]), None);
        scratch.order(tree, nodes[0], [nodes[0], nodes[1]]);
        assert_eq!(
            scratch.ordered,
            [nodes[0], nodes[1]].map(|node| (node, tree.inheritance_parent(node)))
        );

        // One element is ordered under a root above it that is not its topmost ancestor, and not
        // at all outside the root.
        let (mut engine, nodes) = nested_document();
        start_live(&mut engine, nodes[0]);
        let tree = &engine.retained.projection;
        let mut scratch = InstallScratch::default();
        scratch.start(tree);
        scratch.order(tree, nodes[1], [nodes[3]]);
        assert_eq!(
            scratch.ordered,
            [nodes[3]].map(|node| (node, tree.inheritance_parent(node)))
        );
        scratch.start(tree);
        scratch.order(tree, nodes[3], [nodes[1]]);
        assert!(scratch.ordered.is_empty());
    }
}
