/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of NamedNodeMap, https://dom.spec.whatwg.org/#interface-namednodemap

use ak::Utf16String;
use libjs_rust::api::{utf16_formatted, wrappable_of};
use libweb_rust::dom::bindings::{self as dom_bindings, HookException, SetAnAttributeResult};
use libweb_rust::dom::node::NodeCell;

use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::{DomNode, dom_exception, hook_exception};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};

/// The element whose attribute list the map is, https://dom.spec.whatwg.org/#concept-namednodemap-element
#[inline(always)]
fn element(this: &CppInterface) -> &NodeCell {
    let map = wrappable_of(&this.wrapper()).expect("a wrapper of a NamedNodeMap wraps one");
    // SAFETY: The wrapper keeps the map alive, and the bindings run on the main thread.
    unsafe { dom_bindings::named_node_map_element(map) }
}

/// The Attr node that the cell is, which the element's NamedNodeMap keeps alive.
#[inline(always)]
fn attr_node(cell: &NodeCell) -> DomNode {
    // SAFETY: The entry points of libweb_rust return live nodes.
    unsafe { DomNode::from_cell(cell) }
}

/// https://dom.spec.whatwg.org/#dom-namednodemap-length
pub(crate) fn length(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
    // The length getter steps are to return the attribute list’s size.
    // SAFETY: The element is live, and the bindings run on the main thread.
    let size = unsafe { dom_bindings::attribute_list_size(element(this)) };
    Ok(u32::try_from(size).unwrap_or(u32::MAX))
}

/// https://dom.spec.whatwg.org/#dom-namednodemap-item
pub(crate) fn item(this: &CppInterface, _: &BrandedCallContext<'_>, index: u32) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The element is live and has the map, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::named_node_map_item(element(this), index) }.map(attr_node))
}

/// https://dom.spec.whatwg.org/#dom-namednodemap-getnameditem
pub(crate) fn get_named_item(
    this: &CppInterface,
    _: &BrandedCallContext<'_>,
    qualified_name: Utf16String,
) -> WebIdlResult<Option<DomNode>> {
    // The getNamedItem(qualifiedName) method steps are to return the result of getting an attribute given qualifiedName
    // and element.
    // SAFETY: The element is live and has the map, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::get_attribute_node(element(this), &qualified_name) }.map(attr_node))
}

/// https://dom.spec.whatwg.org/#dom-namednodemap-getnameditemns
pub(crate) fn get_named_item_ns(
    this: &CppInterface,
    _: &BrandedCallContext<'_>,
    namespace: Option<Utf16String>,
    local_name: Utf16String,
) -> WebIdlResult<Option<DomNode>> {
    // The getNamedItemNS(namespace, localName) method steps are to return the result of getting an attribute given
    // namespace, localName, and element.
    // SAFETY: The element is live and has the map, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::get_attribute_node_ns(element(this), namespace.as_ref(), &local_name) }.map(attr_node))
}

/// https://dom.spec.whatwg.org/#dom-namednodemap-setnameditem
pub(crate) fn set_named_item(
    this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    attr: DomNode,
) -> WebIdlResult<Option<DomNode>> {
    // The setNamedItem(attr) and setNamedItemNS(attr) method steps are to return the result of setting an attribute
    // given attr and element.
    let mut exception = HookException::new();
    // SAFETY: The nodes are live, the element has the map, the slot holds no exception, and the bindings run on the
    //         main thread.
    match unsafe { dom_bindings::set_attribute_node(element(this), attr.cell(), &mut exception) } {
        Ok(old_attr) => Ok(old_attr.map(attr_node)),
        Err(SetAnAttributeResult::InUseAttribute) => Err(dom_exception(
            "InUseAttributeError",
            "Attribute must not already be in use",
        )),
        Err(SetAnAttributeResult::Thrown) => Err(hook_exception(cx.vm(), &mut exception)),
        Err(SetAnAttributeResult::Done) => unreachable!("setting an attribute that ends returns the old attribute"),
    }
}

/// https://dom.spec.whatwg.org/#dom-namednodemap-setnameditemns
pub(crate) fn set_named_item_ns(
    this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    attr: DomNode,
) -> WebIdlResult<Option<DomNode>> {
    set_named_item(this, cx, attr)
}

/// https://dom.spec.whatwg.org/#dom-namednodemap-removenameditem
pub(crate) fn remove_named_item(
    this: &CppInterface,
    _: &BrandedCallContext<'_>,
    qualified_name: Utf16String,
) -> WebIdlResult<DomNode> {
    // 1. Let attr be the result of removing an attribute given qualifiedName and element.
    // SAFETY: The element is live and has the map, and the bindings run on the main thread.
    let attr = unsafe { dom_bindings::remove_attribute_node_by_name(element(this), &qualified_name) };

    // 2. If attr is null, then throw a "NotFoundError" DOMException.
    let Some(attr) = attr else {
        return Err(Exception::Dom(
            "NotFoundError",
            utf16_formatted("Attribute with name '{}' not found", &[&qualified_name]),
        ));
    };

    // 3. Return attr.
    Ok(attr_node(attr))
}

/// https://dom.spec.whatwg.org/#dom-namednodemap-removenameditemns
pub(crate) fn remove_named_item_ns(
    this: &CppInterface,
    _: &BrandedCallContext<'_>,
    namespace: Option<Utf16String>,
    local_name: Utf16String,
) -> WebIdlResult<DomNode> {
    // 1. Let attr be the result of removing an attribute given namespace, localName, and element.
    // SAFETY: The element is live and has the map, and the bindings run on the main thread.
    let attr = unsafe {
        dom_bindings::remove_attribute_node_by_namespace_and_local_name(element(this), namespace.as_ref(), &local_name)
    };

    // 2. If attr is null, then throw a "NotFoundError" DOMException.
    let Some(attr) = attr else {
        // NB: The message names a null namespace as AK formats an empty Optional.
        let namespace = namespace.unwrap_or_else(|| Utf16String::from_utf8("None"));
        return Err(Exception::Dom(
            "NotFoundError",
            utf16_formatted(
                "Attribute with namespace '{}' and local name '{}' not found",
                &[&namespace, &local_name],
            ),
        ));
    };

    // 3. Return attr.
    Ok(attr_node(attr))
}
