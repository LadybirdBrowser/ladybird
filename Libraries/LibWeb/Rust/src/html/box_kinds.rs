/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The principal boxes of the HTML elements whose classes work them out in Rust, see dom/element_steps.rs.

use crate::css::style::bridge::ElementBoxKind;
use crate::dom::element::Element;
use crate::dom::node_class::NodeClassId;
use crate::dom::strings::units_equal_ascii;

/// The box of an HTML element of a class that has no box of its own.
pub(crate) fn html_element(element: Element<'_>) -> ElementBoxKind {
    // https://html.spec.whatwg.org/multipage/text-level-semantics.html#the-wbr-element
    // "The wbr element represents a line break opportunity."
    if units_equal_ascii(element.local_name().units(), "wbr") {
        return ElementBoxKind::WordBreakOpportunity;
    }
    ElementBoxKind::FromDisplay
}

// https://html.spec.whatwg.org/multipage/rendering.html#frames-and-framesets
pub(crate) fn frame(element: Element<'_>) -> ElementBoxKind {
    // The contents of a frame element that does not have a frameset parent are expected to be rendered as transparent
    // black; the user agent is expected to not render its content navigable in this case, and its content navigable is
    // expected to have a viewport with zero width and zero height.
    if element
        .node()
        .parent()
        .is_some_and(|parent| parent.class_id().is_a(NodeClassId::HTMLFrameSetElement))
    {
        return ElementBoxKind::Frame;
    }
    ElementBoxKind::FromDisplay
}
