/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SVGAnimatedRect, https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedRect

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16FlyString;
use libjs_rust::api::Trace;
use libweb_rust::parse_svg_view_box;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Ref, Wrappable, allocate, cell_from_abi};
use crate::bindings::world::BrandedCallContext;
use crate::dom::element::CppElement;
use crate::geometry::dom_rect::DOMRect;
use crate::svg::reflection::reflected_object;

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedRect
#[derive(Trace)]
pub(crate) struct SVGAnimatedRect {
    element: CppElement,
    base_val: Ref<DOMRect>,
    anim_val: Ref<DOMRect>,
}

impl Wrappable for SVGAnimatedRect {}

impl SVGAnimatedRect {
    /// The SVGAnimatedRect of the reflecting IDL attribute of `this` that reflects its ‘viewBox’ attribute.
    pub(crate) fn reflect_view_box(this: &DomNode) -> Ref<Self> {
        reflected_object(this, "viewBox", 0, Some(synchronize_cell), |vm, element, _| {
            let base_val = allocate(vm, |_| DOMRect::new(0.0, 0.0, 0.0, 0.0));
            let anim_val = allocate(vm, |_| DOMRect::new(0.0, 0.0, 0.0, 0.0));
            let animated_rect = allocate(vm, |_| SVGAnimatedRect {
                element,
                base_val,
                anim_val,
            });
            animated_rect.synchronize();
            animated_rect
        })
    }

    // https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedRect
    fn synchronize(&self) {
        // 1. Let value be the value of the reflected attribute (using the attribute's initial value if it is not present
        //    or invalid).
        // 2. Let x, y, width and height be those corresponding components of value.
        let [x, y, width, height] = self
            .element
            .get_attribute_ns(None, &Utf16FlyString::from_utf8("viewBox"))
            .and_then(|value| parse_svg_view_box(value.as_units()))
            .unwrap_or_default();

        // 3. Set the DOMRect object's x coordinate, y coordinate, width and height to x, y, width and height,
        //    respectively.
        self.base_val.set(x, y, width, height);
        self.anim_val.set(x, y, width, height);
    }

    pub(crate) fn base_val(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMRect>> {
        Ok(self.base_val)
    }

    pub(crate) fn anim_val(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMRect>> {
        Ok(self.anim_val)
    }
}

/// Synchronizes the SVGAnimatedRect whose cell starts at `cell` with its reflected attribute.
/// https://svgwg.org/svg2-draft/types.html#SynchronizingReflectedValues
fn synchronize_cell(cell: NonNull<c_void>) {
    // SAFETY: The element passes the cell of an SVGAnimatedRect that it keeps.
    let animated_rect = unsafe { cell_from_abi::<SVGAnimatedRect>(cell.as_ptr()) };
    animated_rect.synchronize();
}
