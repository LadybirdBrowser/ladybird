/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SVGAnimatedTransformList, https://svgwg.org/svg2-draft/coords.html#InterfaceSVGAnimatedTransformList

use core::ffi::c_void;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{Trace, Vm};

use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::{CallContext, WebIdlResult};
use crate::dom::element::CppElement;
use crate::svg::svg_transform_list::SVGTransformList;

// https://svgwg.org/svg2-draft/coords.html#InterfaceSVGAnimatedTransformList
#[derive(Trace)]
pub(crate) struct SVGAnimatedTransformList {
    base_val: Ref<SVGTransformList>,
    anim_val: Ref<SVGTransformList>,
}

impl Wrappable for SVGAnimatedTransformList {}

impl SVGAnimatedTransformList {
    pub(crate) fn base_val(&self, _: &mut CallContext) -> WebIdlResult<Ref<SVGTransformList>> {
        Ok(self.base_val)
    }

    pub(crate) fn anim_val(&self, _: &mut CallContext) -> WebIdlResult<Ref<SVGTransformList>> {
        Ok(self.anim_val)
    }
}

/// A new SVGAnimatedTransformList of the presentation attribute of the element with the name, a raw AK::Utf16String
/// that C++ hands over.
///
/// # Safety
///
/// `element` must be a live SVGElement.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_svg_animated_transform_list_create(
    element: *mut c_void,
    reflected_attribute: Utf16String,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller passes a live element.
    let element = unsafe { CppElement::from_raw(element) };
    let reflected_attribute = Utf16FlyString::from_utf16_string(&reflected_attribute);

    // On getting baseVal or animVal, an SVGTransformList object is returned that reflects the given presentation
    // attribute.
    // NB: List interface objects reflected through the animVal IDL attribute are always read only.
    let base_val = SVGTransformList::create(vm, element.clone(), reflected_attribute.clone(), false);
    let anim_val = SVGTransformList::create(vm, element, reflected_attribute, true);
    cell_into_abi(allocate(vm, |_| SVGAnimatedTransformList { base_val, anim_val }))
}

/// https://svgwg.org/svg2-draft/types.html#SynchronizingReflectedValues
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_svg_animated_transform_list_synchronize(animated_list: &InterfaceCell) {
    let vm = animated_list.vm();
    let animated_list = animated_list.implementation::<SVGAnimatedTransformList>();
    SVGTransformList::synchronize(&animated_list.base_val, vm);
    SVGTransformList::synchronize(&animated_list.anim_val, vm);
}
