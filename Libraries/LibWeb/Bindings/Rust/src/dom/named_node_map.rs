/*
 * Copyright (c) 2021, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Alexander Narsudinov <a.narsudinov@gmail.com>
 * Copyright (c) 2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! NamedNodeMap, https://dom.spec.whatwg.org/#interface-namednodemap

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{Trace, utf16_formatted};
use libweb_rust::dom::bindings::{
    self as dom_bindings, HookException, NAMED_NODE_MAP_CORE_OFFSET, NamedNodeMapCore, SetAnAttributeResult,
};
use libweb_rust::dom::node::NodeCell;

use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::dom_node::{dom_exception, hook_exception, wrap_node};
use crate::bindings::interface::{Wrappable, Wrapped, allocate, cell_into_abi};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::node::node_of;
use crate::dom::node_iterator::node_of_wrapper;

fn attr_to_js(cx: &BrandedCallContext<'_>, attr: &NodeCell) -> CppInterface {
    // SAFETY: The wrapper is a wrapper of an Attr.
    unsafe { CppInterface::from_wrapper(wrap_node(cx, node_of(attr))) }
}

// https://dom.spec.whatwg.org/#interface-namednodemap
#[derive(Trace)]
#[repr(C)]
pub(crate) struct NamedNodeMap {
    core: NamedNodeMapCore,
}

const _: () = assert!(Wrapped::<NamedNodeMap>::IMPLEMENTATION_OFFSET_IN_CELL == NAMED_NODE_MAP_CORE_OFFSET);

impl Wrappable for NamedNodeMap {
    // AD-HOC: DOM lists only lowercase property names for HTML elements in HTML documents, but sites also read
    //         attributes by mixed-case names. Apply the same lookup as getNamedItem() when looking up a single property.
    fn is_supported_property_name(&self, cx: &BrandedCallContext<'_>, name: &Utf16String) -> Option<bool> {
        Some(dom_bindings::has_attribute(cx, self.element(), name))
    }
}

impl NamedNodeMap {
    // https://dom.spec.whatwg.org/#concept-namednodemap-element
    #[inline(always)]
    fn element(&self) -> &NodeCell {
        dom_bindings::named_node_map_element(&self.core)
    }

    // https://dom.spec.whatwg.org/#ref-for-dfn-supported-property-names%E2%91%A0
    pub(crate) fn supported_property_names(&self, cx: &BrandedCallContext<'_>) -> Vec<Utf16String> {
        dom_bindings::named_node_map_supported_property_names(cx, self.element())
            .into_iter()
            .map(Utf16String::from)
            .collect()
    }

    // https://dom.spec.whatwg.org/#dom-namednodemap-length
    pub(crate) fn length(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        // The length getter steps are to return the attribute list’s size.
        let size = dom_bindings::attribute_list_size(cx, self.element());
        Ok(u32::try_from(size).expect("an attribute list stores its size as a u32"))
    }

    // https://dom.spec.whatwg.org/#dom-namednodemap-item
    pub(crate) fn item(&self, cx: &BrandedCallContext<'_>, index: u32) -> WebIdlResult<Option<CppInterface>> {
        // SAFETY: The node is wrapped before anything calls into C++.
        Ok(unsafe { dom_bindings::named_node_map_item(cx, self.element(), index) }.map(|attr| attr_to_js(cx, attr)))
    }

    // https://dom.spec.whatwg.org/#dom-namednodemap-getnameditem
    pub(crate) fn get_named_item(
        &self,
        cx: &BrandedCallContext<'_>,
        qualified_name: Utf16String,
    ) -> WebIdlResult<Option<CppInterface>> {
        // The getNamedItem(qualifiedName) method steps are to return the result of getting an attribute given
        // qualifiedName and element.
        // SAFETY: The node is wrapped before anything calls into C++.
        Ok(
            unsafe { dom_bindings::get_attribute_node(cx, self.element(), &qualified_name) }
                .map(|attr| attr_to_js(cx, attr)),
        )
    }

    // https://dom.spec.whatwg.org/#dom-namednodemap-getnameditemns
    pub(crate) fn get_named_item_ns(
        &self,
        cx: &BrandedCallContext<'_>,
        namespace: Option<Utf16String>,
        local_name: Utf16String,
    ) -> WebIdlResult<Option<CppInterface>> {
        // The getNamedItemNS(namespace, localName) method steps are to return the result of getting an attribute given
        // namespace, localName, and element.
        // SAFETY: The node is wrapped before anything calls into C++.
        Ok(
            unsafe { dom_bindings::get_attribute_node_ns(cx, self.element(), namespace.as_ref(), &local_name) }
                .map(|attr| attr_to_js(cx, attr)),
        )
    }

    // https://dom.spec.whatwg.org/#dom-namednodemap-setnameditem
    pub(crate) fn set_named_item(
        &self,
        cx: &BrandedCallContext<'_>,
        attr: CppInterface,
    ) -> WebIdlResult<Option<CppInterface>> {
        // The setNamedItem(attr) and setNamedItemNS(attr) method steps are to return the result of setting an attribute
        // given attr and element.
        let attr = node_of_wrapper(attr);
        let mut exception = HookException::new();
        // SAFETY: The node is wrapped before anything calls into C++.
        match unsafe { dom_bindings::set_attribute_node(cx, self.element(), attr.cell(), &mut exception) } {
            Ok(old_attr) => Ok(old_attr.map(|attr| attr_to_js(cx, attr))),
            Err(SetAnAttributeResult::InUseAttribute) => Err(dom_exception(
                "InUseAttributeError",
                "Attribute must not already be in use",
            )),
            Err(SetAnAttributeResult::Thrown) => Err(hook_exception(cx.vm(), &mut exception)),
            Err(SetAnAttributeResult::Done) => unreachable!("setting an attribute that ends returns the old attribute"),
        }
    }

    // https://dom.spec.whatwg.org/#dom-namednodemap-setnameditemns
    pub(crate) fn set_named_item_ns(
        &self,
        cx: &BrandedCallContext<'_>,
        attr: CppInterface,
    ) -> WebIdlResult<Option<CppInterface>> {
        self.set_named_item(cx, attr)
    }

    // https://dom.spec.whatwg.org/#dom-namednodemap-removenameditem
    pub(crate) fn remove_named_item(
        &self,
        cx: &BrandedCallContext<'_>,
        qualified_name: Utf16String,
    ) -> WebIdlResult<CppInterface> {
        // 1. Let attr be the result of removing an attribute given qualifiedName and element.
        // SAFETY: The node is wrapped before anything calls into C++.
        let attr = unsafe { dom_bindings::remove_attribute_node_by_name(cx, self.element(), &qualified_name) };

        // 2. If attr is null, then throw a "NotFoundError" DOMException.
        let Some(attr) = attr else {
            return Err(Exception::Dom(
                "NotFoundError",
                utf16_formatted("Attribute with name '{}' not found", &[&qualified_name]),
            ));
        };

        // 3. Return attr.
        Ok(attr_to_js(cx, attr))
    }

    // https://dom.spec.whatwg.org/#dom-namednodemap-removenameditemns
    pub(crate) fn remove_named_item_ns(
        &self,
        cx: &BrandedCallContext<'_>,
        namespace: Option<Utf16String>,
        local_name: Utf16String,
    ) -> WebIdlResult<CppInterface> {
        // 1. Let attr be the result of removing an attribute given namespace, localName, and element.
        // SAFETY: The node is wrapped before anything calls into C++.
        let attr = unsafe {
            dom_bindings::remove_attribute_node_by_namespace_and_local_name(
                cx,
                self.element(),
                namespace.as_ref(),
                &local_name,
            )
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
        Ok(attr_to_js(cx, attr))
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_named_node_map_create(element: &LentCppCell<cpp_class::Element>) -> *mut c_void {
    let vm = element.vm();
    // SAFETY: A lent element is a live node, whose cell the reference is.
    let element = unsafe { &*core::ptr::from_ref(element).cast::<NodeCell>() };
    cell_into_abi(allocate(vm, |_| NamedNodeMap {
        core: NamedNodeMapCore::new(element),
    }))
}
