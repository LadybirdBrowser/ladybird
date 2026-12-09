/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SVGAnimatedNumber, https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedNumber

use core::ffi::c_void;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{Trace, Vm};
use libweb_rust::{parse_svg_number, parse_svg_number_optional_number, parse_svg_number_percentage};

use crate::ak_format::ak_formatted;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::{CallContext, WebIdlResult};
use crate::dom::element::CppElement;
use crate::svg::reflection::reflected_object;

/// Which number of an attribute that takes a number followed by an optional second number an SVGAnimatedNumber
/// reflects.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum ValueRepresented {
    First,
    Second,
}

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedNumber
#[derive(Trace)]
pub(crate) struct SVGAnimatedNumber {
    element: CppElement,
    #[gc(untraced)]
    reflected_attribute: Utf16FlyString,
    initial_value: f32,
    supports_second_value: bool,
    #[gc(untraced)]
    value_represented: ValueRepresented,
    accepts_percentage: bool,
}

impl Wrappable for SVGAnimatedNumber {}

impl SVGAnimatedNumber {
    /// The SVGAnimatedNumber of the reflecting IDL attribute of `this` that reflects `attribute`, whose initial value
    /// is `initial_value`. An attribute that takes a number followed by an optional second number has one for each,
    /// which `second_value` names.
    pub(crate) fn reflect(
        this: &DomNode,
        attribute: &'static str,
        initial_value: f32,
        second_value: Option<ValueRepresented>,
    ) -> Ref<Self> {
        let value_represented = second_value.unwrap_or(ValueRepresented::First);
        reflected_object(
            this,
            attribute,
            value_represented as u8,
            None,
            |vm, element, reflected_attribute| {
                allocate(vm, |_| Self {
                    element,
                    reflected_attribute,
                    initial_value,
                    supports_second_value: second_value.is_some(),
                    value_represented,
                    accepts_percentage: false,
                })
            },
        )
    }
}

impl SVGAnimatedNumber {
    fn attribute_value(&self) -> Utf16String {
        self.element
            .get_attribute_ns(None, &self.reflected_attribute)
            .unwrap_or_default()
    }

    fn parse_value_or_initial(&self, number_value: &Utf16String) -> f32 {
        if self.accepts_percentage {
            return parse_svg_number_percentage(number_value.as_units()).map_or(
                self.initial_value,
                |(value, is_percentage)| if is_percentage { value / 100.0 } else { value },
            );
        }
        parse_svg_number(number_value.as_units()).unwrap_or(self.initial_value)
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAnimatedNumber__baseVal
    fn get_base_or_anim_value(&self) -> f32 {
        // 1. Let value be the value of the reflected attribute (using the attribute's initial value if it is not present
        //    or invalid).
        let value = self.attribute_value();

        // 2. If the reflected attribute is defined to take an number followed by an optional second number, then:
        if self.supports_second_value {
            // NB: A value that does not parse as a whole is invalid, so both numbers take the initial value.
            let Some((first, second)) = parse_svg_number_optional_number(value.as_units()) else {
                return self.initial_value;
            };

            // 1. If this SVGAnimatedNumber object reflects the first number, then return the first value in value.
            if self.value_represented == ValueRepresented::First {
                return first;
            }

            // 2. Otherwise, this SVGAnimatedNumber object reflects the second number. Return the second value in value
            //    if it has been explicitly specified, and if not, return the implicit value as described in the
            //    definition of the attribute.
            // NB: All known usages of <number-optional-number> specify that a missing second number defaults to the
            //     value of the first number.
            return second.unwrap_or(first);
        }

        // 3. Otherwise, the reflected attribute is defined to take a single number value. Return value.
        self.parse_value_or_initial(&value)
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAnimatedNumber__baseVal
    pub(crate) fn base_val(&self, _: &mut CallContext) -> WebIdlResult<f32> {
        // On getting baseVal or animVal, the following steps are run:
        Ok(self.get_base_or_anim_value())
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAnimatedNumber__baseVal
    pub(crate) fn set_base_val(&self, _: &mut CallContext, new_value: f32) -> WebIdlResult<()> {
        // 1. Let value be the value being assigned to baseVal.
        let value = new_value;

        // 2. Let new be a list of numbers.
        let mut new = Vec::with_capacity(2);

        // 3. If the reflected attribute is defined to take an number followed by an optional second number, then:
        if self.supports_second_value {
            // 1. Let current be the value of the reflected attribute (using the attribute's initial value if it is not
            //    present or invalid).
            let current = parse_svg_number_optional_number(self.attribute_value().as_units())
                .unwrap_or((self.initial_value, None));

            // 2. Let first be the first number in current.
            let mut first = current.0;

            // 3. Let second be the second number in current if it has been explicitly specified, and if not, the
            //    implicit value as described in the definition of the attribute.
            // NB: All known usages of <number-optional-number> specify that a missing second number defaults to the
            //     value of the first number.
            let mut second = current.1.unwrap_or(first);

            // 4. If this SVGAnimatedNumber object reflects the first number, then set first to value. Otherwise, set
            //    second to value.
            if self.value_represented == ValueRepresented::First {
                first = value;
            } else {
                second = value;
            }

            // 5. Append first to new.
            new.push(first);

            // 6. Append second to new.
            new.push(second);
        }
        // 4. Otherwise, the reflected attribute is defined to take a single number value. Append value to new.
        else {
            new.push(value);
        }

        // 5. Set the content attribute to a string consisting of each number in new serialized to an implementation
        //    specific string that, if parsed as an <number> using CSS syntax, would return the value closest to the
        //    number (given the implementation's supported Precisionreal number precision), joined and separated by a
        //    single U+0020 SPACE character.
        let new_attribute_value = new.into_iter().map(ak_formatted).collect::<Vec<_>>().join(" ");
        self.element
            .set_attribute_value(&self.reflected_attribute, Utf16String::from_utf8(&new_attribute_value));
        Ok(())
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAnimatedNumber__animVal
    pub(crate) fn anim_val(&self, _: &mut CallContext) -> WebIdlResult<f32> {
        // On getting baseVal or animVal, the following steps are run:
        Ok(self.get_base_or_anim_value())
    }
}

/// A new SVGAnimatedNumber of the attribute of the element with the name, a raw AK::Utf16String that C++ hands over,
/// whose initial value is `initial_value`. An attribute that supports a second value takes a number followed by an
/// optional second number, of which the object reflects the one that `value_represented` names.
///
/// # Safety
///
/// `element` must be a live SVGElement.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_svg_animated_number_create(
    element: *mut c_void,
    reflected_attribute: Utf16String,
    initial_value: f32,
    supports_second_value: bool,
    value_represented: ValueRepresented,
    accepts_percentage: bool,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller passes a live element.
    let element = unsafe { CppElement::from_raw(element) };
    cell_into_abi(allocate(vm, |_| SVGAnimatedNumber {
        element,
        reflected_attribute: Utf16FlyString::from_utf16_string(&reflected_attribute),
        initial_value,
        supports_second_value,
        value_represented,
        accepts_percentage,
    }))
}

/// The baseVal of the SVGAnimatedNumber that `animated_number` is.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_svg_animated_number_base_val(animated_number: &InterfaceCell) -> f32 {
    animated_number
        .implementation::<SVGAnimatedNumber>()
        .get_base_or_anim_value()
}
