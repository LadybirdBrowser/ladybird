/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The style that script observes animations with: a CSS animation or transition with the style of its owning element
//! computed, and the play state of an animation, or the animations of a node, with the style of the node document
//! computed.

use super::animation::AnimationRecordRef;
use crate::css::style::reaction_application::FfiStyleUpdateMode;
use crate::css::style::style_update::{update_style, update_style_for_element};
use crate::dom::abstract_element::AbstractElement;
use crate::dom::bindings::OnMainThread;
use crate::dom::document::{UpdateLayoutReason, layout_is_up_to_date, update_layout};
use crate::dom::element_style::style_depends_on_size_container_query;
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::stage::MainThread;
use crate::stage::MayRunScript;

crate::stage::main_thread_ffi_entries!(without_host);

impl AnimationRecordRef {
    fn owning_abstract_element(&self) -> Option<AbstractElement> {
        let (element, pseudo_element) = self.owning_element()?;
        Some(AbstractElement {
            // SAFETY: The animation keeps its owning element alive.
            element: unsafe { NodeRef::from_cell_unchecked(element.cast()) },
            pseudo_element,
        })
    }

    /// Has the owning element of a CSS animation or transition compute its style, where the style changed.
    pub fn update_style_of_owning_element(&self, cx: impl OnMainThread) {
        let main_thread = &mut MayRunScript::of(cx);
        if let Some(owning_element) = self.owning_abstract_element() {
            update_style_for_element(main_thread, owning_element, FfiStyleUpdateMode::OnlyIfNeeded);
        }
    }

    /// Has the document of the owning element of a CSS animation or transition compute its style.
    pub fn update_style_of_owning_document(&self, cx: impl OnMainThread) {
        if let Some(owning_element) = self.owning_abstract_element() {
            update_style_of_node_document(cx, owning_element.element.cell());
        }
    }
}

/// Has the node document of `node` compute its style.
pub fn update_style_of_node_document(cx: impl OnMainThread, node: &NodeCell) {
    let (mut main_thread, node) = crate::dom::bindings::may_run_script_and_node(cx, node);
    let document = node.document();
    update_style(&mut main_thread, document);
    // Styles that size container queries decide depend on the sizes of their containers, which only layout settles.
    if !layout_is_up_to_date(document) && style_around_node_depends_on_size_container_query(&main_thread, node) {
        update_layout(&mut main_thread, document, UpdateLayoutReason::GetAnimations);
    }
}

/// Whether an element around or inside `node` has a style that a size container query decides, which the size of the
/// container decides once layout settles it.
/// https://drafts.csswg.org/css-conditional-5/#animated-containers
fn style_around_node_depends_on_size_container_query(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    // NB: The elements around are those the style inherits through, such as the slot a slotted element is assigned to.
    let inherited_from = if node.is_shadow_root() {
        node.parent_or_shadow_host().map(AbstractElement::of_element)
    } else if node.is_element() {
        AbstractElement::of_element(node).element_to_inherit_style_from(main_thread)
    } else {
        None
    };
    std::iter::successors(inherited_from, |element| {
        element.element_to_inherit_style_from(main_thread)
    })
    .any(|around| style_depends_on_size_container_query(around.element))
        || node.inclusive_descendants().any(style_depends_on_size_container_query)
}
