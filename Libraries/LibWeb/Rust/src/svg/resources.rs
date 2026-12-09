/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The areas and coordinate systems that the attributes of the SVG `<mask>` and `<clipPath>` elements give them, which
//! layout sizes masks and clip paths by.
//! https://drafts.csswg.org/css-masking/

use crate::dom::element::Element;
use crate::dom::node::{Node, NodeCell};
use crate::dom::node_class::NodeClassId;
use crate::html::presentational_hints::attribute_in_no_namespace;
use crate::layout::svg_formatting_context::FfiSvgAttributeFacts;
use crate::svg::attribute_parser::parse_svg_units;
use crate::svg::paint_servers::{number_percentage_attribute, percentage};

crate::stage::main_thread_ffi_entries!(without_host);

/// The value of objectBoundingBox in a units attribute, as the attribute facts number it.
const UNITS_OBJECT_BOUNDING_BOX: u8 = 0;
/// The value of userSpaceOnUse in a units attribute, as the attribute facts number it.
const UNITS_USER_SPACE_ON_USE: u8 = 1;

/// The value of the units attribute of `element` in no namespace whose local name is `name`, or `initial` where it is
/// not present or invalid.
fn units_attribute(element: Element<'_>, name: &str, initial: u8) -> u8 {
    attribute_in_no_namespace(element, name)
        .and_then(|value| parse_svg_units(value.units()))
        .unwrap_or(initial)
}

// https://drafts.csswg.org/css-masking/#element-attrdef-mask-maskcontentunits
fn mask_content_units(element: Element<'_>) -> u8 {
    // If attribute maskContentUnits is not specified, then the effect is as if a value of userSpaceOnUse were specified.
    units_attribute(element, "maskContentUnits", UNITS_USER_SPACE_ON_USE)
}

// https://drafts.csswg.org/css-masking/#element-attrdef-mask-maskunits
fn mask_units(element: Element<'_>) -> u8 {
    // If attribute maskUnits is not specified, then the effect is as if a value of objectBoundingBox were specified.
    units_attribute(element, "maskUnits", UNITS_OBJECT_BOUNDING_BOX)
}

// https://drafts.csswg.org/css-masking/#element-attrdef-clippath-clippathunits
fn clip_path_units(element: Element<'_>) -> u8 {
    // If attribute clipPathUnits is not specified, then the effect is as if a value of userSpaceOnUse were specified.
    units_attribute(element, "clipPathUnits", UNITS_USER_SPACE_ON_USE)
}

/// Writes the coordinate systems of a `<mask>` or `<clipPath>` `element`, and the area of a `<mask>`, into `facts`.
pub(crate) fn write_resource_facts(element: Element<'_>, facts: &mut FfiSvgAttributeFacts) {
    match element.node().class_id() {
        NodeClassId::SVGMaskElement => {
            facts.content_units = mask_content_units(element);
            facts.mask_units = mask_units(element);
            // https://drafts.csswg.org/css-masking/#element-attrdef-mask-x
            // The x-axis coordinate of one corner of the rectangle for the largest possible offscreen buffer. If the
            // attribute is not specified but at least one of the attributes y, width or height are specified, the
            // effect is as if a value of '-10%' were specified.
            // AD-HOC: We use the '-10%' default also when none of x, y, width and height are specified; that gives the
            //         masking area from SVG 1.1, and matches the behavior of other engines. So do the defaults below.
            facts.mask_x = number_percentage_attribute(element, "x").unwrap_or(percentage(-10.0));
            // https://drafts.csswg.org/css-masking/#element-attrdef-mask-y
            // The y-axis coordinate of one corner of the rectangle for the largest possible offscreen buffer. If the
            // attribute is not specified but at least one of the attributes x, width or height are specified, the
            // effect is as if a value of '-10%' were specified.
            facts.mask_y = number_percentage_attribute(element, "y").unwrap_or(percentage(-10.0));
            // https://drafts.csswg.org/css-masking/#element-attrdef-mask-width
            // The width of the largest possible offscreen buffer. A negative value or a value of zero disables
            // rendering of the element. If the attribute is not specified but at least one of the attributes x, y or
            // height are specified, the effect is as if a value of '120%' were specified.
            facts.mask_width = number_percentage_attribute(element, "width").unwrap_or(percentage(120.0));
            // https://drafts.csswg.org/css-masking/#element-attrdef-mask-height
            // The height of the largest possible offscreen buffer. A negative value or a value of zero disables
            // rendering of the element. If the attribute is not specified but at least one of the attributes x, y or
            // width are specified, the effect is as if a value of '120%' were specified.
            facts.mask_height = number_percentage_attribute(element, "height").unwrap_or(percentage(120.0));
        }
        NodeClassId::SVGClipPathElement => facts.content_units = clip_path_units(element),
        _ => {}
    }
}

/// Whether the `<mask>` or `<clipPath>` `element` lays its area and its content out in the user space of the element
/// that references it, rather than relative to that element's bounding box.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_svg_resource_is_in_user_space(element: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let node = unsafe { Node::from_cell(element, &main_thread) };
    let element = node.as_element().expect("a resource is an element");
    match node.class_id() {
        NodeClassId::SVGMaskElement => {
            mask_units(element) == UNITS_USER_SPACE_ON_USE && mask_content_units(element) == UNITS_USER_SPACE_ON_USE
        }
        NodeClassId::SVGClipPathElement => clip_path_units(element) == UNITS_USER_SPACE_ON_USE,
        _ => false,
    }
}
