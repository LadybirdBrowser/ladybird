/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SVGAnimatedLength, https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedLength

use core::ffi::c_void;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{Trace, Vm};

use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::{CallContext, WebIdlResult};
use crate::dom::element::CppElement;
use crate::svg::reflection::reflected_object;
use crate::svg::svg_length::{Directionality, LengthKind, LengthValue, SVGLength};

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedLength
#[derive(Trace)]
pub(crate) struct SVGAnimatedLength {
    base_val: Ref<SVGLength>,
    anim_val: Ref<SVGLength>,
}

impl Wrappable for SVGAnimatedLength {}

/// A new SVGAnimatedLength that reflects `reflected_attribute` of `element`, whose value is `default_value` where the
/// attribute is not present or invalid.
fn create(
    vm: &Vm,
    element: CppElement,
    reflected_attribute: Utf16FlyString,
    directionality: Directionality,
    default_value: LengthValue,
) -> Ref<SVGAnimatedLength> {
    let base_val = SVGLength::create_reflected_attribute(
        vm,
        element.clone(),
        reflected_attribute.clone(),
        directionality,
        default_value,
        false,
    );
    // AD-HOC: The spec says this should reflect the base value of the attribute but other browsers reflect the SMIL
    //         animated value instead.
    // NB: The object referenced by animVal will always be distinct from the one referenced by baseVal, even when the
    //     attribute is not animated, and SVGLength objects reflected through the animVal IDL attribute are always
    //     read only.
    let anim_val =
        SVGLength::create_reflected_attribute(vm, element, reflected_attribute, directionality, default_value, true);
    allocate(vm, |_| SVGAnimatedLength { base_val, anim_val })
}

impl SVGAnimatedLength {
    /// The SVGAnimatedLength of the reflecting IDL attribute of `this` that reflects `attribute`, whose value is
    /// `default_value` where the attribute is not present or invalid.
    pub(crate) fn reflect(
        this: &DomNode,
        attribute: &'static str,
        directionality: Directionality,
        default_value: LengthValue,
    ) -> Ref<Self> {
        reflected_object(this, attribute, 0, None, |vm, element, reflected_attribute| {
            create(vm, element, reflected_attribute, directionality, default_value)
        })
    }
}

impl SVGAnimatedLength {
    pub(crate) fn base_val(&self, _: &mut CallContext) -> WebIdlResult<Ref<SVGLength>> {
        Ok(self.base_val)
    }

    pub(crate) fn anim_val(&self, _: &mut CallContext) -> WebIdlResult<Ref<SVGLength>> {
        Ok(self.anim_val)
    }
}

/// A new SVGAnimatedLength that reflects the attribute of the element with the name, a raw AK::Utf16String that C++
/// hands over, whose value is the default value where the attribute is not present or invalid.
///
/// # Safety
///
/// `element` must be a live SVGElement.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_svg_animated_length_create(
    element: *mut c_void,
    reflected_attribute: Utf16String,
    directionality: Directionality,
    default_kind: LengthKind,
    default_unit: u8,
    default_value: f64,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller passes a live element.
    let element = unsafe { CppElement::from_raw(element) };
    let reflected_attribute = Utf16FlyString::from_utf16_string(&reflected_attribute);
    let default_value = LengthValue::new(default_kind, default_unit, default_value);
    cell_into_abi(create(vm, element, reflected_attribute, directionality, default_value))
}

/// Stores the value that the value member of the baseVal of the SVGAnimatedLength returns, unless it throws.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_svg_animated_length_base_val_value(
    animated_length: &InterfaceCell,
    out_value: &mut f32,
) -> bool {
    match animated_length
        .implementation::<SVGAnimatedLength>()
        .base_val
        .value_steps()
    {
        Ok(value) => {
            *out_value = value;
            true
        }
        Err(_) => false,
    }
}
