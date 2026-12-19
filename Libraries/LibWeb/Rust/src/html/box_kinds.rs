/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The principal boxes of the HTML elements whose classes work them out in Rust, see dom/element_steps.rs.

use crate::css::style::bridge::ElementBoxKind;
use crate::dom::element::Element;
use crate::dom::element_core::{
    INPUT_TYPE_STATE_BUTTON, INPUT_TYPE_STATE_CHECKBOX, INPUT_TYPE_STATE_COLOR, INPUT_TYPE_STATE_FILE_UPLOAD,
    INPUT_TYPE_STATE_HIDDEN, INPUT_TYPE_STATE_IMAGE_BUTTON, INPUT_TYPE_STATE_RADIO_BUTTON, INPUT_TYPE_STATE_RANGE,
    INPUT_TYPE_STATE_RESET_BUTTON, INPUT_TYPE_STATE_SUBMIT_BUTTON,
};
use crate::dom::node_class::NodeClassId;
use crate::html::input_shadow_tree;

/// The box of an HTML element of a class that has no box of its own.
pub(crate) fn html_element(element: Element<'_>) -> ElementBoxKind {
    // https://html.spec.whatwg.org/multipage/text-level-semantics.html#the-wbr-element
    // "The wbr element represents a line break opportunity."
    if element.local_name().raw_identity() == ak::fly_string_raw!("wbr") {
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

/// The box an input element asks for in its current type state.
pub(crate) fn input(element: Element<'_>) -> ElementBoxKind {
    match element.core().class_state() {
        INPUT_TYPE_STATE_HIDDEN => ElementBoxKind::NoBox,
        // The UA style gives image buttons appearance: none, but they still need an image box
        // to load the image unless the shadow tree shows the alternative text.
        INPUT_TYPE_STATE_IMAGE_BUTTON => {
            if input_shadow_tree::image_button_shows_alternative_text(element) {
                ElementBoxKind::FromDisplay
            } else {
                ElementBoxKind::Image
            }
        }
        INPUT_TYPE_STATE_SUBMIT_BUTTON | INPUT_TYPE_STATE_BUTTON | INPUT_TYPE_STATE_RESET_BUTTON => {
            ElementBoxKind::InputButton
        }
        INPUT_TYPE_STATE_CHECKBOX => ElementBoxKind::InputCheckBox,
        INPUT_TYPE_STATE_RADIO_BUTTON => ElementBoxKind::InputRadioButton,
        INPUT_TYPE_STATE_RANGE => ElementBoxKind::InputRange,
        INPUT_TYPE_STATE_COLOR | INPUT_TYPE_STATE_FILE_UPLOAD => ElementBoxKind::FromDisplay,
        _ => ElementBoxKind::InputText,
    }
}
