/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SVGAnimatedBoolean, https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedBoolean

use core::ffi::c_void;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{Trace, Vm};

use crate::bindings::interface::{Wrappable, allocate, cell_into_abi};
use crate::bindings::{CallContext, WebIdlResult};
use crate::dom::element::CppElement;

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
    pub(crate) fn base_val(&self, _: &mut CallContext) -> WebIdlResult<bool> {
        Ok(self.base_or_anim_value())
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAnimatedBoolean__baseVal
    pub(crate) fn set_base_val(&self, _: &mut CallContext, value: bool) -> WebIdlResult<()> {
        // On setting baseVal, the reflected attribute is set to "true" if the value is true, and "false" otherwise.
        let value: &[u8] = if value { b"true" } else { b"false" };
        self.element
            .set_attribute_value(&self.reflected_attribute, Utf16String::from_ascii(value));
        Ok(())
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAnimatedBoolean__animVal
    pub(crate) fn anim_val(&self, _: &mut CallContext) -> WebIdlResult<bool> {
        Ok(self.base_or_anim_value())
    }
}

/// A new SVGAnimatedBoolean of the attribute of the element with the name, a raw AK::Utf16String that C++ hands over,
/// whose initial value is `initial_value`.
///
/// # Safety
///
/// `element` must be a live SVGElement.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_svg_animated_boolean_create(
    element: *mut c_void,
    reflected_attribute: Utf16String,
    initial_value: bool,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller passes a live element.
    let element = unsafe { CppElement::from_raw(element) };
    cell_into_abi(allocate(vm, |_| SVGAnimatedBoolean {
        element,
        reflected_attribute: Utf16FlyString::from_utf16_string(&reflected_attribute),
        initial_value,
    }))
}
