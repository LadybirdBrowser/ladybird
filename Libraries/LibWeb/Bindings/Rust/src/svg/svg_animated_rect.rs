/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SVGAnimatedRect, https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedRect

use core::ffi::c_void;

use libjs_rust::api::{Trace, Vm};

use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::{CallContext, WebIdlResult};
use crate::geometry::dom_rect::DOMRect;

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedRect
#[derive(Trace)]
pub(crate) struct SVGAnimatedRect {
    base_val: Ref<DOMRect>,
    anim_val: Ref<DOMRect>,
}

impl Wrappable for SVGAnimatedRect {}

impl SVGAnimatedRect {
    pub(crate) fn base_val(&self, _: &mut CallContext) -> WebIdlResult<Ref<DOMRect>> {
        Ok(self.base_val)
    }

    pub(crate) fn anim_val(&self, _: &mut CallContext) -> WebIdlResult<Ref<DOMRect>> {
        Ok(self.anim_val)
    }
}

/// A new SVGAnimatedRect whose baseVal and animVal are empty rectangles at the origin.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_svg_animated_rect_create() -> *mut c_void {
    let vm = Vm::of_this_thread();
    let base_val = allocate(vm, |_| DOMRect::new(0.0, 0.0, 0.0, 0.0));
    let anim_val = allocate(vm, |_| DOMRect::new(0.0, 0.0, 0.0, 0.0));
    cell_into_abi(allocate(vm, |_| SVGAnimatedRect { base_val, anim_val }))
}

/// Sets the x coordinate, y coordinate, width and height of both the baseVal and the animVal of the SVGAnimatedRect
/// that `animated_rect` is.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_svg_animated_rect_set(
    animated_rect: &InterfaceCell,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) {
    let animated_rect = animated_rect.implementation::<SVGAnimatedRect>();
    animated_rect.base_val.set(x, y, width, height);
    animated_rect.anim_val.set(x, y, width, height);
}
