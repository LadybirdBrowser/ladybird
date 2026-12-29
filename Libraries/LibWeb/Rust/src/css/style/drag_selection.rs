/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a clock lane's drag selection reads of the DOM: the places of nodes in tree order, and what their `user-select`
//! allows, from the nodes the style engine mirrors, which is all the Render thread has of the document. Comments and
//! processing instructions have no place among them, and never have a box to highlight.
//!
//! A style update keeps the `::selection` styles of the elements the host's selection covers alone, so a row a drag
//! reaches first has none. A lane styles those in its fork, as the host does once it covers them.

use super::StyleEngine;
use super::bridge::{ElementBoxKind, element_construction_fact};
use super::input_types::StateFact;
use super::tree::StyleNodeID;
use crate::css::computed_value_views::ComputedValuesView;
use crate::css::css_enums::user_select;
use crate::dom::flat_tree::FlatTree;
use crate::dom::user_select::{own_used_value, used_value_from_ancestors};
use crate::layout::node_data::DomPaintFact;
use std::collections::HashSet;

impl StyleEngine {
    /// The parent of `node`, as `DOM::Node::parent` answers it: a shadow root has none.
    pub(crate) fn drag_parent(&self, node: StyleNodeID) -> Option<StyleNodeID> {
        match node.text_index() {
            Some(_) => self.retained.text_parent(node),
            None => self.retained.dom_parent(node),
        }
    }

    /// `node` and its ancestors, up to the root of its tree.
    fn drag_ancestry(&self, node: StyleNodeID) -> impl Iterator<Item = StyleNodeID> + '_ {
        std::iter::successors(Some(node), |&node| self.drag_parent(node))
    }

    /// The root of the tree `node` is in.
    pub(crate) fn drag_root(&self, node: StyleNodeID) -> StyleNodeID {
        self.drag_ancestry(node).last().unwrap_or(node)
    }

    /// Whether `ancestor` is `node` or an ancestor of it.
    pub(crate) fn drag_is_inclusive_ancestor(&self, ancestor: StyleNodeID, node: StyleNodeID) -> bool {
        self.drag_ancestry(node).any(|node| node == ancestor)
    }

    /// The node right after `node`, which then is the last node of nothing it holds.
    pub(crate) fn drag_next_sibling(&self, node: StyleNodeID) -> Option<StyleNodeID> {
        self.retained.next_sibling_in_dom_order(node)
    }

    /// Whether `node` is inert.
    pub(crate) fn drag_is_inert(&self, node: StyleNodeID) -> bool {
        self.tree().dom_paint_facts(node) & DomPaintFact::Inert as u8 != 0
    }

    /// The element whose `user-select` decides for `node`: `node` itself, or the one a text node takes its style from.
    pub(crate) fn drag_style_element(&self, node: StyleNodeID) -> Option<StyleNodeID> {
        match node.text_index() {
            Some(_) => self.retained.inheritance_parent(node),
            None => Some(node),
        }
    }

    /// Whether `node` is an element with `display: contents`, which generates no box.
    pub(crate) fn drag_has_no_box_of_its_own(&self, node: StyleNodeID) -> bool {
        node.element_index().is_some()
            && self
                .drag_computed_values(node)
                .is_some_and(|values| values.display().is_contents())
    }

    /// The computed values of `element`, if it has a style.
    fn drag_computed_values(&self, element: StyleNodeID) -> Option<ComputedValuesView<'_>> {
        let record = self.computed_group_sets.assigned_style_record(element)?;
        let view = self.computed_group_sets.style_record_view(record.raw())?;
        Some(ComputedValuesView::of(view.payloads))
    }

    /// Whether `element` is an editing host, or an input or textarea element that is mutable.
    fn drag_is_editing_host_or_mutable_text_control(&self, element: StyleNodeID) -> bool {
        let construction_facts = self.retained.element_construction_facts(element);
        if construction_facts & element_construction_fact::IS_EDITING_HOST != 0 {
            return true;
        }
        let has_state = |state| {
            self.retained
                .projection
                .written_facts(element)
                .is_some_and(|facts| facts.states().contains(state))
        };
        match self.retained.element_box_kind(element) {
            // NB: The readonly attribute applies to exactly these.
            ElementBoxKind::TextArea | ElementBoxKind::InputText => has_state(StateFact::ReadWrite),
            _ => {
                construction_facts & element_construction_fact::IS_HTML_INPUT_ELEMENT != 0
                    && !has_state(StateFact::Disabled)
            }
        }
    }

    /// The used value of `user-select` that `element` has whatever its ancestors have, or none where they decide.
    fn drag_own_used_user_select(&self, element: StyleNodeID) -> Option<u8> {
        self.drag_computed_values(element)
            .map_or(Some(user_select::NONE), |values| {
                own_used_value(
                    values.misc_interaction().user_select,
                    self.drag_is_editing_host_or_mutable_text_control(element),
                )
            })
    }

    /// Whether the used value of `user-select` of `node` is `contain`, which no ancestor decides.
    pub(crate) fn drag_contains_selection(&self, node: StyleNodeID) -> bool {
        node.element_index().is_some()
            && !self.retained.is_relation_only(node)
            && !self.drag_is_inert(node)
            && self.drag_own_used_user_select(node) == Some(user_select::CONTAIN)
    }

    /// The used value of `user-select` of `node`, which is no text node, as `dom::user_select::user_select_used_value`
    /// decides it.
    pub(crate) fn drag_used_user_select(&self, node: StyleNodeID) -> u8 {
        if self.drag_is_inert(node) {
            return user_select::NONE;
        }
        // NB: The document and shadow roots have no style.
        if self.retained.is_relation_only(node) {
            return user_select::TEXT;
        }
        used_value_from_ancestors(
            node,
            |element| self.drag_own_used_user_select(element),
            |element| {
                self.retained
                    .inheritance_parent(element)
                    .filter(|&parent| parent.element_index().is_some() && !self.retained.is_relation_only(parent))
            },
        )
    }
}

impl StyleEngine {
    fn is_in_internal_shadow_tree(&self, element: StyleNodeID) -> bool {
        self.element_construction_facts(element) & element_construction_fact::IS_IN_USER_AGENT_SHADOW_TREE != 0
    }

    fn is_internal_shadow_root(&self, shadow_root: StyleNodeID) -> bool {
        self.retained
            .first_dom_child(shadow_root)
            .is_some_and(|child| self.is_in_internal_shadow_tree(child))
    }

    /// What `node` shows instead of its children: its shadow root's, or its assigned nodes.
    fn drag_shadow_root_and_assigned_nodes(&self, node: StyleNodeID) -> (Option<StyleNodeID>, &[StyleNodeID]) {
        if node.element_index().is_none() || self.is_in_internal_shadow_tree(node) {
            return (None, &[]);
        }
        let (shadow_root, assigned_nodes) = self.retained.shadow_root_and_assigned_nodes(node);
        (
            shadow_root.filter(|&root| !self.is_internal_shadow_root(root)),
            assigned_nodes,
        )
    }
}

/// The nodes that `dom::flat_tree::Document::Selectable` has.
impl FlatTree for &StyleEngine {
    type Node = StyleNodeID;

    fn parent(self, node: StyleNodeID) -> Option<StyleNodeID> {
        let has_assigned_nodes = |&slot: &_| !self.drag_shadow_root_and_assigned_nodes(slot).1.is_empty();
        if let Some(slot) = self.retained.assigned_slot_of(node).filter(has_assigned_nodes) {
            return Some(slot);
        }
        let parent = self.drag_parent(node);
        let shadow_root = parent.unwrap_or(node);
        if shadow_root.element_index().is_some()
            && let Some(host) = self.retained.host_of(shadow_root)
            && !self.is_internal_shadow_root(shadow_root)
        {
            return Some(host);
        }
        parent.filter(|&parent| matches!(self.drag_shadow_root_and_assigned_nodes(parent), (None, [])))
    }

    fn children(self, node: StyleNodeID) -> impl Iterator<Item = StyleNodeID> {
        let (shadow_root, assigned_nodes) = self.drag_shadow_root_and_assigned_nodes(node);
        let children = assigned_nodes
            .is_empty()
            .then(|| self.retained.dom_children(shadow_root.unwrap_or(node)));
        assigned_nodes.iter().copied().chain(children.into_iter().flatten())
    }

    fn dom_parent(self, node: StyleNodeID) -> Option<StyleNodeID> {
        self.drag_parent(node)
    }

    fn first_dom_child(self, node: StyleNodeID) -> Option<StyleNodeID> {
        self.retained.first_dom_child(node)
    }

    fn is_character_data(self, node: StyleNodeID) -> bool {
        node.text_index().is_some()
    }
}

/// Which elements a drag's highlight still owes their `::selection` styles.
pub(crate) struct SelectionStyles {
    /// Whether a rule of the document styles `::selection`, without which the rows show the default colors as they are.
    document_styles_selection: bool,
    /// The elements whose rows hold their `::selection` styles.
    styled: HashSet<StyleNodeID>,
}

impl SelectionStyles {
    /// What the frame of the document `engine` holds owes.
    pub(crate) fn of(engine: &StyleEngine) -> Self {
        Self {
            document_styles_selection: engine
                .retained
                .live_style
                .as_deref()
                .is_none_or(|live| live.styles_selection()),
            styled: HashSet::new(),
        }
    }

    /// Whether the rows of `element` have yet to get its `::selection` styles.
    pub(crate) fn owes(&self, element: StyleNodeID) -> bool {
        self.document_styles_selection && !self.styled.contains(&element)
    }

    /// Notes that the rows of `element` hold its `::selection` styles.
    pub(crate) fn note_styled(&mut self, element: StyleNodeID) {
        self.styled.insert(element);
    }
}
