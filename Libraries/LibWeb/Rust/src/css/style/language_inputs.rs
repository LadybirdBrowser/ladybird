/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The language and the directionality of elements, as the style engine is told of them. `lang` and `dir` both
//! inherit, so a change on one element changes what every element under it resolves to. Each of them publishes the
//! value it now has, and the rules that name a language or a direction reach their subjects from that rather than from
//! the walk.

use std::collections::HashSet;

use super::arrival_walk::intern_language_atom;
use super::dom_inputs::record_element_directionality;
use super::host_atoms;
use crate::css::ffi_support::FfiUtf16View;
use crate::dom::element_core::{ELEMENT_INITIAL_STYLE_FEATURES_PENDING, ELEMENT_MAY_HAVE_SYNTHETIC_PSEUDO_ELEMENTS};
use crate::dom::language;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodePointer;
use crate::dom::node_ref::NodeRef;
use crate::dom::tree::for_each_shadow_including_inclusive_descendant;
use crate::html::directionality::has_auto_directionality;
use crate::layout::tree_update_marks::{FfiBoxMarks, render_state_mark_node_box};
use crate::stage::MainThread;

unsafe extern "C" {
    /// Marks the boxes of the synthetic pseudo-elements of `node`, an element, as their language changed, or for a
    /// document, has it render a frame for the text boxes the change marked.
    fn web_css_mark_boxes_after_language_change(node: &NodeCell);
}

crate::stage::main_thread_ffi_entries!(without_host);

/// Publishes the language `element` now has, and its directionality, where its initial features are published.
fn record_element_language_and_directionality(main_thread: &mut MainThread<'_>, element: NodeRef) {
    let host = match element.is_connected() {
        true => element.document_core().style_engine_host(),
        false => None,
    };
    let published = element
        .element_core()
        .is_some_and(|core| core.flags() & ELEMENT_INITIAL_STYLE_FEATURES_PENDING == 0);
    let (Some(host), Some(node), true) = (host, element.style_node_id(), published) else {
        return;
    };

    // A language range is not a name, so `:lang()` compares against the tag itself rather than against the atom. The
    // engine is given the tag once per language, not once per element.
    match language::language(main_thread, element) {
        Some(language) => {
            let text = FfiUtf16View::from_units(language.units());
            let atom = intern_language_atom(host, text);
            host_atoms::set_element_language(host, node.raw(), atom.0, text);
        }
        None => host_atoms::set_element_language(host, node.raw(), 0, FfiUtf16View::default()),
    }

    record_element_directionality(main_thread, element);

    // Reading the tag caches it, and this can run while the element is still being built - an XML parser sets
    // attributes after insertion, so the tag read here may not be the one it ends up with. Drop the cache so the next
    // read computes it from the finished element. The published fact is not wrong for having been early: what a
    // `:lang()` rule is routed by is that the tag moved, and the move to its real value is published like any other.
    language::invalidate(main_thread, element);
}

fn publish_language_and_directionality(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    is_directionality_change: bool,
) {
    // Language is a DOM input outside the computed style groups, so the boxes of the text under the element, its
    // generated content's included, are marked: the render state checks the styles of every slice and refreshes their
    // text without rebuilding the source ranges, which depend on the untransformed text.
    let marks = FfiBoxMarks {
        language_changed: true,
        ..Default::default()
    };
    let host = element
        .document_core()
        .style_engine_host()
        .filter(|host| host.host_tables().has_layout_arena());
    let mut marked_text = false;
    for_each_shadow_including_inclusive_descendant(element, &mut |node| {
        if node.is_element() {
            if is_directionality_change {
                record_element_directionality(main_thread, node);
                return;
            }
            language::invalidate(main_thread, node);
            record_element_language_and_directionality(main_thread, node);
            if host.is_some()
                && node
                    .element_core()
                    .is_some_and(|core| core.flags() & ELEMENT_MAY_HAVE_SYNTHETIC_PSEUDO_ELEMENTS != 0)
            {
                // SAFETY: The element is live.
                unsafe { web_css_mark_boxes_after_language_change(node.cell()) };
            }
        } else if !is_directionality_change && node.class_id().is_a(NodeClassId::Text) {
            // NB: A node the style mirror has not named, or one of a document with no boxes, has no box to mark. It is
            //     marked whether or not the host knows of a box for it: a frame in flight may have built one.
            if let (Some(host), Some(style_node)) = (host, node.style_node_id()) {
                render_state_mark_node_box(host, style_node.raw(), marks);
                marked_text = true;
            }
        }
    });
    if marked_text {
        // SAFETY: The document is live.
        unsafe { web_css_mark_boxes_after_language_change(element.document().cell()) };
    }
}

pub(crate) fn invalidate_style_after_language_change(main_thread: &mut MainThread<'_>, element: NodeRef) {
    publish_language_and_directionality(main_thread, element, false);
}

fn parent_element(element: NodeRef) -> Option<NodeRef> {
    element.parent().filter(|parent| parent.is_element())
}

fn publish_directionality_dependent_ancestors(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    visited: &mut HashSet<NodePointer>,
) {
    let mut ancestor = Some(element);
    while let Some(current) = ancestor {
        ancestor = parent_element(current);
        if !visited.insert(current.pointer()) {
            continue;
        }
        if has_auto_directionality(main_thread, current) {
            publish_language_and_directionality(main_thread, current, true);
        }

        if let Some(assigned_slot) = current.assigned_slot() {
            publish_directionality_dependent_ancestors(main_thread, assigned_slot, visited);
        }
    }
}

pub(crate) fn invalidate_style_after_directionality_change(main_thread: &mut MainThread<'_>, element: NodeRef) {
    publish_language_and_directionality(main_thread, element, true);
    let mut visited = HashSet::from([element.pointer()]);
    if let Some(parent) = parent_element(element) {
        publish_directionality_dependent_ancestors(main_thread, parent, &mut visited);
    }
    if let Some(assigned_slot) = element.assigned_slot() {
        publish_directionality_dependent_ancestors(main_thread, assigned_slot, &mut visited);
    }
}

fn invalidate_style_after_slot_assignment_change(main_thread: &mut MainThread<'_>, slot: NodeRef) {
    publish_directionality_dependent_ancestors(main_thread, slot, &mut HashSet::new());
}

/// dir=auto resolves an element's effective directionality from the text under it, so text arriving, leaving, or
/// changing its data can flip it. Every ancestor holding dir=auto republishes what it now resolves to, for its whole
/// subtree, because a directionality inherits.
fn invalidate_style_after_text_change_under(main_thread: &mut MainThread<'_>, parent_of_text: NodeRef) {
    if !parent_of_text.document_core().has_element_with_auto_directionality() {
        return;
    }

    let ancestors = || core::iter::successors(Some(parent_of_text), |&ancestor| parent_element(ancestor));
    if !ancestors().any(|ancestor| ancestor.assigned_slot().is_some()) {
        let mut ancestor = Some(parent_of_text);
        while let Some(current) = ancestor {
            if has_auto_directionality(main_thread, current) {
                publish_language_and_directionality(main_thread, current, true);
            }
            ancestor = parent_element(current);
        }
        return;
    }

    publish_directionality_dependent_ancestors(main_thread, parent_of_text, &mut HashSet::new());
}

/// What changed that the language or the directionality of elements resolve from.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(dead_code, reason = "C++ constructs the variants")]
pub enum LanguageInputChange {
    /// The lang or xml:lang attribute of an element, or the default language of its document.
    Language,
    /// The dir attribute of an element.
    DirAttribute,
    /// Something of an element that its own directionality resolves from, other than its dir attribute.
    Directionality,
    /// The text under an element, which an element with auto directionality above it resolves from.
    TextUnder,
    /// The nodes assigned to a slot.
    SlotAssignment,
}

/// Republishes the languages or the directionalities that `change` to `node`, an element, moves.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn style_engine_record_language_input_changed(node: &NodeCell, change: LanguageInputChange) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { NodeRef::from_cell(node, &main_thread) };
    match change {
        LanguageInputChange::Language => invalidate_style_after_language_change(&mut main_thread, node),
        LanguageInputChange::DirAttribute => {
            if node.is_connected() && has_auto_directionality(&main_thread, node) {
                node.document_core().set_has_element_with_auto_directionality();
            }
            invalidate_style_after_directionality_change(&mut main_thread, node);
        }
        LanguageInputChange::Directionality => invalidate_style_after_directionality_change(&mut main_thread, node),
        LanguageInputChange::TextUnder => invalidate_style_after_text_change_under(&mut main_thread, node),
        LanguageInputChange::SlotAssignment => invalidate_style_after_slot_assignment_change(&mut main_thread, node),
    }
}
