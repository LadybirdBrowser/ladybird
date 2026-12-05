/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SVGAnimatedPreserveAspectRatio,
//! https://svgwg.org/svg2-draft/coords.html#InterfaceSVGAnimatedPreserveAspectRatio

use core::ffi::c_void;

use libjs_rust::api::{Trace, Vm};

use crate::bindings::interface::{Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::{CallContext, WebIdlResult};
use crate::dom::element::CppElement;
use crate::svg::svg_preserve_aspect_ratio::SVGPreserveAspectRatio;

// https://svgwg.org/svg2-draft/coords.html#InterfaceSVGAnimatedPreserveAspectRatio
#[derive(Trace)]
pub(crate) struct SVGAnimatedPreserveAspectRatio {
    base_val: Ref<SVGPreserveAspectRatio>,
    anim_val: Ref<SVGPreserveAspectRatio>,
}

impl Wrappable for SVGAnimatedPreserveAspectRatio {}

impl SVGAnimatedPreserveAspectRatio {
    pub(crate) fn base_val(&self, _: &mut CallContext) -> WebIdlResult<Ref<SVGPreserveAspectRatio>> {
        Ok(self.base_val)
    }

    pub(crate) fn anim_val(&self, _: &mut CallContext) -> WebIdlResult<Ref<SVGPreserveAspectRatio>> {
        Ok(self.anim_val)
    }
}

/// A new SVGAnimatedPreserveAspectRatio of the preserveAspectRatio attribute of the element,
/// https://svgwg.org/svg2-draft/coords.html#__svg__SVGAnimatedPreserveAspectRatio__baseVal
///
/// # Safety
///
/// `element` must be a live SVGElement.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_svg_animated_preserve_aspect_ratio_create(element: *mut c_void) -> *mut c_void {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller passes a live element.
    let element = unsafe { CppElement::from_raw(element) };

    // On getting baseVal or animVal, an SVGPreserveAspectRatio object is returned that reflects the base value of the
    // ‘preserveAspectRatio’ attribute on the SVG element that the object with the reflecting IDL attribute of type
    // SVGAnimatedPreserveAspectRatio was obtained from.
    let base_val = SVGPreserveAspectRatio::create(vm, element.clone(), false);
    let anim_val = SVGPreserveAspectRatio::create(vm, element, true);
    cell_into_abi(allocate(vm, |_| SVGAnimatedPreserveAspectRatio { base_val, anim_val }))
}
