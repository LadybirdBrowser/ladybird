/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SVGStringList, https://svgwg.org/svg2-draft/types.html#InterfaceSVGStringList

use core::ffi::c_void;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{Trace, Vm};

use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::lent_string::LentUtf16String;
use crate::dom::element::CppElement;
use crate::svg::svg_list::{SVGList, SVGListInterface, svg_list_members};

/// How the reflected attribute separates its strings.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Separator {
    Comma,
    Whitespace,
}

fn is_ascii_whitespace(unit: u16) -> bool {
    matches!(unit, 0x09 | 0x0a | 0x0c | 0x0d | 0x20)
}

/// The strings of the value of an attribute whose strings are separated as `separator` says.
fn parse(input: &Utf16String, separator: Separator) -> Vec<Utf16String> {
    match input.as_units() {
        ak::Utf16StringUnits::Ascii(units) | ak::Utf16StringUnits::Latin1(units) => {
            parse_units(units, separator, Utf16String::from_latin1)
        }
        ak::Utf16StringUnits::Utf16(units) => parse_units(units, separator, Utf16String::from_utf16),
    }
}

fn parse_units<T: Copy + Into<u16>>(
    input: &[T],
    separator: Separator,
    to_string: impl Fn(&[T]) -> Utf16String,
) -> Vec<Utf16String> {
    let is_whitespace = |unit: &T| is_ascii_whitespace((*unit).into());
    if separator == Separator::Whitespace {
        // https://infra.spec.whatwg.org/#split-on-ascii-whitespace
        return input
            .split(is_whitespace)
            .filter(|token| !token.is_empty())
            .map(to_string)
            .collect();
    }

    // https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#comma-separated-tokens
    // A set of comma-separated tokens is a string containing zero or more tokens each separated from the next by a
    // single U+002C COMMA character (,), where tokens consist of any string of zero or more characters, neither
    // beginning nor ending with ASCII whitespace, nor containing any U+002C COMMA characters (,), and optionally
    // surrounded by ASCII whitespace.
    // NB: This strictly splits the string on commas, and strips the ASCII whitespace around each token.
    input
        .split(|unit| (*unit).into() == u16::from(b','))
        .map(|token| {
            let start = token
                .iter()
                .position(|unit| !is_whitespace(unit))
                .unwrap_or(token.len());
            let end = token
                .iter()
                .rposition(|unit| !is_whitespace(unit))
                .map_or(start, |end| end + 1);
            to_string(&token[start..end])
        })
        .collect()
}

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGStringList
#[derive(Trace)]
pub(crate) struct SVGStringList {
    list: SVGList<Utf16String>,
    #[gc(untraced)]
    separator: Separator,
}

impl Wrappable for SVGStringList {}

impl SVGListInterface for SVGStringList {
    type Item = Utf16String;

    fn list(&self) -> &SVGList<Utf16String> {
        &self.list
    }

    fn serialize(&self, _: &Vm, items: &[Utf16String]) -> Utf16String {
        // a DOMString: The string is the DOMString's value itself.
        // AD-HOC: Strings of an attribute that is a set of comma-separated tokens are joined with commas instead, so
        //         that parsing the attribute again returns the same list.
        let separator: &[u16] = if self.separator == Separator::Comma {
            &[0x2c, 0x20]
        } else {
            &[0x20]
        };
        let mut serialization = Vec::new();
        for (index, item) in items.iter().enumerate() {
            if index > 0 {
                serialization.extend_from_slice(separator);
            }
            serialization.extend_from_slice(&item.to_utf16());
        }
        Utf16String::from_utf16(&serialization)
    }
}

impl SVGStringList {
    svg_list_members!(Utf16String);

    // https://svgwg.org/svg2-draft/types.html#TermSynchronizeList
    fn synchronize(&self, vm: &Vm) {
        // NB: The list does not need to be synchronized with a value that it has just reserialized itself.
        if self.list.is_reserializing() {
            return;
        }

        // 1. Let value be the base value of the reflected content attribute (using the attribute's initial value if it
        //    is not present or invalid).
        // NB: The initial value of every attribute reflected by an SVGStringList is the empty list.
        let value = self.list.element().get_attribute(self.list.reflected_attribute());

        // 5. Otherwise, the list element type is DOMString:
        //    1. Replace the list with a new list consisting of the values in value.
        let items = value.map_or_else(Vec::new, |value| parse(&value, self.separator));
        self.list.replace_items(vm, items);
    }
}

/// A new SVGStringList that reflects the attribute of the element with the name, a raw AK::Utf16String that C++ hands
/// over, whose strings are separated as `separator` says.
///
/// # Safety
///
/// `element` must be a live SVGElement.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_svg_string_list_create(
    vm: &Vm,
    element: *mut c_void,
    reflected_attribute: Utf16String,
    separator: Separator,
) -> *mut c_void {
    // SAFETY: The caller passes a live element.
    let element = unsafe { CppElement::from_raw(element) };
    let list: Ref<SVGStringList> = allocate(vm, |_| SVGStringList {
        list: SVGList::new(element, Utf16FlyString::from_utf16_string(&reflected_attribute), false),
        separator,
    });
    list.synchronize(vm);
    cell_into_abi(list)
}

/// https://svgwg.org/svg2-draft/types.html#SynchronizingReflectedValues
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_svg_string_list_synchronize(vm: &Vm, list: &InterfaceCell) {
    list.implementation::<SVGStringList>().synchronize(vm);
}

/// Calls `callback` with each string of the value, an attribute value whose strings are separated as `separator` says,
/// as a raw AK::Utf16String that the callback adopts.
///
/// # Safety
///
/// `context` must be valid for `callback`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_svg_string_list_parse(
    value: LentUtf16String<'_>,
    separator: Separator,
    context: *mut c_void,
    callback: unsafe extern "C" fn(*mut c_void, usize),
) {
    for string in parse(&value.to_utf16_string(), separator) {
        // SAFETY: The caller passes a context that is valid for the callback.
        unsafe { callback(context, string.into_raw()) };
    }
}
