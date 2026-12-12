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

fn name_part(this: &DomNode, cx: &BrandedCallContext<'_>, part: AttrNamePart) -> Option<Utf16String> {
    dom_bindings::attr_name_part(cx, this.cell(), part).map(Utf16String::from)
}

/// https://dom.spec.whatwg.org/#dom-attr-namespaceuri
pub(crate) fn namespace_uri(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<Utf16String>> {
    Ok(name_part(this, cx, AttrNamePart::Namespace))
}

/// https://dom.spec.whatwg.org/#dom-attr-prefix
pub(crate) fn prefix(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<Utf16String>> {
    Ok(name_part(this, cx, AttrNamePart::Prefix))
}

/// https://dom.spec.whatwg.org/#dom-attr-localname
pub(crate) fn local_name(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(name_part(this, cx, AttrNamePart::LocalName).expect("an Attr node has a local name"))
}

/// https://dom.spec.whatwg.org/#dom-attr-name
pub(crate) fn name(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(name_part(this, cx, AttrNamePart::QualifiedName).expect("an Attr node has a qualified name"))
}

/// https://dom.spec.whatwg.org/#dom-attr-ownerelement
#[inline(always)]
pub(crate) fn owner_element(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is wrapped before anything calls into C++.
    let element = unsafe { dom_bindings::attr_owner_element(cx, this.cell()) };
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
pub(crate) fn value(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // The value getter steps are to return this’s value.
    Ok(dom_bindings::attr_value(cx, this.cell()))
}

/// https://dom.spec.whatwg.org/#dom-attr-value
#[inline(always)]
pub(crate) fn set_value(this: &DomNode, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    let mut exception = HookException::new();
    if !dom_bindings::set_attr_value(cx, this.cell(), value, &mut exception) {
        return Err(hook_exception(cx.vm(), &mut exception));
    }
    Ok(())
}
