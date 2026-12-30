/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The presentational hints of elements, as the style engine cascades them. They are published as an element arrives,
//! and again wherever what they are mapped from moves.
//! https://html.spec.whatwg.org/multipage/rendering.html#presentational-hints

use super::bridge::FfiElementDeclarationDelta;
use super::engine_calls::{EngineWrite, queue, style_engine_stage_element_declaration_delta};
use super::sheet_input::flush_deferred_style_change_event;
use super::tree::StyleNodeID;
use crate::css::declaration_block::{DeclarationBlockBuilder, DeclaredProperty};
use crate::dom::element::as_element;
use crate::dom::element_core::ELEMENT_INITIAL_STYLE_FEATURES_PENDING;
use crate::dom::element_steps::presentational_hints;
use crate::dom::entry_node::EntryNode;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::html::body::has_link_color_hints;
use crate::render_state::DocumentHost;
use crate::stage::MainThread;
use crate::svg::svg_element::with_presentation_attribute_style;

/// The hints of `element`, each shorthand expanded to the longhands it decides.
pub(super) fn declared_hints(main_thread: &mut MainThread<'_>, element: NodeRef) -> Vec<DeclaredProperty> {
    // OPTIMIZATION: The hints of an SVG element that is no link with colors from the body are its presentation attributes
    //               alone, which need no list of their own.
    if element.class_id().is_a(NodeClassId::SVGElement) && !has_link_color_hints(main_thread, element) {
        return with_presentation_attribute_style(as_element(main_thread, element), |style| {
            DeclarationBlockBuilder::from_specified_properties(style.iter().map(|(property_id, value)| {
                DeclaredProperty {
                    property_id: *property_id,
                    important: false,
                    value: value.clone(),
                }
            }))
            .properties
        });
    }
    DeclarationBlockBuilder::from_specified_properties(presentational_hints(main_thread, element).into_iter())
        .properties
}

/// The host and the identity of `element`, once its initial features are published. Until they are, they will say what
/// its hints are.
fn published(element: &NodeRef) -> Option<(&DocumentHost, StyleNodeID)> {
    let pending = element.element_core()?.flags() & ELEMENT_INITIAL_STYLE_FEATURES_PENDING != 0;
    if pending || !element.is_connected() {
        return None;
    }
    Some((element.document_core().style_engine_host()?, element.style_node_id()?))
}

pub(crate) fn publish_presentational_hints(main_thread: &mut MainThread<'_>, element: NodeRef) {
    let Some((host, node)) = published(&element) else {
        return;
    };
    // NB: No attribute maps to a transition property, so hints never start transitions.
    let properties = declared_hints(main_thread, element).into_boxed_slice();
    queue(host, EngineWrite::PresentationalHints { node, properties });
}

/// Has the style of `element` follow its hints, which changed.
fn record_presentational_hints_changed(element: NodeRef) {
    let Some((host, node)) = published(&element) else {
        return;
    };
    let document = element.document();
    flush_deferred_style_change_event(document);
    host.engine_memo()
        .arrivals
        .request_frame_for_first_recorded_input(host, document, true);
    let delta = FfiElementDeclarationDelta {
        node: node.raw(),
        old_block: 1,
        new_block: 1,
    };
    style_engine_stage_element_declaration_delta(host, &delta);
}

/// Publishes the hints of `element` again, after something beside its own attributes that they are mapped from moved:
/// the table a cell is under, the source element an image takes its dimensions from, the body's link colors for a link,
/// or an input entering or leaving the Image Button state.
pub(crate) fn republish_presentational_hints(main_thread: &mut MainThread<'_>, element: NodeRef) {
    record_presentational_hints_changed(element);
    publish_presentational_hints(main_thread, element);
}

/// See [`republish_presentational_hints`], for C++.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_republish_presentational_hints(element: EntryNode<'_>) {
    let (mut main_thread, element) = element.enter();
    republish_presentational_hints(&mut main_thread, element);
}

/// Notes that an attribute of `element` that maps to a hint changed.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_presentational_hint_attribute_changed(element: EntryNode<'_>) {
    let (mut main_thread, element) = element.enter();
    record_presentational_hints_changed(element);
    // NB: The presentation attributes of an SVG element are published for all of its changes at once.
    if !element.class_id().is_a(NodeClassId::SVGElement) {
        publish_presentational_hints(&mut main_thread, element);
    }
}
