/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SVGAnimatedString, https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedString

use core::ffi::c_void;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{Trace, Vm};

use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::{CallContext, WebIdlResult};
use crate::dom::element::CppElement;
use crate::svg::reflection::reflected_object;

const XLINK_NAMESPACE: &str = "http://www.w3.org/1999/xlink";

/// The deprecated attribute that an SVGAnimatedString additionally reflects: ‘xlink:href’, the only one there is.
#[derive(Clone)]
struct DeprecatedReflectedAttribute {
    local_name: Utf16FlyString,
    prefix: Utf16FlyString,
    namespace: Utf16FlyString,
}

impl DeprecatedReflectedAttribute {
    fn xlink_href() -> Self {
        Self {
            local_name: Utf16FlyString::from_utf8("href"),
            prefix: Utf16FlyString::from_utf8("xlink"),
            namespace: Utf16FlyString::from_utf8(XLINK_NAMESPACE),
        }
    }

    fn value(&self, element: &CppElement) -> Option<Utf16String> {
        element.get_attribute_ns(Some(&self.namespace), &self.local_name)
    }
}

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedString
#[derive(Trace)]
pub(crate) struct SVGAnimatedString {
    element: CppElement,
    #[gc(untraced)]
    reflected_attribute: Utf16FlyString,
    #[gc(untraced)]
    deprecated_reflected_attribute: Option<DeprecatedReflectedAttribute>,
}

impl Wrappable for SVGAnimatedString {}

impl SVGAnimatedString {
    /// The SVGAnimatedString of the reflecting IDL attribute of `this` that reflects `attribute`, which additionally
    /// reflects the deprecated ‘xlink:href’ attribute if `reflects_xlink_href` is true.
    pub(crate) fn reflect(this: &DomNode, attribute: &'static str, reflects_xlink_href: bool) -> Ref<Self> {
        reflected_object(this, attribute, 0, None, |vm, element, reflected_attribute| {
            allocate(vm, |_| Self {
                element,
                reflected_attribute,
                deprecated_reflected_attribute: reflects_xlink_href.then(DeprecatedReflectedAttribute::xlink_href),
            })
        })
    }
}

impl SVGAnimatedString {
    fn reflected_attribute_value(&self) -> Option<Utf16String> {
        self.element.get_attribute_ns(None, &self.reflected_attribute)
    }

    fn value(&self) -> Utf16String {
        // On getting baseVal or animVal, the following steps are run:
        // 1. If the reflected attribute is not present, then:
        let Some(value) = self.reflected_attribute_value() else {
            // 1. If the SVGAnimatedString object is defined to additionally reflect a second, deprecated attribute,
            //    and that attribute is present, then return its value.
            if let Some(value) = self
                .deprecated_reflected_attribute
                .as_ref()
                .and_then(|attribute| attribute.value(&self.element))
            {
                return value;
            }

            // 2. Otherwise, if the reflected attribute has an initial value, then return it.
            // NB: None of the attributes reflected this way has an initial value.

            // 3. Otherwise, return the empty string.
            return Utf16String::default();
        };

        // 2. Otherwise, the reflected attribute is present. Return its value.
        value
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAnimatedString__baseVal
    pub(crate) fn base_val(&self, _: &mut CallContext) -> WebIdlResult<Utf16String> {
        Ok(self.value())
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAnimatedString__baseVal
    pub(crate) fn set_base_val(&self, _: &mut CallContext, base_val: Utf16String) -> WebIdlResult<()> {
        // 1. If the reflected attribute is not present, the SVGAnimatedString object is defined to additionally
        //    reflect a second, deprecated attribute, and that deprecated attribute is present, then set that
        //    deprecated attribute to the specified value.
        if self.reflected_attribute_value().is_none()
            && let Some(attribute) = &self.deprecated_reflected_attribute
            && attribute.value(&self.element).is_some()
        {
            self.element.set_attribute_value_ns(
                &attribute.local_name,
                base_val,
                &attribute.prefix,
                &attribute.namespace,
            );
            return Ok(());
        }

        // 2. Otherwise, set the reflected attribute to the specified value.
        self.element.set_attribute_value(&self.reflected_attribute, base_val);
        Ok(())
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAnimatedString__animVal
    pub(crate) fn anim_val(&self, _: &mut CallContext) -> WebIdlResult<Utf16String> {
        Ok(self.value())
    }
}

/// A new SVGAnimatedString of the attribute of the element with the name, a raw AK::Utf16String that C++ hands over.
///
/// # Safety
///
/// `element` must be a live SVGElement.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_svg_animated_string_create(
    element: *mut c_void,
    reflected_attribute: Utf16String,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller passes a live element.
    let element = unsafe { CppElement::from_raw(element) };
    cell_into_abi(allocate(vm, |_| SVGAnimatedString {
        element,
        reflected_attribute: Utf16FlyString::from_utf16_string(&reflected_attribute),
        deprecated_reflected_attribute: None,
    }))
}
