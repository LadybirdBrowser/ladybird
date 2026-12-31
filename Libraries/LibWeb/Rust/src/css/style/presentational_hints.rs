/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The presentational hints of elements, as the style engine cascades them. They are published as an element arrives,
//! and again wherever what they are mapped from moves.
//! https://html.spec.whatwg.org/multipage/rendering.html#presentational-hints

use super::bridge::FfiElementDeclarationDelta;
use super::dom_inputs::published_host;
use super::engine_calls::{EngineWrite, queue, stage_element_declaration_delta};
use super::sheet_input::flush_deferred_style_change_event;
use crate::css::declaration_block::{DeclarationBlockBuilder, DeclaredProperty};
use crate::css::style::arrivals::request_frame_for_first_non_replayable_input;
use crate::dom::element::as_element;
use crate::dom::element_steps::presentational_hints;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::html::body::has_link_color_hints;
use crate::stage::MainThread;
use crate::stage::MayRunScript;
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

/// Whether an element of `class` takes hints from the attributes of the table it is in.
pub(super) fn is_table_part(class: NodeClassId) -> bool {
    matches!(
        class,
        NodeClassId::HTMLTableCellElement
            | NodeClassId::HTMLTableColElement
            | NodeClassId::HTMLTableRowElement
            | NodeClassId::HTMLTableSectionElement
    )
}

pub(crate) fn publish_presentational_hints(main_thread: &mut MainThread<'_>, element: NodeRef) {
    let Some((host, node)) = published_host(&element) else {
        return;
    };
    // NB: No attribute maps to a transition property, so hints never start transitions.
    let properties = declared_hints(main_thread, element).into_boxed_slice();
    queue(host, EngineWrite::PresentationalHints { node, properties });
}

/// Has the style of `element` follow its hints, which changed.
fn record_presentational_hints_changed(_main_thread: &mut MainThread<'_>, element: NodeRef) {
    let Some((host, node)) = published_host(&element) else {
        return;
    };
    let document = element.document();
    request_frame_for_first_non_replayable_input(host, document);
    let delta = FfiElementDeclarationDelta {
        node: node.raw(),
        old_block: 1,
        new_block: 1,
    };
    stage_element_declaration_delta(host, &delta);
}

/// Publishes the hints of `element` again, after something beside its own attributes that they are mapped from moved:
/// the table a cell is under, the source element an image takes its dimensions from, the body's link colors for a link,
/// or an input entering or leaving the Image Button state.
pub(crate) fn republish_presentational_hints(main_thread: &mut MainThread<'_>, element: NodeRef) {
    record_presentational_hints_changed(main_thread, element);
    publish_presentational_hints(main_thread, element);
}

/// Notes that an attribute of `element` that maps to a hint changed.
pub(crate) fn presentational_hint_attribute_changed(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    flush_deferred_style_change_event(main_thread, element.document());
    record_presentational_hints_changed(main_thread, element);
    // NB: The presentation attributes of an SVG element are published for all of its changes at once.
    if !element.class_id().is_a(NodeClassId::SVGElement) {
        publish_presentational_hints(main_thread, element);
    }
}
