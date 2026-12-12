/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The legacy factory function of HTMLAudioElement, which the Rust bindings of the interface run,
//! https://html.spec.whatwg.org/multipage/media.html#htmlaudioelement

use ak::Utf16String;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::{
    DomNode, LegacyFactoryFunctionElement, create_element_for_legacy_factory_function,
    current_global_object_associated_document, set_an_attribute_value,
};
use crate::bindings::world::BrandedCallContext;

/// https://html.spec.whatwg.org/multipage/media.html#dom-audio
pub(crate) fn audio(cx: &BrandedCallContext<'_>, src: Option<Utf16String>) -> WebIdlResult<DomNode> {
    // 1. Let document be the current global object's associated Document.
    let document = current_global_object_associated_document(cx);

    // 2. Let audio be the result of creating an element given document, "audio", and the HTML namespace.
    let audio = create_element_for_legacy_factory_function(document, LegacyFactoryFunctionElement::Audio);

    // 3. Set an attribute value for audio using "preload" and "auto".
    set_an_attribute_value(audio, cx, "preload", Utf16String::from_utf8("auto"));

    // 4. If src is given, then set an attribute value for audio using "src" and src. (This will cause the user agent
    //    to invoke the object's resource selection algorithm before returning.)
    if let Some(src) = src {
        set_an_attribute_value(audio, cx, "src", src);
    }

    // 5. Return audio.
    Ok(audio)
}
