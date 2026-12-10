/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGElement that are implemented in Rust, https://svgwg.org/svg2-draft/types.html#InterfaceSVGElement

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::html::html_or_svg_or_math_ml_element::{HTMLOrSVGObject, html_or_svg_element_object};
pub(crate) use crate::html::html_or_svg_or_math_ml_element::{
    attribute_style_map, blur, dataset, focus, nonce, set_nonce, set_tab_index, style, tab_index,
};
use crate::svg::svg_animated_string::SVGAnimatedString;

/// https://svgwg.org/svg2-draft/types.html#__svg__SVGElement__className
pub(crate) fn class_name(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedString>> {
    // The className IDL attribute reflects the ‘class’ attribute.
    Ok(SVGAnimatedString::reflect(this, "class", false))
}

/// https://svgwg.org/svg2-draft/types.html#__svg__SVGElement__ownerSVGElement
pub(crate) fn owner_svg_element(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: LibWeb returns null or a live element.
    Ok(unsafe { DomNode::from_ptr(html_or_svg_element_object(this, HTMLOrSVGObject::OwnerSVGElement)) })
}

/// https://svgwg.org/svg2-draft/types.html#__svg__SVGElement__viewportElement
pub(crate) fn viewport_element(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: LibWeb returns null or a live element.
    Ok(unsafe { DomNode::from_ptr(html_or_svg_element_object(this, HTMLOrSVGObject::ViewportElement)) })
}
