/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SVGAnimatedLengthList, https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedLengthList

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Ref, Wrappable, allocate, cell_from_abi};
use crate::bindings::world::BrandedCallContext;
use crate::svg::reflection::reflected_object;
use crate::svg::svg_length::Directionality;
use crate::svg::svg_length_list::SVGLengthList;

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedLengthList
#[derive(Trace)]
pub(crate) struct SVGAnimatedLengthList {
    base_val: Ref<SVGLengthList>,
    anim_val: Ref<SVGLengthList>,
}

impl Wrappable for SVGAnimatedLengthList {}

impl SVGAnimatedLengthList {
    pub(crate) fn base_val(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGLengthList>> {
        Ok(self.base_val)
    }

    pub(crate) fn anim_val(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGLengthList>> {
        Ok(self.anim_val)
    }
}

impl SVGAnimatedLengthList {
    /// The SVGAnimatedLengthList of the reflecting IDL attribute of `this` that reflects `attribute`, whose lengths have
    /// the directionality `directionality`.
    pub(crate) fn reflect(this: &DomNode, attribute: &'static str, directionality: Directionality) -> Ref<Self> {
        reflected_object(
            this,
            attribute,
            0,
            Some(synchronize_cell),
            |vm, element, reflected_attribute| {
                // On getting baseVal or animVal, an SVGLengthList object is returned that reflects the base value of
                // the reflected attribute.
                // NB: List interface objects reflected through the animVal IDL attribute are always read only.
                let base_val =
                    SVGLengthList::create(vm, element.clone(), reflected_attribute.clone(), directionality, false);
                let anim_val = SVGLengthList::create(vm, element, reflected_attribute, directionality, true);
                allocate(vm, |_| SVGAnimatedLengthList { base_val, anim_val })
            },
        )
    }
}

/// Synchronizes the SVGAnimatedLengthList whose cell starts at `cell` with its reflected attribute.
/// https://svgwg.org/svg2-draft/types.html#SynchronizingReflectedValues
fn synchronize_cell(cell: NonNull<c_void>) {
    let vm = Vm::of_this_thread();
    // SAFETY: The element passes the cell of an SVGAnimatedLengthList that it keeps.
    let animated_list = unsafe { cell_from_abi::<SVGAnimatedLengthList>(cell.as_ptr()) };
    SVGLengthList::synchronize(&animated_list.base_val, vm);
    SVGLengthList::synchronize(&animated_list.anim_val, vm);
}
