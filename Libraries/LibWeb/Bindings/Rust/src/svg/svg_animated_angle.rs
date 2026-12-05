/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SVGAnimatedAngle, https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedAngle

use core::ffi::c_void;

use ak::Utf16FlyString;
use libjs_rust::api::{Trace, Vm};

use crate::bindings::interface::{Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::{CallContext, WebIdlResult};
use crate::dom::element::CppElement;
use crate::svg::svg_angle::{SVGAngle, create_reflected_attribute};

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedAngle
#[derive(Trace)]
pub(crate) struct SVGAnimatedAngle {
    base_val: Ref<SVGAngle>,
    anim_val: Ref<SVGAngle>,
}

impl Wrappable for SVGAnimatedAngle {}

impl SVGAnimatedAngle {
    pub(crate) fn base_val(&self, _: &mut CallContext) -> WebIdlResult<Ref<SVGAngle>> {
        Ok(self.base_val)
    }

    pub(crate) fn anim_val(&self, _: &mut CallContext) -> WebIdlResult<Ref<SVGAngle>> {
        Ok(self.anim_val)
    }
}

/// A new SVGAnimatedAngle of the orient attribute of the marker element, as its orientAngle attribute returns.
///
/// # Safety
///
/// `element` must be a live SVGMarkerElement.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_svg_animated_angle_create_for_orient(element: *mut c_void) -> *mut c_void {
    let vm = Vm::of_this_thread();
    let name = Utf16FlyString::from_utf8("orient");
    // SAFETY: The caller passes a live element.
    let element = unsafe { CppElement::from_raw(element) };
    let base_val = create_reflected_attribute(vm, element.clone(), name.clone(), false);
    let anim_val = create_reflected_attribute(vm, element, name, true);
    cell_into_abi(allocate(vm, |_| SVGAnimatedAngle { base_val, anim_val }))
}
