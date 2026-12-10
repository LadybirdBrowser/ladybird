/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SVGAnimatedBoolean, https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedBoolean

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::Trace;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::element::CppElement;
use crate::svg::reflection::reflected_object;

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedBoolean
#[derive(Trace)]
pub(crate) struct SVGAnimatedBoolean {
    element: CppElement,
    #[gc(untraced)]
    reflected_attribute: Utf16FlyString,
    initial_value: bool,
}

impl Wrappable for SVGAnimatedBoolean {}

impl SVGAnimatedBoolean {
    /// The SVGAnimatedBoolean of the reflecting IDL attribute of `this` that reflects `attribute`, whose initial value
    /// is `initial_value`.
    pub(crate) fn reflect(this: &DomNode, attribute: &'static str, initial_value: bool) -> Ref<Self> {
        reflected_object(this, attribute, 0, None, |vm, element, reflected_attribute| {
            allocate(vm, |_| Self {
                element,
                reflected_attribute,
                initial_value,
            })
        })
    }
}

impl SVGAnimatedBoolean {
    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAnimatedBoolean__baseVal
    fn base_or_anim_value(&self) -> bool {
        // 1. Let value be the value of the reflected attribute, or the empty string if it is not present.
        let value = self
            .element
            .get_attribute_ns(None, &self.reflected_attribute)
            .unwrap_or_default();

        // 2. If value is not "true" or "false", then set value to the reflected attribute's initial value.
        if value != "true" && value != "false" {
            return self.initial_value;
        }

        // 3. Return true if value is "true", and false otherwise.
        value == "true"
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAnimatedBoolean__baseVal
    pub(crate) fn base_val(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.base_or_anim_value())
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAnimatedBoolean__baseVal
    pub(crate) fn set_base_val(&self, _: &BrandedCallContext<'_>, value: bool) -> WebIdlResult<()> {
        // On setting baseVal, the reflected attribute is set to "true" if the value is true, and "false" otherwise.
        let value: &[u8] = if value { b"true" } else { b"false" };
        self.element
            .set_attribute_value(&self.reflected_attribute, Utf16String::from_ascii(value));
        Ok(())
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAnimatedBoolean__animVal
    pub(crate) fn anim_val(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.base_or_anim_value())
    }
}
