/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SVGAnimatedNumberList, https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedNumberList

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{Trace, Vm};

use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, cell_from_abi, cell_into_abi};
use crate::bindings::{CallContext, WebIdlResult};
use crate::dom::element::CppElement;
use crate::svg::reflection::reflected_object;
use crate::svg::svg_number_list::SVGNumberList;

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedNumberList
#[derive(Trace)]
pub(crate) struct SVGAnimatedNumberList {
    base_val: Ref<SVGNumberList>,
    anim_val: Ref<SVGNumberList>,
}

impl Wrappable for SVGAnimatedNumberList {}

/// A new SVGAnimatedNumberList that reflects `reflected_attribute` of `element`.
fn create(vm: &Vm, element: CppElement, reflected_attribute: Utf16FlyString) -> Ref<SVGAnimatedNumberList> {
    // On getting baseVal or animVal, an SVGNumberList object is returned that reflects the base value of the reflected
    // attribute.
    // NB: List interface objects reflected through the animVal IDL attribute are always read only.
    let base_val = SVGNumberList::create(vm, element.clone(), reflected_attribute.clone(), false);
    let anim_val = SVGNumberList::create(vm, element, reflected_attribute, true);
    allocate(vm, |_| SVGAnimatedNumberList { base_val, anim_val })
}

impl SVGAnimatedNumberList {
    /// The SVGAnimatedNumberList of the reflecting IDL attribute of `this` that reflects `attribute`.
    pub(crate) fn reflect(this: &DomNode, attribute: &'static str) -> Ref<Self> {
        reflected_object(this, attribute, 0, Some(synchronize_cell), create)
    }

    /// https://svgwg.org/svg2-draft/types.html#SynchronizingReflectedValues
    fn synchronize(&self, vm: &Vm) {
        SVGNumberList::synchronize(&self.base_val, vm);
        SVGNumberList::synchronize(&self.anim_val, vm);
    }
}

/// Synchronizes the SVGAnimatedNumberList whose cell starts at `cell` with its reflected attribute.
fn synchronize_cell(cell: NonNull<c_void>) {
    // SAFETY: The element passes the cell of an SVGAnimatedNumberList that it keeps.
    let animated_list = unsafe { cell_from_abi::<SVGAnimatedNumberList>(cell.as_ptr()) };
    animated_list.synchronize(Vm::of_this_thread());
}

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
    cell_into_abi(create(vm, element, reflected_attribute))
}

/// https://svgwg.org/svg2-draft/types.html#SynchronizingReflectedValues
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_svg_animated_number_list_synchronize(animated_list: &InterfaceCell) {
    let vm = animated_list.vm();
    animated_list.implementation::<SVGAnimatedNumberList>().synchronize(vm);
}
