/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SVGAnimatedTransformList, https://svgwg.org/svg2-draft/coords.html#InterfaceSVGAnimatedTransformList

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Ref, Wrappable, allocate, cell_from_abi};
use crate::bindings::world::BrandedCallContext;
use crate::svg::reflection::reflected_object;
use crate::svg::svg_transform_list::SVGTransformList;

// https://svgwg.org/svg2-draft/coords.html#InterfaceSVGAnimatedTransformList
#[derive(Trace)]
pub(crate) struct SVGAnimatedTransformList {
    base_val: Ref<SVGTransformList>,
    anim_val: Ref<SVGTransformList>,
}

impl Wrappable for SVGAnimatedTransformList {}

impl SVGAnimatedTransformList {
    pub(crate) fn base_val(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGTransformList>> {
        Ok(self.base_val)
    }

    pub(crate) fn anim_val(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGTransformList>> {
        SVGTransformList::synchronize(&self.anim_val, cx.vm());
        Ok(self.anim_val)
    }
}

/// Synchronizes the SVGAnimatedTransformList whose cell starts at `cell` with its reflected attribute.
/// https://svgwg.org/svg2-draft/types.html#SynchronizingReflectedValues
fn synchronize_cell(cell: NonNull<c_void>) {
    let vm = Vm::of_this_thread();
    // SAFETY: The element passes the cell of an SVGAnimatedTransformList that it keeps.
    let animated_list = unsafe { cell_from_abi::<SVGAnimatedTransformList>(cell.as_ptr()) };
    SVGTransformList::synchronize(&animated_list.base_val, vm);
    SVGTransformList::synchronize(&animated_list.anim_val, vm);
}

impl SVGAnimatedTransformList {
    /// The SVGAnimatedTransformList that reflects the presentation attribute `attribute` of the element. The element
    /// keeps it, so it is the same object each time.
    pub(crate) fn reflect(this: &DomNode, attribute: &'static str) -> Ref<Self> {
        reflected_object(
            this,
            attribute,
            0,
            Some(synchronize_cell),
            |vm, element, reflected_attribute| {
                // On getting baseVal or animVal, an SVGTransformList object is returned that reflects the given
                // presentation attribute.
                // NB: List interface objects reflected through the animVal IDL attribute are always read only.
                let base_val = SVGTransformList::create(vm, element.clone(), reflected_attribute.clone(), false);
                let anim_val = SVGTransformList::create(vm, element, reflected_attribute, true);
                allocate(vm, |_| SVGAnimatedTransformList { base_val, anim_val })
            },
        )
    }
}
