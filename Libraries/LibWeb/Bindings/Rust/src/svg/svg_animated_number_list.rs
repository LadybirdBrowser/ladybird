/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SVGAnimatedNumberList, https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedNumberList

use core::ffi::c_void;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{Trace, Vm};

use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::{CallContext, WebIdlResult};
use crate::dom::element::CppElement;
use crate::svg::svg_number_list::SVGNumberList;

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedNumberList
#[derive(Trace)]
pub(crate) struct SVGAnimatedNumberList {
    base_val: Ref<SVGNumberList>,
    anim_val: Ref<SVGNumberList>,
}

impl Wrappable for SVGAnimatedNumberList {}

impl SVGAnimatedNumberList {
    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAnimatedNumberList__baseVal
    pub(crate) fn base_val(&self, _: &mut CallContext) -> WebIdlResult<Ref<SVGNumberList>> {
        Ok(self.base_val)
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAnimatedNumberList__animVal
    pub(crate) fn anim_val(&self, _: &mut CallContext) -> WebIdlResult<Ref<SVGNumberList>> {
        Ok(self.anim_val)
    }
}

/// A new SVGAnimatedNumberList of the attribute of the element with the name, a raw AK::Utf16String that C++ hands
/// over.
///
/// # Safety
///
/// `element` must be a live SVGElement.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_svg_animated_number_list_create(
    element: *mut c_void,
    reflected_attribute: Utf16String,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller passes a live element.
    let element = unsafe { CppElement::from_raw(element) };
    let reflected_attribute = Utf16FlyString::from_utf16_string(&reflected_attribute);

    // On getting baseVal or animVal, an SVGNumberList object is returned that reflects the base value of the reflected
    // attribute.
    // NB: List interface objects reflected through the animVal IDL attribute are always read only.
    let base_val = SVGNumberList::create(vm, element.clone(), reflected_attribute.clone(), false);
    let anim_val = SVGNumberList::create(vm, element, reflected_attribute, true);
    cell_into_abi(allocate(vm, |_| SVGAnimatedNumberList { base_val, anim_val }))
}

/// https://svgwg.org/svg2-draft/types.html#SynchronizingReflectedValues
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_svg_animated_number_list_synchronize(animated_list: &InterfaceCell) {
    let vm = animated_list.vm();
    let animated_list = animated_list.implementation::<SVGAnimatedNumberList>();
    SVGNumberList::synchronize(&animated_list.base_val, vm);
    SVGNumberList::synchronize(&animated_list.anim_val, vm);
}

/// Calls `callback` with the value of each number of the baseVal of the SVGAnimatedNumberList, in order.
///
/// # Safety
///
/// `context` must be valid for `callback`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_svg_animated_number_list_for_each_base_val_value(
    animated_list: &InterfaceCell,
    context: *mut c_void,
    callback: unsafe extern "C" fn(*mut c_void, f32),
) {
    let base_val = animated_list.implementation::<SVGAnimatedNumberList>().base_val;
    for number in base_val.items().iter() {
        // SAFETY: The caller passes a context that is valid for the callback.
        unsafe { callback(context, number.number()) };
    }
}
