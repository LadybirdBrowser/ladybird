/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGFEGaussianBlurElement that are implemented in Rust,
//! https://drafts.csswg.org/filter-effects-1/#InterfaceSVGFEGaussianBlurElement

use std::fmt::Write;
use std::sync::LazyLock;

use ak::{Utf16FlyString, Utf16String};
use libweb_rust::dom::attributes::element_set_attribute_value;

use crate::ak_format::{AsciiBuffer, write_ak_formatted};
use crate::bindings::dom_node::DomNode;
use crate::bindings::{CallContext, WebIdlResult};

/// Sets the stdDeviation attribute of the element to the two numbers, as the setStdDeviation() methods of
/// feGaussianBlur and feDropShadow do.
pub(crate) fn set_std_deviation_attribute(element: &DomNode, std_deviation_x: f32, std_deviation_y: f32) {
    static STD_DEVIATION: LazyLock<Utf16FlyString> = LazyLock::new(|| Utf16FlyString::from_utf8("stdDeviation"));
    // NB: A float is written in at most 22 characters, as in "-123456790000000000000".
    let mut value = AsciiBuffer::<48>::new();
    write_ak_formatted(&mut value, std_deviation_x).expect("a float fits in the buffer");
    value.write_char(' ').expect("a space fits in the buffer");
    write_ak_formatted(&mut value, std_deviation_y).expect("a float fits in the buffer");
    // SAFETY: The node is a live element, and the bindings run on the main thread.
    unsafe {
        element_set_attribute_value(
            element.cell(),
            &STD_DEVIATION,
            Utf16String::from_ascii(value.as_bytes()),
        );
    }
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfegaussianblurelement-setstddeviation
pub(crate) fn set_std_deviation(
    this: &DomNode,
    _: &mut CallContext,
    std_deviation_x: f32,
    std_deviation_y: f32,
) -> WebIdlResult<()> {
    // Sets the values for attribute stdDeviation.
    //
    // stdDeviationX
    //     The X component of attribute stdDeviation.
    //
    // stdDeviationY
    //     The Y component of attribute stdDeviation.
    set_std_deviation_attribute(this, std_deviation_x, std_deviation_y);
    Ok(())
}
