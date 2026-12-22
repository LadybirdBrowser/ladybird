/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The geometry that the attributes of the SVG shape elements give them, which layout draws and the SVGGeometryElement
//! methods measure: which shape an element draws, the endpoints of a `<line>`, the points of a `<polyline>` or
//! `<polygon>`, and the `pathLength` of any of them. Every other shape's geometry is computed style.
//! https://svgwg.org/svg2-draft/shapes.html

use crate::dom::element::Element;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::html::presentational_hints::attribute_in_no_namespace;
use crate::layout::layout_changes::set_svg_attribute_facts;
use crate::layout::svg_formatting_context::{
    FfiFloatPoint, FfiSvgNumberPercentage, SVG_GEOMETRY_KIND_CIRCLE, SVG_GEOMETRY_KIND_ELLIPSE, SVG_GEOMETRY_KIND_LINE,
    SVG_GEOMETRY_KIND_NONE, SVG_GEOMETRY_KIND_PATH, SVG_GEOMETRY_KIND_POLYGON, SVG_GEOMETRY_KIND_POLYLINE,
    SVG_GEOMETRY_KIND_RECT, SvgAttributeFacts,
};
use crate::render_state::DocumentHost;
use crate::stage::MainThread;
use crate::svg::attribute_parser::{parse_svg_number, parse_svg_number_percentage, parse_svg_points};
use crate::svg::paint_servers::write_pattern_facts;
use crate::svg::resources::write_resource_facts;
use crate::svg::svg_svg_element::write_viewport_facts;
use crate::svg::text::{text_positions, write_text_facts};
use crate::svg::view_box::write_view_box_facts;

crate::stage::main_thread_ffi_entries!(without_host);

/// The value of the coordinate attribute of `element` in no namespace whose local name is `name`, as a number or a
/// percentage, or zero where it is not present or invalid.
fn coordinate_attribute(element: Element<'_>, name: usize) -> FfiSvgNumberPercentage {
    let Some((value, is_percentage)) =
        attribute_in_no_namespace(element, name).and_then(|value| parse_svg_number_percentage(value.units()))
    else {
        return FfiSvgNumberPercentage::default();
    };
    FfiSvgNumberPercentage {
        value: if is_percentage { value / 100.0 } else { value },
        is_percentage,
    }
}

/// Writes the shape `element` draws, the endpoints of a `<line>` and the `pathLength` of a geometry element into
/// `facts`.
pub(crate) fn write_geometry_facts(element: Element<'_>, facts: &mut SvgAttributeFacts) {
    let class_id = element.node().class_id();
    facts.geometry_kind = match class_id {
        NodeClassId::SVGPathElement => SVG_GEOMETRY_KIND_PATH,
        NodeClassId::SVGRectElement => SVG_GEOMETRY_KIND_RECT,
        NodeClassId::SVGCircleElement => SVG_GEOMETRY_KIND_CIRCLE,
        NodeClassId::SVGEllipseElement => SVG_GEOMETRY_KIND_ELLIPSE,
        NodeClassId::SVGLineElement => SVG_GEOMETRY_KIND_LINE,
        NodeClassId::SVGPolylineElement => SVG_GEOMETRY_KIND_POLYLINE,
        NodeClassId::SVGPolygonElement => SVG_GEOMETRY_KIND_POLYGON,
        _ => SVG_GEOMETRY_KIND_NONE,
    };
    if facts.geometry_kind == SVG_GEOMETRY_KIND_NONE {
        return;
    }
    if facts.geometry_kind == SVG_GEOMETRY_KIND_LINE {
        // https://svgwg.org/svg2-draft/shapes.html#LineElement
        facts.rarer_mut().line_x1 = coordinate_attribute(element, ak::fly_string_raw!("x1"));
        facts.rarer_mut().line_y1 = coordinate_attribute(element, ak::fly_string_raw!("y1"));
        facts.rarer_mut().line_x2 = coordinate_attribute(element, ak::fly_string_raw!("x2"));
        facts.rarer_mut().line_y2 = coordinate_attribute(element, ak::fly_string_raw!("y2"));
    }
    // https://svgwg.org/svg2-draft/paths.html#PathLengthAttribute
    if let Some(path_length) = attribute_in_no_namespace(element, ak::fly_string_raw!("pathLength"))
        .and_then(|value| parse_svg_number(value.units()))
    {
        facts.rarer_mut().has_path_length = true;
        facts.rarer_mut().path_length = path_length;
    }
}

/// The points of the `points` attribute of a `<polyline>` or `<polygon>` `element`, or none for any other element.
/// https://svgwg.org/svg2-draft/shapes.html#PolylineElementPointsAttribute
pub(crate) fn shape_points(element: Element<'_>) -> Box<[FfiFloatPoint]> {
    let class_id = element.node().class_id();
    if class_id != NodeClassId::SVGPolylineElement && class_id != NodeClassId::SVGPolygonElement {
        return Box::default();
    }
    let Some(value) = attribute_in_no_namespace(element, ak::fly_string_raw!("points")) else {
        return Box::default();
    };
    parse_svg_points(value.units())
        .into_iter()
        .map(|[x, y]| FfiFloatPoint { x, y })
        .collect()
}

/// What the attributes of the shape element `element` give its geometry, and its points.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
pub(crate) unsafe fn shape_of(element: NodeRef) -> (SvgAttributeFacts, Box<[FfiFloatPoint]>) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    let element = element.read(&main_thread).as_element().expect("a shape is an element");
    let mut facts = SvgAttributeFacts::default();
    write_geometry_facts(element, &mut facts);
    (facts, shape_points(element))
}

/// Publishes what the attributes of the SVG element `element` parse to: what the natural size of an `<svg>` is
/// negotiated from, with what kind of graphics element it is, the resources its style names, the geometry of a shape,
/// the areas and coordinate systems of a mask, clip path or pattern, the view box and ‘preserveAspectRatio’ of an
/// element that fits its content into a viewport, and what positions, fits and references text written into it.
///
/// # Safety
///
/// `host` must be the host of the element's document, the element must be live and have a style node, and the call
/// must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_svg_publish_attribute_facts(host: &DocumentHost, element: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    publish_attribute_facts(&mut main_thread, host, element);
}

/// Republishes what the attributes of the SVG element `element` parse to, see rust_svg_publish_attribute_facts().
pub(crate) fn republish_attribute_facts(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // NB: An element that has not been named by the style tree yet publishes when it is: its style node is what the
    //     publication is keyed by.
    if element.style_node_id().is_some()
        && let Some(host) = element.document_core().style_engine_host()
    {
        publish_attribute_facts(main_thread, host, element);
    }
}

/// See rust_svg_publish_attribute_facts().
pub(crate) fn publish_attribute_facts(main_thread: &mut MainThread<'_>, host: &DocumentHost, element: NodeRef) {
    let mut facts = SvgAttributeFacts::default();
    write_viewport_facts(main_thread, element, &mut facts);
    let class_id = element.class_id();
    facts.is_graphics_element = class_id.is_a(NodeClassId::SVGGraphicsElement);
    facts.is_use_element = class_id.is_a(NodeClassId::SVGUseElement);
    facts.is_text_element = class_id.is_a(NodeClassId::SVGTextElement);
    write_pattern_facts(main_thread, element, &mut facts);
    write_text_facts(main_thread, host, element, &mut facts);
    crate::svg::style_references::write_style_reference_facts(main_thread, host, element, &mut facts);
    let node = element.read(main_thread);
    let style_node = node
        .core()
        .style_node_id()
        .expect("a published SVG element has a style node");
    let element = node.as_element().expect("an SVG element is an element");
    write_geometry_facts(element, &mut facts);
    write_resource_facts(element, &mut facts);
    write_view_box_facts(element, &mut facts);
    set_svg_attribute_facts(host, style_node, facts, shape_points(element), text_positions(element));
}
