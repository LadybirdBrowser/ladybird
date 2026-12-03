/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SVGLengthList, https://svgwg.org/svg2-draft/types.html#InterfaceSVGLengthList

use core::ffi::c_void;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{Trace, Vm};

use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::dom::element::CppElement;
use crate::svg::svg_length::{Directionality, LengthValue, SVGLength};
use crate::svg::svg_list::{SVGList, SVGListInterface, svg_list_members, synchronize_items};

unsafe extern "C" {
    fn web_svg_length_list_parse(
        text: usize,
        context: *mut c_void,
        callback: unsafe extern "C" fn(*mut c_void, *const LengthValue),
    );
}

/// The values of a list of lengths, percentages and numbers that are separated by commas and/or whitespace, or none
/// where the text does not parse.
fn parse(text: &Utf16String) -> Vec<LengthValue> {
    unsafe extern "C" fn append(context: *mut c_void, value: *const LengthValue) {
        // SAFETY: The context is the vector below, and the value is live for the call.
        unsafe { (*context.cast::<Vec<LengthValue>>()).push(*value) };
    }
    let mut values = Vec::new();
    // SAFETY: The text is lent for the call, and the vector outlives it.
    unsafe { web_svg_length_list_parse(text.raw_identity(), (&raw mut values).cast(), append) };
    values
}

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGLengthList
#[derive(Trace)]
pub(crate) struct SVGLengthList {
    list: SVGList<Ref<SVGLength>>,
    #[gc(untraced)]
    directionality: Directionality,
}

impl Wrappable for SVGLengthList {}

impl SVGListInterface for SVGLengthList {
    type Item = Ref<SVGLength>;

    fn list(&self) -> &SVGList<Ref<SVGLength>> {
        &self.list
    }

    fn attach(this: &Ref<Self>, vm: &Vm, length: &Ref<SVGLength>) {
        length.attach(
            vm,
            *this,
            this.list.element().clone(),
            this.directionality,
            this.list.is_read_only(),
        );
    }

    fn detach(vm: &Vm, length: &Ref<SVGLength>) {
        length.detach(vm);
    }

    fn copy_if_not_detached(_: &Ref<Self>, vm: &Vm, length: Ref<SVGLength>) -> Ref<SVGLength> {
        if length.is_detached() {
            return length;
        }
        length.create_detached_copy(vm)
    }

    fn serialize(&self, _: &Vm, items: &[Ref<SVGLength>]) -> Utf16String {
        // an SVGLength object: The string is the value that would be returned from getting the value's valueAsString
        // member.
        let mut serialization = Vec::new();
        for (index, length) in items.iter().enumerate() {
            if index > 0 {
                serialization.push(u16::from(b' '));
            }
            serialization.extend_from_slice(&length.value_as_string_steps().to_utf16());
        }
        Utf16String::from_utf16(&serialization)
    }
}

impl SVGLengthList {
    svg_list_members!(Ref<SVGLength>);

    pub(crate) fn create(
        vm: &Vm,
        element: CppElement,
        reflected_attribute: Utf16FlyString,
        directionality: Directionality,
        read_only: bool,
    ) -> Ref<Self> {
        let list = allocate(vm, |_| Self {
            list: SVGList::new(element, reflected_attribute, read_only),
            directionality,
        });
        Self::synchronize(&list, vm);
        list
    }

    // https://svgwg.org/svg2-draft/types.html#TermSynchronizeList
    pub(crate) fn synchronize(this: &Ref<Self>, vm: &Vm) {
        // NB: The list does not need to be synchronized with a value that it has just reserialized itself.
        if this.list.is_reserializing() {
            return;
        }

        // 1. Let value be the base value of the reflected content attribute (using the attribute's initial value if it
        //    is not present or invalid).
        // NB: The initial value of every attribute reflected by an SVGLengthList is the empty list.
        let value = parse(&this.list.attribute_value());
        synchronize_items(
            this,
            vm,
            &value,
            || SVGLength::create_detached_number(vm),
            |item, length| item.set_value_from_reflected_attribute(*length),
        );
    }
}
