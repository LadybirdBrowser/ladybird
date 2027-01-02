/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a view transition asks of a document and of the elements it captures.

use core::ptr::NonNull;

use ak::{Utf16FlyString, Utf16String};
use libcompositing_rust::node_slot_id::NodeSlotId;

use super::abstract_element::AbstractElement;
use super::bindings::{OnMainThread, may_run_script_and_node};
use super::cssom_view::{document_element, forced_read, host_of, layout_node_of_abstract_element};
use super::document::{UpdateLayoutReason, update_layout};
use super::node::NodeCell;
use super::node_directory::unique_id;
use super::view_transition_tree::tree_scoped_value_is_of_the_document;
use crate::css::css_enums::keyword;
use crate::css::property_metadata::property_id;
use crate::css::selector::PseudoElementType;
use crate::css::serialize::serialize_style_value_to_utf16;
use crate::css::style::arrivals::queue_change_of_document;
use crate::css::style::boundary::StyleChange;
use crate::css::style::computed_style_read::computed_style_value;
use crate::css::style::{host_atoms, sheet_input};
use crate::css::style_value::StyleValueData;
use crate::dom::bindings::main_thread_and_node;
use crate::html::offset_parent;
use crate::layout::node_data::DomPaintFact;
use crate::layout::script_entries::paintable_box_fragment_count;
use crate::layout::tree_update_marks::{FfiBoxMarks, render_state_mark_pseudo_element_box};
use crate::painting::ffi::render_state_has_paintable_row;
use crate::painting::paint_read::PaintRead;
use crate::render_state::DocumentHost;
use crate::stage::MainThread;

/// The box of `element`, unless it is not rendered.
fn box_of<'a>(main_thread: &'a MainThread<'_>, element: AbstractElement) -> Option<(&'a DocumentHost, NodeSlotId)> {
    let host = host_of(main_thread, element.element)?;
    let slot = layout_node_of_abstract_element(main_thread, host, element)?;
    render_state_has_paintable_row(host, slot).then_some((host, slot))
}

/// https://drafts.csswg.org/css-images-4/#element-not-rendered
pub fn is_rendered(cx: impl OnMainThread, element: &NodeCell, pseudo_element: Option<u8>) -> bool {
    let (main_thread, element) = main_thread_and_node(cx, element);
    let element = AbstractElement {
        element,
        pseudo_element,
    };
    // An element is not rendered if it does not have an associated box.
    box_of(&main_thread, element).is_some()
}

pub fn has_more_than_one_box_fragment(cx: impl OnMainThread, element: &NodeCell, pseudo_element: Option<u8>) -> bool {
    let (main_thread, element) = main_thread_and_node(cx, element);
    let element = AbstractElement {
        element,
        pseudo_element,
    };
    box_of(&main_thread, element).is_some_and(|(host, slot)| paintable_box_fragment_count(host, slot) > 1)
}

/// https://drafts.csswg.org/css-view-transitions-1/#document-scoped-view-transition-name
pub fn document_scoped_view_transition_name(
    cx: impl OnMainThread,
    element: &NodeCell,
    pseudo_element: Option<u8>,
) -> Option<Utf16FlyString> {
    let (mut main_thread, element) = main_thread_and_node(cx, element);

    // To get the document-scoped view transition name for an Element element:

    // 1. Let scopedViewTransitionName be the computed value of view-transition-name for element.
    let style = AbstractElement {
        element,
        pseudo_element,
    }
    .installed_style(&main_thread);
    let values = style.expect("a rendered element has a style").computed_values();
    let scoped_view_transition_name = match values.misc_interaction().view_transition_name.optional_data()? {
        // https://drafts.csswg.org/css-view-transitions-2/#additions-to-vt-name
        // Return a unique string starting with "-ua-". The string should remain consistent and unique for this element
        // and Document, at least for the lifetime of element's node document's active view transition.
        // NB: This is the used value of match-element.
        StyleValueData::Keyword { keyword } if *keyword == keyword::MATCH_ELEMENT => {
            let id = unique_id(&mut main_thread, element);
            Utf16FlyString::from_utf8(&match pseudo_element {
                None => format!("-ua-match-element-{id}"),
                Some(pseudo_element) => format!("-ua-match-element-{id}-{pseudo_element}"),
            })
        }
        name => custom_ident(name)?,
    };

    // 2. If scopedViewTransitionName is associated with element’s node document, then return
    //    scopedViewTransitionName.
    // 3. Otherwise, return none.
    tree_scoped_value_is_of_the_document(&main_thread, element, pseudo_element, property_id::VIEW_TRANSITION_NAME)
        .then_some(scoped_view_transition_name)
}

/// The serialization of the computed value of a longhand for `element`, or for its `pseudo_element`, which is rendered.
pub fn serialized_computed_value(
    cx: impl OnMainThread,
    element: &NodeCell,
    pseudo_element: Option<u8>,
    property: u16,
) -> Option<Utf16String> {
    let (main_thread, element) = main_thread_and_node(cx, element);
    let element = AbstractElement {
        element,
        pseudo_element,
    };
    let value = computed_style_value(element.installed_style(&main_thread)?, property)?;
    Some(Utf16String::from_utf16(&serialize_style_value_to_utf16(&value)))
}

/// Whether `pseudo_element`, a [`PseudoElementType`], is a ::backdrop.
#[must_use]
pub fn is_backdrop(pseudo_element: u8) -> bool {
    pseudo_element == PseudoElementType::Backdrop as u8
}

/// Whether the `pseudo_element` of `element` has a box that the page does not leave out as one captured in a view
/// transition.
pub fn pseudo_element_shows_in_the_page(cx: impl OnMainThread, element: &NodeCell, pseudo_element: u8) -> bool {
    let (main_thread, element) = main_thread_and_node(cx, element);
    let element = AbstractElement {
        element,
        pseudo_element: Some(pseudo_element),
    };
    box_of(&main_thread, element).is_some_and(|(host, slot)| {
        host.read_rows(forced_read(), false, |rows| {
            !rows.node_has_dom_paint_fact(slot, DomPaintFact::CapturedInAViewTransition)
        })
    })
}

/// Has the page leave out the `pseudo_element` of `element`, whose captured image the view transition shows, or paint it
/// again.
/// https://drafts.csswg.org/css-view-transitions-1/#captured-in-a-view-transition
pub fn set_pseudo_element_captured(cx: impl OnMainThread, element: &NodeCell, pseudo_element: u8, value: bool) {
    let (main_thread, element) = main_thread_and_node(cx, element);
    let (Some(host), Some(style_node)) = (host_of(&main_thread, element), element.style_node_id()) else {
        return;
    };
    let generated_for = pseudo_element + 1;
    let change = StyleChange::SetPseudoElementCaptured {
        element: style_node,
        generated_for,
        value,
    };
    queue_change_of_document(host, element.document(), change);
    let marks = FfiBoxMarks {
        has_dom_paint_facts: true,
        dom_paint_facts: if value {
            DomPaintFact::CapturedInAViewTransition as u8
        } else {
            0
        },
        ..Default::default()
    };
    render_state_mark_pseudo_element_box(host, style_node.raw(), generated_for, marks);
}

/// The identifier strings of the computed value of view-transition-class for `element`, where it is associated with the
/// document of the element.
pub fn view_transition_classes(
    cx: impl OnMainThread,
    element: &NodeCell,
    pseudo_element: Option<u8>,
) -> Vec<Utf16FlyString> {
    let (main_thread, element) = main_thread_and_node(cx, element);
    let style = AbstractElement {
        element,
        pseudo_element,
    }
    .installed_style(&main_thread);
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
        || tree_scoped_value_is_of_the_document(
            &main_thread,
            element,
            pseudo_element,
            property_id::VIEW_TRANSITION_CLASS,
        )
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
