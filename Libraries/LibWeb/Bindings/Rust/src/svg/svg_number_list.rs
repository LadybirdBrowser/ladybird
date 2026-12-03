/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SVGNumberList, https://svgwg.org/svg2-draft/types.html#InterfaceSVGNumberList

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{Trace, Vm};
use libweb_rust::parse_svg_table_values;
use libweb_rust::typed_om::serialize_a_number;

use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::dom::element::CppElement;
use crate::svg::svg_list::{SVGList, SVGListInterface, svg_list_members, synchronize_items};
use crate::svg::svg_number::SVGNumber;

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGNumberList
#[derive(Trace)]
pub(crate) struct SVGNumberList {
    list: SVGList<Ref<SVGNumber>>,
}

impl Wrappable for SVGNumberList {}

impl SVGListInterface for SVGNumberList {
    type Item = Ref<SVGNumber>;

    fn list(&self) -> &SVGList<Ref<SVGNumber>> {
        &self.list
    }

    fn attach(this: &Ref<Self>, vm: &Vm, number: &Ref<SVGNumber>) {
        number.attach(vm, *this, this.list.is_read_only());
    }

    fn detach(vm: &Vm, number: &Ref<SVGNumber>) {
        number.detach(vm);
    }

    fn copy_if_not_detached(_: &Ref<Self>, vm: &Vm, number: Ref<SVGNumber>) -> Ref<SVGNumber> {
        if number.is_detached() {
            return number;
        }
        SVGNumber::create(vm, number.number())
    }

    fn serialize(&self, _: &Vm, items: &[Ref<SVGNumber>]) -> Utf16String {
        // an SVGNumber object: The string is an implementation specific string that, if parsed as a <number> using CSS
        // syntax, would return the number value closest to the SVGNumber object's value member, given the
        // implementation's supported real number precision.
        let mut serialization = String::new();
        for (index, number) in items.iter().enumerate() {
            if index > 0 {
                serialization.push(' ');
            }
            serialize_a_number(&mut serialization, f64::from(number.number()));
        }
        Utf16String::from_utf8(&serialization)
    }
}

impl SVGNumberList {
    pub(crate) fn items(&self) -> core::cell::Ref<'_, Vec<Ref<SVGNumber>>> {
        self.list.items()
    }

    svg_list_members!(Ref<SVGNumber>);

    pub(crate) fn create(
        vm: &Vm,
        element: CppElement,
        reflected_attribute: Utf16FlyString,
        read_only: bool,
    ) -> Ref<Self> {
        let list = allocate(vm, |_| Self {
            list: SVGList::new(element, reflected_attribute, read_only),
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
        // NB: The initial value of every attribute reflected by an SVGNumberList is the empty list, which is also what
        //     an invalid list of numbers parses to.
        let value = parse_svg_table_values(this.list.attribute_value().as_units());
        synchronize_items(
            this,
            vm,
            &value,
            || SVGNumber::create(vm, 0.0),
            |item, number| item.set_value_from_reflected_attribute(*number),
        );
    }
}
