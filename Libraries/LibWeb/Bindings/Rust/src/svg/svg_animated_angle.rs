/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SVGAnimatedAngle, https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedAngle

use libjs_rust::api::Trace;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::svg::reflection::reflected_object;
use crate::svg::svg_angle::{SVGAngle, create_reflected_attribute};

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedAngle
#[derive(Trace)]
pub(crate) struct SVGAnimatedAngle {
    base_val: Ref<SVGAngle>,
    anim_val: Ref<SVGAngle>,
}

impl Wrappable for SVGAnimatedAngle {}

impl SVGAnimatedAngle {
    pub(crate) fn base_val(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAngle>> {
        Ok(self.base_val)
    }

    pub(crate) fn anim_val(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAngle>> {
        Ok(self.anim_val)
    }
}

impl SVGAnimatedAngle {
    /// The SVGAnimatedAngle of the orientAngle IDL attribute of the marker element `this`, which reflects its ‘orient’
    /// attribute.
    /// https://svgwg.org/svg2-draft/painting.html#__svg__SVGMarkerElement__orientAngle
    pub(crate) fn reflect_orient(this: &DomNode) -> Ref<Self> {
        reflected_object(this, "orient", 1, None, |vm, element, name| {
            let base_val = create_reflected_attribute(vm, element.clone(), name.clone(), false);
            let anim_val = create_reflected_attribute(vm, element, name, true);
            allocate(vm, |_| SVGAnimatedAngle { base_val, anim_val })
        })
    }
}
