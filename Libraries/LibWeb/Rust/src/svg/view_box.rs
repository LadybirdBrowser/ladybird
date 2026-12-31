/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The ‘viewBox’ and ‘preserveAspectRatio’ attributes of the elements that fit their content into a viewport, which
//! layout maps their user space by.
//! https://svgwg.org/svg2-draft/coords.html#ViewBoxAttribute
//! https://svgwg.org/svg2-draft/coords.html#PreserveAspectRatioAttribute

use crate::dom::element::Element;
use crate::dom::node::{Node, NodeCell};
use crate::dom::node_class::NodeClassId;
use crate::html::presentational_hints::attribute_in_no_namespace;
use crate::layout::svg_formatting_context::{FfiSvgViewBox, SvgAttributeFacts};
use crate::svg::attribute_parser::{parse_svg_preserve_aspect_ratio, parse_svg_view_box};

crate::stage::main_thread_ffi_entries!(without_host);

/// The alignment of the initial value of ‘preserveAspectRatio’, xMidYMid, as the attribute parser numbers it.
pub(crate) const ALIGN_X_MID_Y_MID: u8 = 5;
/// The alignment none, as the attribute parser numbers it.
const ALIGN_NONE: u8 = 0;
/// The meet-or-slice value meet, as the attribute parser numbers it.
pub(crate) const MEET: u8 = 0;

/// The value of the ‘viewBox’ attribute of `element`, where it is present and valid.
pub(crate) fn view_box_attribute(element: Element<'_>) -> Option<FfiSvgViewBox> {
    parse_svg_view_box(attribute_in_no_namespace(element, ak::fly_string_raw!("viewBox"))?.units()).map(view_box_from)
}

/// The view box with the numbers of a ‘viewBox’, as the attribute parser gives them.
pub(crate) fn view_box_from([min_x, min_y, width, height]: [f64; 4]) -> FfiSvgViewBox {
    FfiSvgViewBox {
        min_x,
        min_y,
        width,
        height,
    }
}

/// The alignment and meet-or-slice value of the ‘preserveAspectRatio’ attribute of `element`, where it is present and
/// valid.
pub(crate) fn specified_preserve_aspect_ratio(element: Element<'_>) -> Option<(u8, u8)> {
    attribute_in_no_namespace(element, ak::fly_string_raw!("preserveAspectRatio"))
        .and_then(|value| parse_svg_preserve_aspect_ratio(value.units()))
}

/// The alignment and meet-or-slice value of the ‘preserveAspectRatio’ attribute of `element`, or those of its initial
/// value, "xMidYMid meet", where it is not present or invalid.
fn preserve_aspect_ratio_attribute(element: Element<'_>) -> (u8, u8) {
    specified_preserve_aspect_ratio(element).unwrap_or((ALIGN_X_MID_Y_MID, MEET))
}

/// Writes whether `element` fits its content into a viewport, the view box it does so by and its
/// ‘preserveAspectRatio’ into `facts`.
pub(crate) fn write_view_box_facts(element: Element<'_>, facts: &mut SvgAttributeFacts) {
    let class_id = element.node().class_id();
    // NB: Of the elements that include SVGFitToViewBox, layout fits the content of these into a viewport.
    facts.is_fit_to_view_box = matches!(
        class_id,
        NodeClassId::SVGSVGElement
            | NodeClassId::SVGSymbolElement
            | NodeClassId::SVGViewElement
            | NodeClassId::SVGPatternElement
            | NodeClassId::SVGMarkerElement
    );
    (
        facts.preserve_aspect_ratio_align,
        facts.preserve_aspect_ratio_meet_or_slice,
    ) = if facts.is_fit_to_view_box {
        preserve_aspect_ratio_attribute(element)
    } else if matches!(class_id, NodeClassId::SVGMaskElement | NodeClassId::SVGClipPathElement) {
        (ALIGN_NONE, MEET)
    } else {
        (ALIGN_X_MID_Y_MID, MEET)
    };
    // NB: The active view box of an <svg> also follows its active SVG view, which the element publishes itself.
    if facts.is_fit_to_view_box
        && class_id != NodeClassId::SVGSVGElement
        && let Some(view_box) = view_box_attribute(element)
    {
        let facts = facts.rarer_mut();
        facts.has_active_view_box = true;
        facts.active_view_box = view_box;
    }
}

/// The alignment and meet-or-slice value of the ‘preserveAspectRatio’ attribute of `element`, as the attribute parser
/// numbers them.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
pub(crate) unsafe fn preserve_aspect_ratio_of(element: &NodeCell) -> (u8, u8) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let node = unsafe { Node::from_cell(element, &main_thread) };
    preserve_aspect_ratio_attribute(
        node.as_element()
            .expect("preserveAspectRatio is an attribute of an element"),
    )
}
