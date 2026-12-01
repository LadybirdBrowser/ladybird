/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The top layer of documents, https://drafts.csswg.org/css-position-4/#top-layer
//!
//! A document keeps its top layer and its pending top layer removals in its rarer extras, see rare_extras.rs, as lists
//! in order, from the first time an element of it is added to the top layer. An element keeps whether its node
//! document's top layer contains it, whether it is in the top layer and whether it is rendered in the top layer as
//! bits of the extra flags of its core, which the style engine and layout read in place. So asking whether an element
//! is a member reads no list, and only taking one out of a list searches the list, which holds the few elements that
//! are open as modal dialogs, popovers or fullscreen elements.
//!
//! The style engine's record of the top layer, its invalidation for the rendered in the top layer flag, and the
//! layout tree updates that a membership change needs are C++'s, which the algorithms here reach through a hook.

use core::cell::OnceCell;

use libgc_api::Trace;

use super::element_core::ELEMENT_EXTRA_CONTAINED_IN_TOP_LAYER;
use super::element_core::ELEMENT_EXTRA_IN_TOP_LAYER;
use super::element_core::ELEMENT_EXTRA_RENDERED_IN_TOP_LAYER;
use super::hooks;
use super::hooks::TopLayerStep;
use super::node::NodeCell;
use super::node_core::NodeMember;
use super::node_ref::NodeRef;
use super::rare_extras::ensure_rare_extras;
use super::rare_extras::rare_extras;
use super::slots::NodeListField;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The top layer and the pending top layer removals of a document.
struct TopLayerLists {
    /// https://drafts.csswg.org/css-position-4/#document-top-layer
    top_layer: NodeListField,
    /// https://drafts.csswg.org/css-position-4/#pending-top-layer-removals
    pending_top_layer_removals: NodeListField,
}

impl Drop for TopLayerLists {
    fn drop(&mut self) {
        self.top_layer.free();
        self.pending_top_layer_removals.free();
    }
}

/// The field of the rarer extras of a document that holds its TopLayerLists.
#[derive(Default)]
pub(crate) struct TopLayerField(OnceCell<Box<TopLayerLists>>);

// SAFETY: Visits the elements of the lists in place, in memory that the document owns, which only the top layer
//         algorithms grow, write and free while it lives, never a finalizer or sweep callback.
unsafe impl Trace for TopLayerField {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        let Some(lists) = self.0.get() else {
            return;
        };
        lists.top_layer.trace(visitor);
        lists.pending_top_layer_removals.trace(visitor);
    }
}

/// The TopLayerLists of `document`, if an element of it was ever added to the top layer.
fn top_layer_lists<'a>(document: NodeRef) -> Option<&'a TopLayerLists> {
    rare_extras(document)?.rarer()?.top_layer.0.get().map(|lists| &**lists)
}

/// The TopLayerLists of `document`, which are allocated if no element of it was ever added to the top layer.
fn ensure_top_layer_lists<'a>(main_thread: &mut MainThread<'_>, document: NodeRef) -> &'a TopLayerLists {
    ensure_rare_extras(main_thread, document)
        .ensure_rarer()
        .top_layer
        .0
        .get_or_init(|| {
            Box::new(TopLayerLists {
                top_layer: NodeListField::new(),
                pending_top_layer_removals: NodeListField::new(),
            })
        })
}

/// Tells C++ whether the top layer of `document` contains an element, see DOCUMENT_STYLE_HAS_TOP_LAYER_ELEMENTS.
fn top_layer_membership_changed(document: NodeRef, lists: &TopLayerLists) {
    document
        .document_core()
        .set_has_top_layer_elements(!lists.top_layer.is_empty());
}

/// Removes `element` from `list`, if the list contains it.
fn remove_from_list(list: &NodeListField, element: NodeRef) {
    if let Some(index) = list.position(element) {
        list.remove(index);
    }
}

#[inline(always)]
fn has_flag(element: NodeRef, flag: u8) -> bool {
    element
        .element_core()
        .expect("only an element is added to the top layer")
        .extra_flags()
        & flag
        != 0
}

#[inline(always)]
fn set_flag(element: NodeRef, flag: u8, value: bool) {
    let core = element
        .element_core()
        .expect("only an element is added to the top layer");
    let flags = core.extra_flags();
    core.set_extra_flags(if value { flags | flag } else { flags & !flag });
}

/// Whether `element` is contained in its node document's top layer.
/// https://drafts.csswg.org/css-position-4/#document-top-layer
#[inline(always)]
pub(crate) fn is_contained_in_top_layer(element: NodeRef) -> bool {
    has_flag(element, ELEMENT_EXTRA_CONTAINED_IN_TOP_LAYER)
}

/// Whether `element` is contained in its node document's pending top layer removals.
/// https://drafts.csswg.org/css-position-4/#pending-top-layer-removals
/// NB: The pending top layer removals only ever hold elements that the top layer contains, and those are exactly the
///     elements the top layer contains that are not in the top layer.
#[inline(always)]
pub(crate) fn is_contained_in_pending_top_layer_removals(element: NodeRef) -> bool {
    let core = element
        .element_core()
        .expect("only an element is added to the top layer");
    core.extra_flags() & (ELEMENT_EXTRA_CONTAINED_IN_TOP_LAYER | ELEMENT_EXTRA_IN_TOP_LAYER)
        == ELEMENT_EXTRA_CONTAINED_IN_TOP_LAYER
}

/// An element el is in the top layer if el is contained in its node document's top layer but not contained in its node
/// document's pending top layer removals.
/// https://drafts.csswg.org/css-position-4/#in-the-top-layer
#[inline(always)]
pub(crate) fn is_in_top_layer(element: NodeRef) -> bool {
    has_flag(element, ELEMENT_EXTRA_IN_TOP_LAYER)
}

/// Sets whether `element` is rendered in the top layer, and has the style engine respond where that changes.
/// https://drafts.csswg.org/css-position-4/#render-in-the-top-layer
fn set_rendered_in_top_layer(main_thread: &mut MainThread<'_>, element: NodeRef, rendered_in_top_layer: bool) {
    if has_flag(element, ELEMENT_EXTRA_RENDERED_IN_TOP_LAYER) == rendered_in_top_layer {
        return;
    }
    set_flag(element, ELEMENT_EXTRA_RENDERED_IN_TOP_LAYER, rendered_in_top_layer);
    hooks::top_layer_step(main_thread, element, TopLayerStep::RenderedInTopLayerChanged);
}

/// https://drafts.csswg.org/css-position-4/#add-an-element-to-the-top-layer
pub(crate) fn add_an_element_to_the_top_layer(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // 1. Let doc be el's node document.
    let document = element.document();
    let lists = ensure_top_layer_lists(main_thread, document);

    // 2. If el is already contained in doc's top layer:
    if is_contained_in_top_layer(element) {
        // Assert: el is also in doc's pending top layer removals. (Otherwise, this is a spec error.)
        assert!(is_contained_in_pending_top_layer_removals(element));

        // Remove el from both doc's top layer and pending top layer removals.
        remove_from_list(&lists.top_layer, element);
        remove_from_list(&lists.pending_top_layer_removals, element);
    }

    // 3. Append el to doc's top layer.
    lists.top_layer.push(element);
    top_layer_membership_changed(document, lists);
    set_flag(
        element,
        ELEMENT_EXTRA_CONTAINED_IN_TOP_LAYER | ELEMENT_EXTRA_IN_TOP_LAYER,
        true,
    );

    // FIXME: 4. At the UA !important cascade origin, add a rule targeting el containing an overlay: auto declaration.
    set_rendered_in_top_layer(main_thread, element, true);
    hooks::top_layer_step(main_thread, element, TopLayerStep::MembershipChanged);
    hooks::top_layer_step(main_thread, document, TopLayerStep::TopLayerChanged);
}

/// https://drafts.csswg.org/css-position-4/#request-an-element-to-be-removed-from-the-top-layer
pub(crate) fn request_an_element_to_be_removed_from_the_top_layer(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // 1. Let doc be el's node document.
    // 2. If el is not contained doc's top layer, or el is already contained in doc's pending top layer removals,
    //    return.
    if !is_contained_in_top_layer(element) || is_contained_in_pending_top_layer_removals(element) {
        return;
    }
    let lists = top_layer_lists(element.document()).expect("a document that contains an element has a top layer");

    // FIXME: 3. Remove the UA !important overlay: auto rule targeting el.
    set_rendered_in_top_layer(main_thread, element, false);
    hooks::top_layer_step(main_thread, element, TopLayerStep::MembershipChanged);

    // 4. Append el to doc's pending top layer removals.
    lists.pending_top_layer_removals.push(element);
    set_flag(element, ELEMENT_EXTRA_IN_TOP_LAYER, false);
}

/// https://drafts.csswg.org/css-position-4/#remove-an-element-from-the-top-layer-immediately
pub(crate) fn remove_an_element_from_the_top_layer_immediately(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // 1. Let doc be el's node document.
    let document = element.document();

    // 2. Remove el from doc's top layer and pending top layer removals.
    if let Some(lists) = top_layer_lists(document) {
        remove_from_list(&lists.top_layer, element);
        remove_from_list(&lists.pending_top_layer_removals, element);
        top_layer_membership_changed(document, lists);
    }
    set_flag(
        element,
        ELEMENT_EXTRA_CONTAINED_IN_TOP_LAYER | ELEMENT_EXTRA_IN_TOP_LAYER,
        false,
    );

    // FIXME: 3. Remove the UA !important overlay: auto rule targeting el, if it exists.
    set_rendered_in_top_layer(main_thread, element, false);

    hooks::top_layer_step(main_thread, element, TopLayerStep::MembershipChanged);
    hooks::top_layer_step(main_thread, document, TopLayerStep::TopLayerChanged);
}

/// https://drafts.csswg.org/css-position-4/#process-top-layer-removals
fn process_top_layer_removals(main_thread: &mut MainThread<'_>, document: NodeRef) {
    let Some(lists) = top_layer_lists(document) else {
        return;
    };

    // 1. For each element el in doc's pending top layer removals: if el's computed value of overlay is none, or el is
    //    not rendered, remove from the top layer immediately el.
    // NB: Requesting the removal of el already took it out of the rendering in the top layer, and told the layout tree
    //     of its membership change, so only the lists and the style engine's record of them change here.
    let mut removed_any = false;
    let mut index = 0;
    while index < lists.pending_top_layer_removals.len() {
        let element = lists.pending_top_layer_removals.get(index);
        // FIXME: Implement the overlay property.
        if hooks::top_layer_step(main_thread, element, TopLayerStep::IsRendered) {
            index += 1;
            continue;
        }
        lists.pending_top_layer_removals.remove(index);
        remove_from_list(&lists.top_layer, element);
        set_flag(element, ELEMENT_EXTRA_CONTAINED_IN_TOP_LAYER, false);
        removed_any = true;
    }
    if removed_any {
        top_layer_membership_changed(document, lists);
        hooks::top_layer_step(main_thread, document, TopLayerStep::TopLayerChanged);
    }
}

/// Adds `element` to the top layer, for C++.
/// https://drafts.csswg.org/css-position-4/#add-an-element-to-the-top-layer
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_add_an_element_to_the_top_layer(element: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    add_an_element_to_the_top_layer(&mut main_thread, element);
}

/// Removes `element` from the top layer immediately, for C++.
/// https://drafts.csswg.org/css-position-4/#remove-an-element-from-the-top-layer-immediately
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_remove_an_element_from_the_top_layer_immediately(element: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    remove_an_element_from_the_top_layer_immediately(&mut main_thread, element);
}

/// Processes the top layer removals of `document`, for the rendering update.
/// https://drafts.csswg.org/css-position-4/#process-top-layer-removals
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_process_top_layer_removals(document: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    process_top_layer_removals(&mut main_thread, document);
}

/// The top layer of `document`, as `count` GC::Member<Node>s of elements, in order, for C++, which reads them while
/// the top layer does not change.
/// https://drafts.csswg.org/css-position-4/#document-top-layer
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_top_layer_elements(document: &NodeCell, count: &mut usize) -> *const NodeMember {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    match top_layer_lists(document) {
        Some(lists) => {
            *count = lists.top_layer.len();
            lists.top_layer.as_ptr()
        }
        None => {
            *count = 0;
            core::ptr::null()
        }
    }
}
