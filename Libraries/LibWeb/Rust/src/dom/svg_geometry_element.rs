/*
 * Copyright (c) 2020, Matthew Olsson <mattco@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::dom::layout_invalidation::{LayoutUpdateReason, set_needs_layout_update};
use core::ffi::c_void;

use libgfx_rust::WindingRule;
use libgfx_rust::path::{Path, PathVertex, StrokeStyle};

use crate::css::css_enums::fill_rule;
use crate::dom::bindings::main_thread_and_node;
use crate::dom::node::NodeCell;
use crate::dom::node_ref::{NodeRef, RawNodeRef};
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::BorrowedString;
use crate::dom::svg_graphics_element::ctm;
use crate::layout::StyleValues;
use crate::layout::svg_formatting_context::{FfiSvgGeometryElementShape, SvgAttributeFacts};
use crate::stage::{MainThread, OnMainThread};
use crate::svg::referrers::followed_shape_changed;
use crate::svg::stroke_style::{percentage_basis, svg_stroke_style_for_percentage_basis};

unsafe extern "C" {
    fn web_svg_geometry_element_measure(
        element: RawNodeRef,
        context: *mut c_void,
        measure: unsafe extern "C" fn(*mut c_void, &FfiSvgGeometryElementShape),
    );
}

fn measure_geometry<R, M>(_: &mut MainThread<'_>, element: NodeRef, measure: M) -> Option<R>
where
    M: FnOnce(&FfiSvgGeometryElementShape, &Path, StyleValues<'_>, &SvgAttributeFacts) -> R,
{
    struct Context<R, M> {
        measure: Option<M>,
        result: Option<R>,
    }

    unsafe extern "C" fn run<R, M>(context: *mut c_void, shape: &FfiSvgGeometryElementShape)
    where
        M: FnOnce(&FfiSvgGeometryElementShape, &Path, StyleValues<'_>, &SvgAttributeFacts) -> R,
    {
        // SAFETY: The context is the one below, which nothing else borrows during the call.
        let context = unsafe { &mut *context.cast::<Context<R, M>>() };
        let measure = context.measure.take().expect("C++ measures the geometry once");
        // SAFETY: C++ lends a live element and a live style for the call, which it makes on the main thread.
        context.result = Some(unsafe { shape.measure(|path, style, facts| measure(shape, path, style, facts)) });
    }

    let mut context = Context {
        measure: Some(measure),
        result: None,
    };
    // SAFETY: The element is a live SVG geometry element, and the context outlives the call.
    unsafe { web_svg_geometry_element_measure(element, (&raw mut context).cast(), run::<R, M>) };
    context.result
}

/// https://svgwg.org/svg2-draft/paths.html#TermEquivalentPath
pub(crate) fn equivalent_path_vertices(main_thread: &mut MainThread<'_>, element: NodeRef) -> Vec<PathVertex> {
    measure_geometry(main_thread, element, |_, path, _, _| path.vertices()).unwrap_or_default()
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

    // NB: The host coordinate space of a non-scaling stroke is the coordinate space of the element's viewport.
    // FIXME: A single scale factor is only right for a uniform scale. Stroke a non-scaling stroke in the host
    //        coordinate space instead, so that a non-uniform scale or a skew is accounted for.
    let host_scale = ctm(&mut main_thread, element).map_or(1.0, |ctm| {
        let [a, b, c, d, _, _] = ctm.values.map(f64::from);
        ((a * d - b * c) as f32).abs().sqrt()
    });

    measure_geometry(&mut main_thread, element, |shape, path, style, geometry| {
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
        let stroke = svg_stroke_style_for_percentage_basis(&style, percentage_basis(shape.viewport_size));
        // https://svgwg.org/svg2-draft/painting.html#PaintingVectorEffects
        // With the non-scaling-stroke vector effect, stroke outline shall be calculated in the "host" coordinate
        // space instead of user coordinate system.
        let stroke_scale = if stroke.non_scaling_stroke && host_scale > 0.0 {
            1.0 / host_scale
        } else {
            1.0
        };
        let stroke_style = StrokeStyle {
            thickness: stroke.width * stroke_scale,
            cap_style: stroke.cap_style,
            join_style: stroke.join_style,
            miter_limit: stroke.miter_limit,
            dash_array: if dash_scale.is_finite() {
                stroke
                    .dash_array
                    .iter()
                    .map(|dash| dash * dash_scale * stroke_scale)
                    .collect()
            } else {
                Vec::new()
            },
            dash_offset: if dash_scale.is_finite() {
                stroke.dash_offset * dash_scale * stroke_scale
            } else {
                0.0
            },
        };
        if stroke_style.thickness <= 0.0 {
            return false;
        }
        path.stroke_contains(&stroke_style, x, y)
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
