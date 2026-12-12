/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of CharacterData that are implemented in Rust, https://dom.spec.whatwg.org/#interface-characterdata

use ak::Utf16String;
use libweb_rust::dom::bindings as dom_bindings;

pub(crate) use super::node::{
    after, after_html, after_html_unsafe, before, before_html, before_html_unsafe, next_element_sibling,
    previous_element_sibling, remove, replace_with, replace_with_html, replace_with_html_unsafe,
};
use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::{DomNode, dom_exception};
use crate::bindings::world::BrandedCallContext;

/// https://dom.spec.whatwg.org/#dom-characterdata-data
#[inline(always)]
pub(crate) fn data(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live CharacterData node, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::character_data_data(this.cell()) })
}

/// https://dom.spec.whatwg.org/#dom-characterdata-data
#[inline(always)]
pub(crate) fn set_data(this: &DomNode, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    // The data setter steps are to replace data with node this, offset 0, count this’s length, and data the given
    // value.
    // NB: Replacing all of the data throws nothing, and the node's data then shares the given value.
    // SAFETY: The node is a live CharacterData node, and the bindings run on the main thread.
    unsafe {
        let length = dom_bindings::character_data_length_in_code_units(this.cell());
        let replaced = dom_bindings::replace_data(this.cell(), 0, length, &value, true);
        debug_assert!(replaced, "replacing all of the data throws nothing");
    }
    Ok(())
}

/// https://dom.spec.whatwg.org/#concept-cd-replace
#[inline(always)]
fn replace_data_of(this: &DomNode, offset: usize, count: usize, data: &Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live CharacterData node, and the bindings run on the main thread.
    if !unsafe { dom_bindings::replace_data(this.cell(), offset, count, data, false) } {
        return Err(dom_exception("IndexSizeError", "Replacement offset out of range."));
    }
    Ok(())
}

/// https://dom.spec.whatwg.org/#dom-characterdata-substringdata
#[inline(always)]
pub(crate) fn substring_data(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    offset: u32,
    count: u32,
) -> WebIdlResult<Utf16String> {
    // The substringData(offset, count) method steps are to return the result of running substring data with node
    // this, offset offset, and count count.
    // SAFETY: The node is a live CharacterData node, and the bindings run on the main thread.
    unsafe { dom_bindings::substring_data(this.cell(), offset as usize, count as usize) }
        .ok_or_else(|| dom_exception("IndexSizeError", "Substring offset out of range."))
}

/// https://dom.spec.whatwg.org/#dom-characterdata-appenddata
#[inline(always)]
pub(crate) fn append_data(this: &DomNode, _: &BrandedCallContext<'_>, data: Utf16String) -> WebIdlResult<()> {
    // The appendData(data) method steps are to replace data with node this, offset this’s length, count 0, and data
    // data.
    // SAFETY: The node is a live CharacterData node, and the bindings run on the main thread.
    let length = unsafe { dom_bindings::character_data_length_in_code_units(this.cell()) };
    replace_data_of(this, length, 0, &data)
}

/// https://dom.spec.whatwg.org/#dom-characterdata-insertdata
#[inline(always)]
pub(crate) fn insert_data(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    offset: u32,
    data: Utf16String,
) -> WebIdlResult<()> {
    // The insertData(offset, data) method steps are to replace data with node this, offset offset, count 0, and data
    // data.
    replace_data_of(this, offset as usize, 0, &data)
}

/// https://dom.spec.whatwg.org/#dom-characterdata-deletedata
#[inline(always)]
pub(crate) fn delete_data(this: &DomNode, _: &BrandedCallContext<'_>, offset: u32, count: u32) -> WebIdlResult<()> {
    // The deleteData(offset, count) method steps are to replace data with node this, offset offset, count count, and
    // data the empty string.
    replace_data_of(this, offset as usize, count as usize, &Utf16String::default())
}

/// https://dom.spec.whatwg.org/#dom-characterdata-replacedata
#[inline(always)]
pub(crate) fn replace_data(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    offset: u32,
    count: u32,
    data: Utf16String,
) -> WebIdlResult<()> {
    // The replaceData(offset, count, data) method steps are to replace data with node this, offset offset, count
    // count, and data data.
    replace_data_of(this, offset as usize, count as usize, &data)
}

/// https://dom.spec.whatwg.org/#dom-characterdata-length
#[inline(always)]
pub(crate) fn length_in_utf16_code_units(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
    // SAFETY: The node is a live CharacterData node, and the bindings run on the main thread.
    let length = unsafe { dom_bindings::character_data_length_in_code_units(this.cell()) };
    // The length getter steps are to return this’s length.
    // NB: The bindings return the length as an unsigned long, as the C++ ones did.
    Ok(length as u32)
}
