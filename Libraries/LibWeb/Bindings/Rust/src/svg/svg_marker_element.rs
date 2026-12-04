/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGMarkerElement that are implemented in Rust, https://svgwg.org/svg2-draft/painting.html#InterfaceSVGMarkerElement

use ak::{Utf16FlyString, Utf16String, utf16_short_string_raw};
use libweb_rust::dom::attributes::element_set_attribute_value;

use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::{CallContext, WebIdlResult};
use crate::svg::svg_angle::SVGAngle;

/// Sets the orient attribute of the marker element to the value.
fn set_orient(element: &DomNode, value: Utf16String) {
    // NB: "orient" is a short string, which is its own fly string.
    const ORIENT: usize = utf16_short_string_raw("orient").expect("orient is a short string");
    // SAFETY: A short string owns no allocation or reference count.
    let orient = unsafe { Utf16FlyString::from_raw_owned(ORIENT) };
    // SAFETY: The node is a live element, and the bindings run on the main thread.
    unsafe { element_set_attribute_value(element.cell(), &orient, value) };
}

/// https://svgwg.org/svg2-draft/painting.html#__svg__SVGMarkerElement__setOrientToAuto
pub(crate) fn set_orient_to_auto(this: &DomNode, _: &mut CallContext) -> WebIdlResult<()> {
    // When setOrientToAuto() is called, the ‘orient’ attribute is simply set to 'auto'.
    set_orient(this, Utf16String::from_ascii(b"auto"));
    Ok(())
}

/// https://svgwg.org/svg2-draft/painting.html#__svg__SVGMarkerElement__setOrientToAngle
pub(crate) fn set_orient_to_angle(this: &DomNode, cx: &mut CallContext, angle: Ref<SVGAngle>) -> WebIdlResult<()> {
    // When setOrientToAngle(angle) is called, the ‘orient’ attribute is reserialized using angle as the value.
    let value = angle.value_as_string(cx)?;
    set_orient(this, value);
    Ok(())
}
