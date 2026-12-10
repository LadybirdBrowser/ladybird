/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SVGNumber, https://svgwg.org/svg2-draft/types.html#InterfaceSVGNumber

use core::cell::Cell;

use ak::Utf16String;
use libjs_rust::api::{GcRefCell, Trace, Vm};

use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::svg::svg_list::reserialize_reflected_attribute;
use crate::svg::svg_number_list::SVGNumberList;

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGNumber
#[derive(Trace)]
pub(crate) struct SVGNumber {
    value: Cell<f32>,
    // The list this number is an element of, if it reflects an element of the base value of a reflected attribute.
    list: GcRefCell<Option<Ref<SVGNumberList>>>,
    // https://svgwg.org/svg2-draft/types.html#ReadOnlyNumber
    read_only: Cell<bool>,
}

impl Wrappable for SVGNumber {}

impl SVGNumber {
    /// A new, detached SVGNumber with the value.
    pub(crate) fn create(vm: &Vm, value: f32) -> Ref<Self> {
        allocate(vm, |_| Self {
            value: Cell::new(value),
            list: GcRefCell::new(None),
            read_only: Cell::new(false),
        })
    }

    pub(crate) fn number(&self) -> f32 {
        self.value.get()
    }

    pub(crate) fn is_detached(&self) -> bool {
        self.list.borrow().is_none()
    }

    /// Sets the value when the list this number belongs to is synchronized with its reflected attribute.
    pub(crate) fn set_value_from_reflected_attribute(&self, value: f32) {
        self.value.set(value);
    }

    // https://svgwg.org/svg2-draft/types.html#TermAttach
    pub(crate) fn attach(&self, vm: &Vm, list: Ref<SVGNumberList>, read_only: bool) {
        // Associate the SVGNumber with the element that the list interface object is associated with. Additionally,
        // depending on which IDL attribute the list interface object is reflected through:
        // baseVal: Set the SVGNumber to reflect an element of the base value.
        // animVal: Set the SVGNumber to reflect an element of the base value.
        // NB: SVGNumber objects reflected through the animVal IDL attribute are always read only.
        *self.list.borrow_mut(vm) = Some(list);
        self.read_only.set(read_only);
    }

    // https://svgwg.org/svg2-draft/types.html#TermDetach
    pub(crate) fn detach(&self, vm: &Vm) {
        // Set the SVGNumber to no longer be associated with any element. If the SVGNumber is read only, set it to be no
        // longer read only.
        *self.list.borrow_mut(vm) = None;
        self.read_only.set(false);
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGNumber__value
    pub(crate) fn value(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f32> {
        Ok(self.value.get())
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGNumber__value
    pub(crate) fn set_value(&self, cx: &BrandedCallContext<'_>, value: f32) -> WebIdlResult<()> {
        // 1. If the SVGNumber is read only, then throw a NoModificationAllowedError.
        if self.read_only.get() {
            return Err(Exception::Dom(
                "NoModificationAllowedError",
                Utf16String::from_ascii(b"Cannot modify value of read-only SVGNumber"),
            ));
        }

        // 2. Set the SVGNumber's value to the value being assigned to the value member.
        self.value.set(value);

        // 3. If the SVGNumber reflects an element of the base value of a reflected attribute, then reserialize the
        //    reflected attribute.
        let list = *self.list.borrow();
        if let Some(list) = list {
            reserialize_reflected_attribute(&list, cx.vm());
        }
        Ok(())
    }
}
