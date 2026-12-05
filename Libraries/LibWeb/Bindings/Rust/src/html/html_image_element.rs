/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The legacy factory function of HTMLImageElement, which the Rust bindings of the interface run,
//! https://html.spec.whatwg.org/multipage/embedded-content.html#htmlimageelement

use ak::Utf16String;

use crate::bindings::dom_node::{
    DomNode, LegacyFactoryFunctionElement, create_element_for_legacy_factory_function,
    current_global_object_associated_document, set_an_attribute_value,
};
use crate::bindings::{CallContext, WebIdlResult};

/// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-image
pub(crate) fn image(cx: &mut CallContext, width: Option<u32>, height: Option<u32>) -> WebIdlResult<DomNode> {
    // 1. Let document be the current global object's associated Document.
    let document = current_global_object_associated_document(cx);

    // 2. Let img be the result of creating an element given document, "img", and the HTML namespace.
    let img = create_element_for_legacy_factory_function(document, LegacyFactoryFunctionElement::Image);

    // 3. If width is given, then set an attribute value for img using "width" and width.
    if let Some(width) = width {
        set_an_attribute_value(img, "width", Utf16String::from_utf8(&width.to_string()));
    }

    // 4. If height is given, then set an attribute value for img using "height" and height.
    if let Some(height) = height {
        set_an_attribute_value(img, "height", Utf16String::from_utf8(&height.to_string()));
    }

    // 5. Return img.
    Ok(img)
}
