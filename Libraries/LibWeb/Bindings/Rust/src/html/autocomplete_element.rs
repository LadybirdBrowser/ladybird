/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The autocomplete IDL attribute of the input, select and textarea elements,
//! https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-fe-autocomplete

use core::sync::atomic::{AtomicUsize, Ordering};

use ak::{Utf16FlyString, Utf16String};
use libweb_rust::dom::bindings::{self as dom_bindings, ReflectedAttribute};

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::BrandedCallContext;

/// The raw word of the interned local name of the autocomplete content attribute, which is not a short string, and so
/// is interned on first use and never released.
static AUTOCOMPLETE_ATTRIBUTE: AtomicUsize = AtomicUsize::new(0);

/// The autocomplete content attribute.
#[inline(always)]
fn autocomplete_attribute() -> ReflectedAttribute {
    let raw = AUTOCOMPLETE_ATTRIBUTE.load(Ordering::Relaxed);
    if raw != 0 {
        // SAFETY: The raw word is that of a ReflectedAttribute, which is never released.
        return unsafe { ReflectedAttribute::from_raw(raw) };
    }
    let attribute = ReflectedAttribute::leak(Utf16FlyString::from_utf8("autocomplete"));
    AUTOCOMPLETE_ATTRIBUTE.store(attribute.raw(), Ordering::Relaxed);
    attribute
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-fe-autocomplete
pub(crate) fn autocomplete(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live input, select or textarea element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::autocomplete(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-fe-autocomplete
pub(crate) fn set_autocomplete(this: &DomNode, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    // The autocomplete IDL attribute [...] on setting, must reflect the content attribute of the same name.
    // SAFETY: The node is a live element, and the bindings run on the main thread.
    unsafe { dom_bindings::set_reflected_attribute(this.cell(), autocomplete_attribute(), value) };
    Ok(())
}
