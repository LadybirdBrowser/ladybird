/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SVGAnimatedInteger, https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedInteger

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::Trace;
use libweb_rust::{parse_svg_integer, parse_svg_order};

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::element::CppElement;
use crate::svg::reflection::reflected_object;

/// Which integer of an attribute that takes an integer followed by an optional second integer an SVGAnimatedInteger
/// reflects.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum ValueRepresented {
    First,
    Second,
}

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedInteger
#[derive(Trace)]
pub(crate) struct SVGAnimatedInteger {
    element: CppElement,
    #[gc(untraced)]
    reflected_attribute: Utf16FlyString,
    initial_value: i32,
    supports_second_value: bool,
    #[gc(untraced)]
    value_represented: ValueRepresented,
}

impl Wrappable for SVGAnimatedInteger {}

impl SVGAnimatedInteger {
    /// The SVGAnimatedInteger of the reflecting IDL attribute of `this` that reflects `attribute`, whose initial value
    /// is `initial_value`. An attribute that takes an integer followed by an optional second integer has one for each,
    /// which `second_value` names.
    pub(crate) fn reflect(
        this: &DomNode,
        attribute: &'static str,
        initial_value: i32,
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
                })
            },
        )
    }
}

impl SVGAnimatedInteger {
    fn attribute_value(&self) -> Utf16String {
        self.element
            .get_attribute_ns(None, &self.reflected_attribute)
            .unwrap_or_default()
    }

    fn integer_pair(&self) -> (i32, i32) {
        // INTEROP: Chromium and WebKit parse order as a pair of SVG numbers and truncate each to an integer.
        let Some((first, second)) = parse_svg_order(self.attribute_value().as_units()) else {
            return (self.initial_value, self.initial_value);
        };
        (first as i32, second.unwrap_or(first) as i32)
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAnimatedInteger__baseVal
    fn get_base_or_anim_value(&self) -> i32 {
        // 1. Let value be the value of the reflected attribute (using the attribute's initial value if it is not
        //    present or invalid).
        // 2. If the reflected attribute is defined to take an integer followed by an optional second integer, then:
        if self.supports_second_value {
            let (first, second) = self.integer_pair();

            // 1. If this SVGAnimatedInteger object reflects the first integer, then return the first value in value.
            if self.value_represented == ValueRepresented::First {
                return first;
            }

            // 2. Otherwise, this SVGAnimatedInteger object reflects the second integer. Return the second value in
            //    value if it has been explicitly specified, and if not, return the implicit value as described in the
            //    definition of the attribute.
            return second;
        }

        // 3. Otherwise, the reflected attribute is defined to take a single integer value. Return value.
        parse_svg_integer(&self.attribute_value().to_utf16()).unwrap_or(self.initial_value)
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAnimatedInteger__baseVal
    pub(crate) fn base_val(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
        // On getting baseVal or animVal, the following steps are run:
        Ok(self.get_base_or_anim_value())
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAnimatedInteger__baseVal
    pub(crate) fn set_base_val(&self, _: &BrandedCallContext<'_>, new_value: i32) -> WebIdlResult<()> {
        // 1. Let value be the value being assigned to baseVal.
        let value = new_value;

        // 2. Let new be a list of integers.
        let mut new = Vec::with_capacity(2);

        // 3. If the reflected attribute is defined to take an integer followed by an optional second integer, then:
        if self.supports_second_value {
            // 1. Let current be the value of the reflected attribute (using the attribute's initial value if it is not
            //    present or invalid).
            // 2. Let first be the first integer in current.
            // 3. Let second be the second integer in current if it has been explicitly specified, and if not, the
            //    implicit value as described in the definition of the attribute.
            let (mut first, mut second) = self.integer_pair();

            // 4. If this SVGAnimatedInteger object reflects the first integer, then set first to value. Otherwise, set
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
        // 4. Otherwise, the reflected attribute is defined to take a single integer value. Append value to new.
        else {
            new.push(value);
        }

        // 5. Set the content attribute to a string consisting of each integer in new serialized to an implementation
        //    specific string that, if parsed as an <number> using CSS syntax, would return that integer, joined and
        //    separated by a single U+0020 SPACE character.
        let new_attribute_value = new.iter().map(i32::to_string).collect::<Vec<_>>().join(" ");
        self.element.set_attribute_value(
            &self.reflected_attribute,
            Utf16String::from_ascii(new_attribute_value.as_bytes()),
        );
        Ok(())
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAnimatedInteger__animVal
    pub(crate) fn anim_val(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
        // On getting baseVal or animVal, the following steps are run:
        Ok(self.get_base_or_anim_value())
    }
}
