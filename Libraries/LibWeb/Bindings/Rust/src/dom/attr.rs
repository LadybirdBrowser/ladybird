/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of Attr that are implemented in Rust, https://dom.spec.whatwg.org/#interface-attr

use ak::Utf16String;
use libweb_rust::dom::bindings::{self as dom_bindings, AttrNamePart, HookException};

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::{DomNode, hook_exception};
use crate::bindings::world::BrandedCallContext;

fn name_part(this: &DomNode, part: AttrNamePart) -> Option<Utf16String> {
    // SAFETY: The node is a live Attr node, and the bindings run on the main thread.
    unsafe { dom_bindings::attr_name_part(this.cell(), part) }.map(Utf16String::from)
}

/// https://dom.spec.whatwg.org/#dom-attr-namespaceuri
pub(crate) fn namespace_uri(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Utf16String>> {
    Ok(name_part(this, AttrNamePart::Namespace))
}

/// https://dom.spec.whatwg.org/#dom-attr-prefix
pub(crate) fn prefix(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Utf16String>> {
    Ok(name_part(this, AttrNamePart::Prefix))
}

/// https://dom.spec.whatwg.org/#dom-attr-localname
pub(crate) fn local_name(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(name_part(this, AttrNamePart::LocalName).expect("an Attr node has a local name"))
}

/// https://dom.spec.whatwg.org/#dom-attr-name
pub(crate) fn name(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(name_part(this, AttrNamePart::QualifiedName).expect("an Attr node has a qualified name"))
}

/// https://dom.spec.whatwg.org/#dom-attr-ownerelement
#[inline(always)]
pub(crate) fn owner_element(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is a live Attr node, and the bindings run on the main thread.
    let element = unsafe { dom_bindings::attr_owner_element(this.cell()) };
    // SAFETY: An Attr node keeps its element alive.
    Ok(element.map(|element| unsafe { DomNode::from_cell(element) }))
}

/// https://dom.spec.whatwg.org/#dom-attr-specified
pub(crate) fn specified(_: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    // The specified getter steps are to return true.
    Ok(true)
}

/// https://dom.spec.whatwg.org/#dom-attr-value
#[inline(always)]
pub(crate) fn value(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // The value getter steps are to return this’s value.
    // SAFETY: The node is a live Attr node, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::attr_value(this.cell()) })
}

/// https://dom.spec.whatwg.org/#dom-attr-value
#[inline(always)]
pub(crate) fn set_value(this: &DomNode, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    let mut exception = HookException::new();
    // SAFETY: The node is a live Attr node, the slot holds no exception, and the bindings run on the main thread.
    if !unsafe { dom_bindings::set_attr_value(this.cell(), value, &mut exception) } {
        return Err(hook_exception(cx.vm(), &mut exception));
    }
    Ok(())
}
