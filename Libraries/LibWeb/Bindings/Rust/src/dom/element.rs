/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of Element that are implemented in Rust, https://dom.spec.whatwg.org/#interface-element

use core::ffi::c_void;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{Gc, MarkedVec, Object, Trace};

pub(crate) use super::node::{
    after, append, before, child_element_count, first_element_child, last_element_child, next_element_sibling, prepend,
    previous_element_sibling, remove, replace_children, replace_with,
};
use crate::animations::animatable::{self, GetAnimationsOptions, UnrestrictedDoubleOrKeyframeAnimationOptions};
use crate::animations::animation::AnyAnimation;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::dom_node::DomNode;
use crate::bindings::{CallContext, WebIdlResult};
use libweb_rust::dom::attributes;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::qualified_name;

/// https://dom.spec.whatwg.org/#concept-element
#[derive(Clone, Trace)]
pub(crate) struct CppElement(CppCell);

impl CppElement {
    pub(crate) fn from_lent(element: &LentCppCell<cpp_class::Element>) -> Self {
        Self(CppCell::from_lent(element))
    }

    /// # Safety
    ///
    /// `element` must be a live Element.
    pub(crate) unsafe fn from_raw(element: *mut c_void) -> Self {
        // SAFETY: The caller passes a live Element.
        Self(unsafe { CppCell::from_raw(element) })
    }

    fn cell(&self) -> &NodeCell {
        // SAFETY: The cell is a live Element, which is a node.
        unsafe { &*self.0.as_ptr().cast::<NodeCell>() }
    }

    pub(crate) fn local_name(&self) -> Utf16FlyString {
        // SAFETY: The element is live, and this runs on the main thread.
        unsafe { attributes::element_local_name(self.cell()) }
    }

    pub(crate) fn get_attribute_ns(
        &self,
        namespace: Option<&Utf16FlyString>,
        name: &Utf16FlyString,
    ) -> Option<Utf16String> {
        // SAFETY: The element is live, and this runs on the main thread.
        unsafe { attributes::element_get_attribute_ns(self.cell(), namespace, name) }
    }

    pub(crate) fn set_attribute_value(&self, name: &Utf16FlyString, value: Utf16String) {
        // SAFETY: The element is live, and this runs on the main thread.
        unsafe { attributes::element_set_attribute_value(self.cell(), name, value) };
    }

    /// https://dom.spec.whatwg.org/#concept-element-attributes-remove-by-name
    pub(crate) fn remove_attribute(&self, name: &Utf16FlyString) {
        // SAFETY: The element is live, and this runs on the main thread.
        unsafe { attributes::element_remove_attribute(self.cell(), name) };
    }

    /// Calls `callback` with the qualified name and the value of each attribute in the element's attribute list, in
    /// order.
    pub(crate) fn for_each_attribute(&self, mut callback: impl FnMut(&Utf16FlyString, &Utf16String)) {
        // SAFETY: The element is live, and this runs on the main thread.
        for (name, value) in unsafe { attributes::element_attributes(self.cell()) } {
            callback(&name, &value);
        }
    }

    /// https://dom.spec.whatwg.org/#concept-element-attributes-get-value
    pub(crate) fn attribute(&self, name: &str) -> Option<Utf16String> {
        // SAFETY: The element is live, and this runs on the main thread.
        unsafe { attributes::element_get_attribute(self.cell(), &Utf16String::from_utf8(name)) }
    }
}

/// https://dom.spec.whatwg.org/#valid-attribute-local-name
pub(crate) fn is_valid_attribute_local_name(name: &Utf16String) -> bool {
    qualified_name::is_valid_attribute_local_name(name.as_units())
}

/// https://drafts.csswg.org/web-animations-1/#dom-animatable-getanimations
pub(crate) fn get_animations<'vm>(
    this: &DomNode,
    cx: &mut CallContext<'vm>,
    options: GetAnimationsOptions,
) -> WebIdlResult<MarkedVec<'vm, AnyAnimation>> {
    animatable::get_animations(this, cx, options)
}

/// https://drafts.csswg.org/web-animations-1/#dom-animatable-animate
pub(crate) fn animate(
    this: &DomNode,
    cx: &mut CallContext,
    keyframes: Option<Gc<Object>>,
    options: UnrestrictedDoubleOrKeyframeAnimationOptions,
) -> WebIdlResult<AnyAnimation> {
    animatable::animate(this, cx, keyframes, options)
}
