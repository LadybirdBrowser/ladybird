/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The areas and coordinate systems of SVG masks, clip paths and markers.
//! https://drafts.csswg.org/css-masking/

use crate::css::parser::value_parser::parse_svg_presentation_attribute_as_css_type;
use crate::css::style_value::StyleValueData;
use crate::css::table_group_builder::transform_angle_radians;
use crate::css::value_codes::VALUE_TYPE_ANGLE;
use crate::dom::element::Element;
use crate::dom::node::Node;
use crate::dom::node_class::NodeClassId;
use crate::dom::strings::units_equal_ascii;
use crate::html::microsyntaxes::code_units;
use crate::html::presentational_hints::attribute_in_no_namespace;
use crate::layout::svg_formatting_context::{
    FfiSvgLengthValue, SVG_LENGTH_KIND_NUMBER, SvgAttributeFacts, SvgMarkerOrientation, SvgMarkerUnits,
};
use crate::svg::attribute_parser::parse_svg_units;
use crate::svg::paint_servers::{number_percentage_attribute, percentage};
use crate::svg::text::parse_length;

/// The value of objectBoundingBox in a units attribute, as the attribute facts number it.
const UNITS_OBJECT_BOUNDING_BOX: u8 = 0;
/// The value of userSpaceOnUse in a units attribute, as the attribute facts number it.
const UNITS_USER_SPACE_ON_USE: u8 = 1;

/// The value of the units attribute of `element` in no namespace whose local name is `name`, or `initial` where it is
/// not present or invalid.
fn units_attribute(element: Element<'_>, name: usize, initial: u8) -> u8 {
    attribute_in_no_namespace(element, name)
        .and_then(|value| parse_svg_units(value.units()))
        .unwrap_or(initial)
}

// https://drafts.csswg.org/css-masking/#element-attrdef-mask-maskcontentunits
fn mask_content_units(element: Element<'_>) -> u8 {
    // If attribute maskContentUnits is not specified, then the effect is as if a value of userSpaceOnUse were specified.
    units_attribute(
        element,
        ak::fly_string_raw!("maskContentUnits"),
        UNITS_USER_SPACE_ON_USE,
    )
}

// https://drafts.csswg.org/css-masking/#element-attrdef-mask-maskunits
fn mask_units(element: Element<'_>) -> u8 {
    // If attribute maskUnits is not specified, then the effect is as if a value of objectBoundingBox were specified.
    units_attribute(element, ak::fly_string_raw!("maskUnits"), UNITS_OBJECT_BOUNDING_BOX)
}

// https://drafts.csswg.org/css-masking/#element-attrdef-clippath-clippathunits
fn clip_path_units(element: Element<'_>) -> u8 {
    // If attribute clipPathUnits is not specified, then the effect is as if a value of userSpaceOnUse were specified.
    units_attribute(element, ak::fly_string_raw!("clipPathUnits"), UNITS_USER_SPACE_ON_USE)
}

fn marker_length(element: Element<'_>, name: usize, initial: f64) -> FfiSvgLengthValue {
    let is_dimension = matches!(
        name,
        ak::fly_string_raw!("markerWidth") | ak::fly_string_raw!("markerHeight")
    );
    attribute_in_no_namespace(element, name)
        .and_then(|value| parse_length(&code_units(value.units())))
        // https://w3c.github.io/svgwg/svg2-draft/painting.html#MarkerWidthAttribute
        // A negative value is out of range, so the attribute is treated as its initial value.
        .filter(|length| !is_dimension || length.value >= 0.0)
        .unwrap_or(FfiSvgLengthValue {
            value: initial,
            kind: SVG_LENGTH_KIND_NUMBER,
            unit: 0,
        })
}

// https://svgwg.org/svg2-draft/painting.html#OrientAttribute
fn marker_orientation(element: Element<'_>) -> SvgMarkerOrientation {
    let Some(value) = attribute_in_no_namespace(element, ak::fly_string_raw!("orient")) else {
        return SvgMarkerOrientation::default();
    };
    if units_equal_ascii(value.units(), "auto") {
        return SvgMarkerOrientation::Auto;
    }
    if units_equal_ascii(value.units(), "auto-start-reverse") {
        return SvgMarkerOrientation::AutoStartReverse;
    }
    let value = code_units(value.units());
    match parse_svg_presentation_attribute_as_css_type(&[VALUE_TYPE_ANGLE], &value).as_deref() {
        Some(angle @ StyleValueData::Angle { .. }) => SvgMarkerOrientation::Angle {
            radians: transform_angle_radians(angle) as f32,
        },
        _ => SvgMarkerOrientation::default(),
    }
}

/// Writes the area and coordinate system of an SVG resource into the element's attribute facts.
pub(crate) fn write_resource_facts(element: Element<'_>, facts: &mut SvgAttributeFacts) {
    match element.node().class_id() {
        NodeClassId::SVGMaskElement => {
            facts.content_units = mask_content_units(element);
            facts.rarer_mut().mask_units = mask_units(element);
            // https://drafts.csswg.org/css-masking/#element-attrdef-mask-x
            // The x-axis coordinate of one corner of the rectangle for the largest possible offscreen buffer. If the
            // attribute is not specified but at least one of the attributes y, width or height are specified, the
            // effect is as if a value of '-10%' were specified.
            // AD-HOC: We use the '-10%' default also when none of x, y, width and height are specified; that gives the
            //         masking area from SVG 1.1, and matches the behavior of other engines. So do the defaults below.
            facts.rarer_mut().mask_x =
                number_percentage_attribute(element, ak::fly_string_raw!("x")).unwrap_or(percentage(-10.0));
            // https://drafts.csswg.org/css-masking/#element-attrdef-mask-y
            // The y-axis coordinate of one corner of the rectangle for the largest possible offscreen buffer. If the
            // attribute is not specified but at least one of the attributes x, width or height are specified, the
            // effect is as if a value of '-10%' were specified.
            facts.rarer_mut().mask_y =
                number_percentage_attribute(element, ak::fly_string_raw!("y")).unwrap_or(percentage(-10.0));
            // https://drafts.csswg.org/css-masking/#element-attrdef-mask-width
            // The width of the largest possible offscreen buffer. A negative value or a value of zero disables
            // rendering of the element. If the attribute is not specified but at least one of the attributes x, y or
            // height are specified, the effect is as if a value of '120%' were specified.
            facts.rarer_mut().mask_width =
                number_percentage_attribute(element, ak::fly_string_raw!("width")).unwrap_or(percentage(120.0));
            // https://drafts.csswg.org/css-masking/#element-attrdef-mask-height
            // The height of the largest possible offscreen buffer. A negative value or a value of zero disables
            // rendering of the element. If the attribute is not specified but at least one of the attributes x, y or
            // width are specified, the effect is as if a value of '120%' were specified.
            facts.rarer_mut().mask_height =
                number_percentage_attribute(element, ak::fly_string_raw!("height")).unwrap_or(percentage(120.0));
        }
        NodeClassId::SVGMarkerElement => {
            // https://svgwg.org/svg2-draft/painting.html#MarkerElement
            facts.rarer_mut().marker.width = marker_length(element, ak::fly_string_raw!("markerWidth"), 3.0);
            facts.rarer_mut().marker.height = marker_length(element, ak::fly_string_raw!("markerHeight"), 3.0);
            facts.rarer_mut().marker.ref_x = marker_length(element, ak::fly_string_raw!("refX"), 0.0);
            facts.rarer_mut().marker.ref_y = marker_length(element, ak::fly_string_raw!("refY"), 0.0);
            facts.rarer_mut().marker.orientation = marker_orientation(element);
            facts.rarer_mut().marker.units = if attribute_in_no_namespace(element, ak::fly_string_raw!("markerUnits"))
                .is_some_and(|value| units_equal_ascii(value.units(), "userSpaceOnUse"))
            {
                SvgMarkerUnits::UserSpaceOnUse
            } else {
                SvgMarkerUnits::StrokeWidth
            };
        }
        NodeClassId::SVGClipPathElement => facts.content_units = clip_path_units(element),
        _ => {}
    }
}

/// Whether the `<mask>` or `<clipPath>` `node` lays its area and its content out in the user space of the element that
/// references it, rather than relative to that element's bounding box.
pub(crate) fn resource_is_in_user_space(node: Node<'_>) -> bool {
    let Some(element) = node.as_element() else {
        return false;
    };
    match node.class_id() {
        NodeClassId::SVGMaskElement => {
            mask_units(element) == UNITS_USER_SPACE_ON_USE && mask_content_units(element) == UNITS_USER_SPACE_ON_USE
        }
        NodeClassId::SVGClipPathElement => clip_path_units(element) == UNITS_USER_SPACE_ON_USE,
        _ => false,
    }
}
