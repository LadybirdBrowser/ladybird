/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a view transition asks of a document and of the elements it captures.

use core::ptr::NonNull;

use ak::Utf16FlyString;
use libcompositing_rust::node_slot_id::NodeSlotId;

use super::bindings::{OnMainThread, may_run_script_and_node};
use super::cssom_view::{document_element, host_of, layout_node};
use super::document::{UpdateLayoutReason, update_layout};
use super::element::as_element;
use super::node::NodeCell;
use super::node_directory::unique_id;
use super::node_ref::NodeRef;
use super::view_transition_tree::tree_scoped_value_is_of_the_document;
use crate::css::css_enums::keyword;
use crate::css::property_metadata::property_id;
use crate::css::style::arrivals::queue_change_of_document;
use crate::css::style::boundary::StyleChange;
use crate::css::style::computed_style_read::computed_style_value;
use crate::css::style::{host_atoms, sheet_input};
use crate::css::style_value::StyleValueData;
use crate::dom::bindings::main_thread_and_node;
use crate::html::offset_parent;
use crate::layout::script_entries::paintable_box_fragment_count;
use crate::painting::ffi::render_state_has_paintable_row;
use crate::painting::style_queries::handle_value;
use crate::render_state::DocumentHost;
use crate::stage::MainThread;

/// The box of `element`, unless it is not rendered.
fn box_of<'a>(main_thread: &'a MainThread<'_>, element: NodeRef) -> Option<(&'a DocumentHost, NodeSlotId)> {
    let host = host_of(main_thread, element)?;
    let slot = layout_node(main_thread, host, element)?;
    render_state_has_paintable_row(host, slot).then_some((host, slot))
}

/// https://drafts.csswg.org/css-images-4/#element-not-rendered
pub fn is_rendered(cx: impl OnMainThread, element: &NodeCell) -> bool {
    let (main_thread, element) = main_thread_and_node(cx, element);
    // An element is not rendered if it does not have an associated box.
    box_of(&main_thread, element).is_some()
}

pub fn has_more_than_one_box_fragment(cx: impl OnMainThread, element: &NodeCell) -> bool {
    let (main_thread, element) = main_thread_and_node(cx, element);
    box_of(&main_thread, element).is_some_and(|(host, slot)| paintable_box_fragment_count(host, slot) > 1)
}

/// https://drafts.csswg.org/css-view-transitions-1/#document-scoped-view-transition-name
pub fn document_scoped_view_transition_name(cx: impl OnMainThread, element: &NodeCell) -> Option<Utf16FlyString> {
    let (mut main_thread, element) = main_thread_and_node(cx, element);

    // To get the document-scoped view transition name for an Element element:

    // 1. Let scopedViewTransitionName be the computed value of view-transition-name for element.
    let style = as_element(&main_thread, element).installed_style();
    let values = style.expect("a rendered element has a style").computed_values();
    let scoped_view_transition_name = match handle_value(&values.misc_interaction().view_transition_name)? {
        // https://drafts.csswg.org/css-view-transitions-2/#additions-to-vt-name
        // Return a unique string starting with "-ua-". The string should remain consistent and unique for this element
        // and Document, at least for the lifetime of element's node document's active view transition.
        // NB: This is the used value of match-element.
        StyleValueData::Keyword { keyword } if *keyword == keyword::MATCH_ELEMENT => {
            let id = unique_id(&mut main_thread, element);
            Utf16FlyString::from_utf8(&format!("-ua-match-element-{id}"))
        }
        name => custom_ident(name)?,
    };

    // 2. If scopedViewTransitionName is associated with element’s node document, then return
    //    scopedViewTransitionName.
    // 3. Otherwise, return none.
    tree_scoped_value_is_of_the_document(&main_thread, element, property_id::VIEW_TRANSITION_NAME)
        .then_some(scoped_view_transition_name)
}

/// The identifier strings of the computed value of view-transition-class for `element`, where it is associated with the
/// document of the element.
pub fn view_transition_classes(cx: impl OnMainThread, element: &NodeCell) -> Vec<Utf16FlyString> {
    let (main_thread, element) = main_thread_and_node(cx, element);
    let style = as_element(&main_thread, element).installed_style();
    let value = style.and_then(|style| computed_style_value(style, property_id::VIEW_TRANSITION_CLASS));
    let classes: Vec<_> = match value.as_deref() {
        Some(StyleValueData::ValueList { values, .. }) => values
            .as_slice()
            .iter()
            .filter_map(|class| custom_ident(class.data()))
            .collect(),
        Some(class) => custom_ident(class).into_iter().collect(),
        None => Vec::new(),
    };
    if classes.is_empty()
        || tree_scoped_value_is_of_the_document(&main_thread, element, property_id::VIEW_TRANSITION_CLASS)
    {
        classes
    } else {
        Vec::new()
    }
}

fn custom_ident(value: &StyleValueData) -> Option<Utf16FlyString> {
    match value {
        StyleValueData::CustomIdent { custom_ident } => Some(Utf16FlyString::from_utf16(custom_ident.units())),
        _ => None,
    }
}

/// https://drafts.csswg.org/css-scoping-1/#flat-tree
pub fn flat_tree_parent_element(cx: impl OnMainThread, element: &NodeCell) -> Option<NonNull<NodeCell>> {
    let (_, element) = main_thread_and_node(cx, element);
    offset_parent::flat_tree_parent_element(element).map(|parent| NonNull::from(parent.cell()))
}

/// Has the selectors of the named view transition pseudo-elements match their classes against `classes`: each is a view
/// transition name with a class of the element captured under that name.
pub fn set_captured_classes(
    cx: impl OnMainThread,
    document: &NodeCell,
    classes: &[(&Utf16FlyString, &Utf16FlyString)],
) {
    let (mut main_thread, document) = may_run_script_and_node(cx, document);
    sheet_input::flush_deferred_style_change_event(&mut main_thread, document);
    let host = sheet_input::host_of(document);
    // SAFETY: The caller holds the names and the classes.
    let intern = |name: &Utf16FlyString| unsafe { host_atoms::intern(host, name.raw_identity()) };
    let change = StyleChange::SetViewTransitionClasses {
        document_element: document_element(document).and_then(|element| element.style_node_id()),
        names: classes.iter().map(|(name, _)| intern(name)).collect(),
        classes: classes.iter().map(|(_, class)| intern(class)).collect(),
    };
    queue_change_of_document(host, document, change);
}

pub fn update_layout_for_capture(cx: impl OnMainThread, document: &NodeCell) {
    let (mut main_thread, document) = may_run_script_and_node(cx, document);
    update_layout(&mut main_thread, document, UpdateLayoutReason::ViewTransitionCapture);
}

pub fn update_layout_for_pseudo_element_styles(cx: impl OnMainThread, document: &NodeCell) {
    let (mut main_thread, document) = may_run_script_and_node(cx, document);
    let reason = UpdateLayoutReason::ViewTransitionPseudoElementStyles;
    update_layout(&mut main_thread, document, reason);
}
