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
use crate::layout::svg_formatting_context::{FfiSvgAttributeFacts, FfiSvgViewBox};
use crate::svg::attribute_parser::{parse_svg_preserve_aspect_ratio, parse_svg_view_box};

crate::stage::main_thread_ffi_entries!(without_host);

/// The alignment of the initial value of ‘preserveAspectRatio’, xMidYMid, as the attribute parser numbers it.
const ALIGN_X_MID_Y_MID: u8 = 5;
/// The alignment none, as the attribute parser numbers it.
const ALIGN_NONE: u8 = 0;
/// The meet-or-slice value meet, as the attribute parser numbers it.
const MEET: u8 = 0;

/// The value of the ‘viewBox’ attribute of `element`, where it is present and valid.
pub(crate) fn view_box_attribute(element: Element<'_>) -> Option<FfiSvgViewBox> {
    let [min_x, min_y, width, height] = parse_svg_view_box(attribute_in_no_namespace(element, "viewBox")?.units())?;
    Some(FfiSvgViewBox {
        min_x,
        min_y,
        width,
        height,
    })
}

/// The alignment and meet-or-slice value of the ‘preserveAspectRatio’ attribute of `element`, or those of its initial
/// value, "xMidYMid meet", where it is not present or invalid.
fn preserve_aspect_ratio_attribute(element: Element<'_>) -> (u8, u8) {
    attribute_in_no_namespace(element, "preserveAspectRatio")
        .and_then(|value| parse_svg_preserve_aspect_ratio(value.units()))
        .unwrap_or((ALIGN_X_MID_Y_MID, MEET))
}

/// Writes whether `element` fits its content into a viewport, the view box it does so by and its
/// ‘preserveAspectRatio’ into `facts`.
pub(crate) fn write_view_box_facts(element: Element<'_>, facts: &mut FfiSvgAttributeFacts) {
    let class_id = element.node().class_id();
    // NB: Of the elements that include SVGFitToViewBox, layout fits the content of these into a viewport.
    facts.is_fit_to_view_box = matches!(
        class_id,
        NodeClassId::SVGSVGElement
            | NodeClassId::SVGSymbolElement
            | NodeClassId::SVGViewElement
            | NodeClassId::SVGPatternElement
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
    if facts.is_fit_to_view_box && class_id != NodeClassId::SVGSVGElement {
        let view_box = view_box_attribute(element);
        facts.has_active_view_box = view_box.is_some();
        facts.active_view_box = view_box.unwrap_or_default();
    }
}

/// Writes the value of the ‘viewBox’ attribute of `element` into `view_box`, and returns whether it is present and
/// valid.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_svg_view_box(element: &NodeCell, view_box: &mut FfiSvgViewBox) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let node = unsafe { Node::from_cell(element, &main_thread) };
    let Some(parsed) = view_box_attribute(node.as_element().expect("a view box is an attribute of an element")) else {
        return false;
    };
    *view_box = parsed;
    true
}

/// Writes the alignment and meet-or-slice value of the ‘preserveAspectRatio’ attribute of `element` into `align` and
/// `meet_or_slice`, as the attribute parser numbers them.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_svg_preserve_aspect_ratio(element: &NodeCell, align: &mut u8, meet_or_slice: &mut u8) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let node = unsafe { Node::from_cell(element, &main_thread) };
    (*align, *meet_or_slice) = preserve_aspect_ratio_attribute(
        node.as_element()
            .expect("preserveAspectRatio is an attribute of an element"),
    );
}
