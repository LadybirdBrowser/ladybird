/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SVGAnimatedInteger, https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedInteger

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::Trace;
use libweb_rust::{parse_svg_integer, parse_svg_order};

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Ref, Wrappable, allocate, cell_from_abi};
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

// INTEROP: Chromium and WebKit reject non-positive order dimensions in markup, but all three engines
//          preserve them when set through baseVal. Both components share the pair until the attribute changes.
#[derive(Trace)]
enum Source {
    Single,
    First(#[gc(untraced)] Cell<Option<(i32, i32)>>),
    Second(Ref<SVGAnimatedInteger>),
}

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedInteger
#[derive(Trace)]
pub(crate) struct SVGAnimatedInteger {
    element: CppElement,
    #[gc(untraced)]
    reflected_attribute: Utf16FlyString,
    initial_value: i32,
    source: Source,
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
            (second_value == Some(ValueRepresented::First)).then_some(synchronize_cell),
            |vm, element, reflected_attribute| {
                let source = match second_value {
                    None => Source::Single,
                    Some(ValueRepresented::First) => Source::First(Cell::new(None)),
                    Some(ValueRepresented::Second) => Source::Second(Self::reflect(
                        this,
                        attribute,
                        initial_value,
                        Some(ValueRepresented::First),
                    )),
                };
                allocate(vm, |_| Self {
                    element,
                    reflected_attribute,
                    initial_value,
                    source,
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

    fn integer_pair(&self) -> Option<(i32, i32)> {
        let explicit = match &self.source {
            Source::Single => return None,
            Source::Second(first) => return first.integer_pair(),
            Source::First(explicit) => explicit,
        };
        if let Some(pair) = explicit.get() {
            return Some(pair);
        }

        // INTEROP: Chromium and WebKit parse order as a pair of SVG numbers and truncate each to an integer.
        let initial = (self.initial_value, self.initial_value);
        let Some((first, second)) = parse_svg_order(self.attribute_value().as_units()) else {
            return Some(initial);
        };
        let second = second.unwrap_or(first);
        if first < 1.0 || second < 1.0 {
            return Some(initial);
        }
        Some((first as i32, second as i32))
    }

    fn set_explicit_pair(&self, pair: Option<(i32, i32)>) {
        match &self.source {
            Source::Single => (),
            Source::First(explicit) => explicit.set(pair),
            Source::Second(first) => first.set_explicit_pair(pair),
        }
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAnimatedInteger__baseVal
    fn get_base_or_anim_value(&self) -> i32 {
        // 1. Let value be the value of the reflected attribute (using the attribute's initial value if it is not
        //    present or invalid).
        // 2. If the reflected attribute is defined to take an integer followed by an optional second integer, then:
        if let Some((first, second)) = self.integer_pair() {
            // 1. If this SVGAnimatedInteger object reflects the first integer, then return the first value in value.
            if matches!(self.source, Source::First(_)) {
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
        let mut new = None;

        // 3. If the reflected attribute is defined to take an integer followed by an optional second integer, then:
        if let Some((mut first, mut second)) = self.integer_pair() {
            // 1. Let current be the value of the reflected attribute (using the attribute's initial value if it is not
            //    present or invalid).
            // 2. Let first be the first integer in current.
            // 3. Let second be the second integer in current if it has been explicitly specified, and if not, the
            //    implicit value as described in the definition of the attribute.

            // 4. If this SVGAnimatedInteger object reflects the first integer, then set first to value. Otherwise, set
            //    second to value.
            if matches!(self.source, Source::First(_)) {
                first = value;
            } else {
                second = value;
            }

            // 5. Append first to new.
            // 6. Append second to new.
            new = Some((first, second));
        }
        // 4. Otherwise, the reflected attribute is defined to take a single integer value. Append value to new.
        let new_attribute_value = match new {
            Some((first, second)) => format!("{first} {second}"),
            None => value.to_string(),
        };

        // 5. Set the content attribute to a string consisting of each integer in new serialized to an implementation
        //    specific string that, if parsed as an <number> using CSS syntax, would return that integer, joined and
        //    separated by a single U+0020 SPACE character.
        self.element.set_attribute_value(
            &self.reflected_attribute,
            Utf16String::from_ascii(new_attribute_value.as_bytes()),
        );
        self.set_explicit_pair(new);
        Ok(())
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAnimatedInteger__animVal
    pub(crate) fn anim_val(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
        // On getting baseVal or animVal, the following steps are run:
        Ok(self.get_base_or_anim_value())
    }
}

fn synchronize_cell(cell: NonNull<c_void>) {
    // SAFETY: The element passes the cell of an SVGAnimatedInteger that it keeps.
    let integer = unsafe { cell_from_abi::<SVGAnimatedInteger>(cell.as_ptr()) };
    integer.set_explicit_pair(None);
}
