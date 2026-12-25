/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#domstringlist

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;

#[derive(Trace)]
pub(crate) struct DOMStringList {
    strings: Vec<Utf16String>,
}

impl Wrappable for DOMStringList {}

impl DOMStringList {
    pub(crate) fn create(vm: &Vm, strings: Vec<Utf16String>) -> Ref<Self> {
        allocate(vm, |_| Self { strings })
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-domstringlist-length
    pub(crate) fn length(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        // The length getter steps are to return this's associated list's size.
        Ok(u32::try_from(self.strings.len()).expect("a DOMStringList has fewer than 2^32 strings"))
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-domstringlist-item
    pub(crate) fn item(&self, _: &BrandedCallContext<'_>, index: u32) -> WebIdlResult<Option<Utf16String>> {
        // The item(index) method steps are to return the indexth item in this's associated list, or null if index
        // plus one is greater than this's associated list's size.
        Ok(self.strings.get(index as usize).cloned())
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-domstringlist-contains
    pub(crate) fn contains(&self, _: &BrandedCallContext<'_>, string: Utf16String) -> WebIdlResult<bool> {
        // The contains(string) method steps are to return true if this's associated list contains string, and
        // false otherwise.
        Ok(self.strings.contains(&string))
    }
}
