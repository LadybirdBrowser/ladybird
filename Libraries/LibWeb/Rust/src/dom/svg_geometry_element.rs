/*
 * Copyright (c) 2020, Matthew Olsson <mattco@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::dom::layout_invalidation::{LayoutUpdateReason, set_needs_layout_update};
use std::sync::Arc;

use libgfx_rust::WindingRule;
use libgfx_rust::path::{Path, StrokeStyle};

use crate::css::css_enums::fill_rule;
use crate::css::css_pixels::{CssPixels, FfiCssPixelSize};
use crate::css::style::bridge::{ElementRecordDemand, declared_only_record};
use crate::css::style::engine_calls::answer_element_record_demand;
use crate::css::style::pipeline::Record;
use crate::css::style::reaction_application::FfiStyleUpdateMode;
use crate::css::style::scope_sheets::layout_node_arena_host;
use crate::css::style::style_update::{update_style, update_style_for_element};
use crate::dom::abstract_element::AbstractElement;
use crate::dom::bindings::main_thread_and_node;
use crate::dom::cssom_view::forced_read;
use crate::dom::dispatch::document_with_api_base_url;
use crate::dom::document::UpdateLayoutReason;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::BorrowedString;
use crate::dom::svg_graphics_element::{outermost_svg_element, transform_to_outermost_svg};
use crate::layout::StyleValues;
use crate::layout::svg_formatting_context::{SvgAttributeFacts, measure_shape, path_commands};
use crate::stage::{MainThread, OnMainThread};
use crate::svg::ParsedPath;
use crate::svg::referrers::followed_shape_changed;
use crate::svg::stroke_style::{StrokeSpace, percentage_basis, svg_stroke_style_for_percentage_basis};
use crate::svg::svg_length_value::{update_layout_for_viewport_size, viewport_size};

/// The style of `element` to measure its geometry with.
fn style_of(main_thread: &mut MainThread<'_>, element: NodeRef) -> Option<Arc<Record>> {
    // NB: Update style for the element so that the correct computed values are used to generate the path - this is done
    //     separately from the layout update since it may have been skipped if the element was display: none.
    let abstract_element = AbstractElement::of_element(element);
    update_style_for_element(main_thread, abstract_element, FfiStyleUpdateMode::Normal);
    if let Some(style) = abstract_element.held_style(main_thread) {
        return Some(style);
    }

    // NB: An element with no style is either in a subtree that is not rendered, which the style engine answers
    //     without installing anything, or outside the document, where no rule reaches it. The engine of the window's
    //     document computes the latter, as an element's own document may never have been styled, like the one
    //     holding a template's contents, whose elements have no style even where they are connected.
    let document = element.document();
    if let Some(node) = element.style_node_id()
        && !document.document_core().created_for_appropriate_template_contents()
    {
        let host = layout_node_arena_host(document, true)?;
        let read = host.begun_read_of_script_call(forced_read());
        return answer_element_record_demand(host, read, node, ElementRecordDemand::ElementRead);
    }

    // NB: The engine of the window's document owns that document from its first style update, which may not have run.
    let style_document = document_with_api_base_url(document);
    update_style(main_thread, style_document);
    let host = layout_node_arena_host(style_document, true)?;
    let read = host.begun_read_of_script_call(forced_read());
    declared_only_record(main_thread, host, read, style_document.style_node_id()?, element)
}

fn measure_geometry<R>(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    measure: impl FnOnce(FfiCssPixelSize, &Path, StyleValues<'_>, &SvgAttributeFacts) -> R,
) -> Option<R> {
    // NB: Update layout so that the viewport size is resolved correctly
    update_layout_for_viewport_size(main_thread, element, UpdateLayoutReason::SVGPathLength);
    let (width, height) = viewport_size(main_thread, element);
    let viewport_size = FfiCssPixelSize {
        width: CssPixels::nearest_value_for(width),
        height: CssPixels::nearest_value_for(height),
    };

    let record = style_of(main_thread, element)?;
    let style = StyleValues::new(record.computed_values());
    Some(measure_shape(
        main_thread,
        element,
        style,
        viewport_size,
        |path, facts| measure(viewport_size, path, style, facts),
    ))
}

/// Reads the equivalent path of the shape `element`, and the commands that give it if it is a path element.
/// https://svgwg.org/svg2-draft/paths.html#TermEquivalentPath
pub(crate) fn equivalent_path<R>(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    read: impl FnOnce(&Path, Option<&ParsedPath>) -> R,
) -> Option<R> {
    measure_geometry(main_thread, element, |_, path, style, _| {
        let commands = (element.class_id() == NodeClassId::SVGPathElement)
            .then(|| path_commands(style))
            .flatten();
        read(path, commands)
    })
}

pub fn svg_geometry_element_fill_contains(cx: impl OnMainThread, element: &NodeCell, x: f32, y: f32) -> Option<bool> {
    let (mut main_thread, element) = main_thread_and_node(cx, element);
    measure_geometry(&mut main_thread, element, |_, path, style, _| {
        let winding_rule = if style.inherited_svg().fill_rule == fill_rule::EVENODD {
            WindingRule::EvenOdd
        } else {
            WindingRule::Nonzero
        };
        path.contains(x, y, winding_rule)
    })
}

pub fn svg_geometry_element_stroke_contains(cx: impl OnMainThread, element: &NodeCell, x: f32, y: f32) -> Option<bool> {
    let (mut main_thread, element) = main_thread_and_node(cx, element);

    let user_to_host = transform_to_outermost_svg(&mut main_thread, element);
    let zoom = outermost_svg_element(element)
        .and_then(|outermost| outermost.read(&main_thread).as_element()?.installed_style())
        .map_or(1.0, |style| style.computed_values().effective_zoom());

    measure_geometry(&mut main_thread, element, |viewport_size, path, style, geometry| {
        // https://svgwg.org/svg2-draft/paths.html#PathLengthAttribute
        // The user agent will scale all distance-along-a-path computations by the ratio of ‘pathLength’ to the
        // user agent's own computed value for total path length.
        // A value of zero is valid and must be treated as a scaling factor of infinity. A value of zero scaled
        // infinitely must remain zero, while any non-percentage value greater than zero must become +Infinity.
        // AD-HOC: The stroke draws solid, for web compatibility, rather than keeping each zero-length dash or gap at
        //         zero; that's the same stroke for any dash array without a zero in it.
        let dash_scale = if !geometry.rarer().has_path_length || geometry.rarer().path_length < 0.0 {
            1.0
        } else if geometry.rarer().path_length == 0.0 {
            f32::INFINITY
        } else {
            path.length() / geometry.rarer().path_length
        };
        let stroke = svg_stroke_style_for_percentage_basis(&style, percentage_basis(viewport_size));
        // https://svgwg.org/svg2-draft/painting.html#PaintingVectorEffects
        // With the non-scaling-stroke vector effect, stroke outline shall be calculated in the "host" coordinate
        // space instead of user coordinate system.
        let space = match user_to_host {
            Some(user_to_host) if stroke.non_scaling_stroke => StrokeSpace::of_non_scaling_stroke(user_to_host, zoom),
            _ => StrokeSpace::USER,
        };
        let stroke_style = StrokeStyle {
            thickness: stroke.width,
            cap_style: stroke.cap_style,
            join_style: stroke.join_style,
            miter_limit: stroke.miter_limit,
            dash_array: if dash_scale.is_finite() {
                stroke.dash_array.iter().map(|dash| dash * dash_scale).collect()
            } else {
                Vec::new()
            },
            dash_offset: if dash_scale.is_finite() {
                stroke.dash_offset * dash_scale
            } else {
                0.0
            },
        };
        if stroke_style.thickness <= 0.0 {
            return false;
        }
        space.stroke_contains(path, &stroke_style, x, y)
    })
}

pub fn svg_geometry_element_total_length(cx: impl OnMainThread, element: &NodeCell) -> Option<f32> {
    let (mut main_thread, element) = main_thread_and_node(cx, element);
    measure_geometry(&mut main_thread, element, |_, path, _, _| path.length())
}

pub fn svg_geometry_element_point_at_length(
    cx: impl OnMainThread,
    element: &NodeCell,
    distance: f32,
) -> Option<(f32, f32)> {
    let (mut main_thread, element) = main_thread_and_node(cx, element);
    let [x, y, _, _] = measure_geometry(&mut main_thread, element, |_, path, _, _| {
        path.point_at_length(distance)
    })??;
    Some((x, y))
}

pub(crate) fn attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    value_changed: bool,
) {
    if !value_changed || name.namespace().is_some() {
        return;
    }

    let local_name = name.local_name().raw_identity();
    if [
        ak::fly_string_raw!("pathLength"),
        ak::fly_string_raw!("x1"),
        ak::fly_string_raw!("y1"),
        ak::fly_string_raw!("x2"),
        ak::fly_string_raw!("y2"),
        ak::fly_string_raw!("points"),
    ]
    .contains(&local_name)
    {
        set_needs_layout_update(main_thread, element, LayoutUpdateReason::StyleChange);
        followed_shape_changed(main_thread, element);
    }
}
