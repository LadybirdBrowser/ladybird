/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SVGPointList, https://svgwg.org/svg2-draft/shapes.html#InterfaceSVGPointList

use core::ffi::c_void;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{Trace, Vm};
use libweb_rust::parse_svg_points;
use libweb_rust::typed_om::serialize_a_number;

use crate::bindings::interface::{Inherits, InterfaceCell, Ref, Wrappable, allocate, cell_into_abi};
use crate::dom::element::CppElement;
use crate::geometry::dom_point::DOMPoint;
use crate::svg::svg_list::{SVGList, SVGListInterface, svg_list_members, synchronize_items};

// https://svgwg.org/svg2-draft/shapes.html#InterfaceSVGPointList
#[derive(Trace)]
pub(crate) struct SVGPointList {
    list: SVGList<Ref<DOMPoint>>,
}

impl Wrappable for SVGPointList {}

impl SVGListInterface for SVGPointList {
    type Item = Ref<DOMPoint>;

    fn list(&self) -> &SVGList<Ref<DOMPoint>> {
        &self.list
    }

    fn copy_if_not_detached(this: &Ref<Self>, vm: &Vm, point: Ref<DOMPoint>) -> Ref<DOMPoint> {
        // FIXME: A DOMPoint does not know which list it is an element of, so only a point that is an element of this
        //        list is known not to be detached. Also copy a point that is an element of another list.
        if !this.list.contains(&point) {
            return point;
        }

        // NB: The value of a point in a list is its x and y coordinates.
        let [x, y, ..] = point.parent().coordinates();
        allocate(vm, |_| DOMPoint::new(x, y, 0.0, 1.0))
    }

    fn serialize(&self, _: &Vm, items: &[Ref<DOMPoint>]) -> Utf16String {
        // a DOMPoint object: The string value is computed as follows:
        // 1. Let string be an empty string.
        // 2. Let x and y be the values of the DOMPoint object's x and y coordinates, respectively.
        // 3. Append to string an implementation specific string that, if parsed as <number> using CSS syntax, would
        //    return the number value closest to x, given the implementation's supported real number precision.
        // 4. Append a single U+002C COMMA character to string.
        // 5. Append to string an implementation specific string that, if parsed as <number> using CSS syntax, would
        //    return the number value closest to y, given the implementation's supported real number precision.
        // 6. The string is string.
        // FIXME: The spec does not say how to serialize a coordinate that is not finite.
        let mut serialization = String::new();
        for (index, point) in items.iter().enumerate() {
            if index > 0 {
                serialization.push(' ');
            }
            let [x, y, ..] = point.parent().coordinates();
            serialize_a_number(&mut serialization, x);
            serialization.push(',');
            serialize_a_number(&mut serialization, y);
        }
        Utf16String::from_utf8(&serialization)
    }
}

impl SVGPointList {
    svg_list_members!(Ref<DOMPoint>);

    // https://svgwg.org/svg2-draft/types.html#TermSynchronizeList
    fn synchronize(this: &Ref<Self>, vm: &Vm) {
        // NB: The list does not need to be synchronized with a value that it has just reserialized itself.
        if this.list.is_reserializing() {
            return;
        }

        // 1. Let value be the base value of the reflected content attribute (using the attribute's initial value if it
        //    is not present or invalid).
        let value = parse_svg_points(this.list.attribute_value().as_units());

        // FIXME: DOMPoint objects are not associated with the list they are an element of, so modifying one does not
        //        reserialize the reflected attribute, and a point of a list that is read only can still be modified.
        synchronize_items(
            this,
            vm,
            &value,
            || allocate(vm, |_| DOMPoint::new(0.0, 0.0, 0.0, 1.0)),
            |item, [x, y]| item.set_x_and_y(f64::from(*x), f64::from(*y)),
        );
    }
}

/// A new SVGPointList that reflects the attribute of the element with the name, a raw AK::Utf16String that C++ hands
/// over.
///
/// # Safety
///
/// `element` must be a live SVGElement.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_svg_point_list_create(
    vm: &Vm,
    element: *mut c_void,
    reflected_attribute: Utf16String,
    read_only: bool,
) -> *mut c_void {
    // SAFETY: The caller passes a live element.
    let element = unsafe { CppElement::from_raw(element) };
    let list = allocate(vm, |_| SVGPointList {
        list: SVGList::new(
            element,
            Utf16FlyString::from_utf16_string(&reflected_attribute),
            read_only,
        ),
    });
    SVGPointList::synchronize(&list, vm);
    cell_into_abi(list)
}

/// https://svgwg.org/svg2-draft/types.html#SynchronizingReflectedValues
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_svg_point_list_synchronize(vm: &Vm, list: &InterfaceCell) {
    SVGPointList::synchronize(&list.object::<SVGPointList>(), vm);
}
