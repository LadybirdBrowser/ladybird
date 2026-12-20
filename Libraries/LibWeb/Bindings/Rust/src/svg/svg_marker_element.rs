/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGMarkerElement that are implemented in Rust, https://svgwg.org/svg2-draft/painting.html#InterfaceSVGMarkerElement

use ak::Utf16String;
use libweb_rust::dom::attributes::element_set_attribute_value;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::svg::svg_angle::SVGAngle;
use crate::svg::svg_animated_angle::SVGAnimatedAngle;
use crate::svg::svg_animated_enumeration::{Keyword, SVGAnimatedEnumeration};
use crate::svg::svg_animated_length::SVGAnimatedLength;
use crate::svg::svg_length::{Directionality, LengthValue};

pub(crate) use crate::svg::svg_fit_to_view_box::{preserve_aspect_ratio, view_box};

/// https://svgwg.org/svg2-draft/painting.html#__svg__SVGMarkerElement__SVG_MARKERUNITS_STROKEWIDTH
const SVG_MARKERUNITS_STROKEWIDTH: u16 = 2;

/// The values of the markerUnits attribute, https://svgwg.org/svg2-draft/painting.html#MarkerUnitsAttribute
static MARKER_UNITS_KEYWORDS: [Keyword; 2] = [
    Keyword::new("userSpaceOnUse", 1),
    Keyword::new("strokeWidth", SVG_MARKERUNITS_STROKEWIDTH),
];

/// The keywords of the orient attribute, https://svgwg.org/svg2-draft/painting.html#OrientAttribute
static ORIENT_KEYWORDS: [Keyword; 2] = [Keyword::new("auto", 1), Keyword::new("auto-start-reverse", 3)];

/// Sets the orient attribute of the marker element to the value.
fn set_orient(element: &DomNode, value: Utf16String) {
    // SAFETY: The node is a live element, and the bindings run on the main thread.
    unsafe { element_set_attribute_value(element.cell(), &ak::fly_string!("orient"), value) };
}

/// https://svgwg.org/svg2-draft/painting.html#__svg__SVGMarkerElement__setOrientToAuto
pub(crate) fn set_orient_to_auto(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // When setOrientToAuto() is called, the ‘orient’ attribute is simply set to 'auto'.
    set_orient(this, Utf16String::from_ascii(b"auto"));
    Ok(())
}

/// https://svgwg.org/svg2-draft/painting.html#__svg__SVGMarkerElement__setOrientToAngle
pub(crate) fn set_orient_to_angle(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    angle: Ref<SVGAngle>,
) -> WebIdlResult<()> {
    // When setOrientToAngle(angle) is called, the ‘orient’ attribute is reserialized using angle as the value.
    let value = angle.value_as_string(cx)?;
    set_orient(this, value);
    Ok(())
}

/// https://svgwg.org/svg2-draft/painting.html#__svg__SVGMarkerElement__refX
pub(crate) fn ref_x(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "refX",
        Directionality::Horizontal,
        LengthValue::Number(0.0),
    ))
}

/// https://svgwg.org/svg2-draft/painting.html#__svg__SVGMarkerElement__refY
pub(crate) fn ref_y(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "refY",
        Directionality::Vertical,
        LengthValue::Number(0.0),
    ))
}

/// https://svgwg.org/svg2-draft/painting.html#__svg__SVGMarkerElement__markerUnits
pub(crate) fn marker_units(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedEnumeration>> {
    Ok(SVGAnimatedEnumeration::reflect(
        this,
        "markerUnits",
        &MARKER_UNITS_KEYWORDS,
        SVG_MARKERUNITS_STROKEWIDTH,
    ))
}

/// https://svgwg.org/svg2-draft/painting.html#__svg__SVGMarkerElement__markerWidth
pub(crate) fn marker_width(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "markerWidth",
        Directionality::Horizontal,
        LengthValue::Number(3.0),
    ))
}

/// https://svgwg.org/svg2-draft/painting.html#__svg__SVGMarkerElement__markerHeight
pub(crate) fn marker_height(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "markerHeight",
        Directionality::Vertical,
        LengthValue::Number(3.0),
    ))
}

/// https://svgwg.org/svg2-draft/painting.html#__svg__SVGMarkerElement__orientType
pub(crate) fn orient_type(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedEnumeration>> {
    // The numeric type values for ‘orient’ are as follows:
    // auto: SVG_MARKER_ORIENT_AUTO
    // auto-start-reverse: SVG_MARKER_ORIENT_AUTO_START_REVERSE
    // <angle> | <number>: SVG_MARKER_ORIENT_ANGLE
    Ok(SVGAnimatedEnumeration::reflect_orient_type(this, &ORIENT_KEYWORDS))
}

/// https://svgwg.org/svg2-draft/painting.html#__svg__SVGMarkerElement__orientAngle
pub(crate) fn orient_angle(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedAngle>> {
    Ok(SVGAnimatedAngle::reflect_orient(this))
}
