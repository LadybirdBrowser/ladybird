/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of Element that are implemented in Rust, https://dom.spec.whatwg.org/#interface-element

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{Gc, MarkedVec, Object, Trace};

pub(crate) use super::document_or_shadow_root::{children, move_before, query_selector, query_selector_all};
use super::node::node_of;
pub(crate) use super::node::{
    after, append, before, child_element_count, first_element_child, last_element_child, next_element_sibling, prepend,
    previous_element_sibling, remove, replace_children, replace_with,
};
use crate::animations::animatable::{self, GetAnimationsOptions, UnrestrictedDoubleOrKeyframeAnimationOptions};
use crate::animations::animation::AnyAnimation;
use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::dom_node::{
    DomNode, dom_exception, hook_exception, validate_and_extract_exception, wrap_wrappable,
};
use crate::bindings::interface::Ref;
use crate::bindings::services::{
    web_bindings_a_require_trusted_types_for_directive_was_made, web_bindings_element_attribute_map,
    web_bindings_relevant_global_object_of_node_document,
};
use crate::bindings::{CallContext, WebIdlResult};
use crate::trusted_types::require_trusted_types_for_directive::does_sink_require_trusted_types;
use crate::trusted_types::trusted_html::TrustedHTML;
use crate::trusted_types::trusted_script::TrustedScript;
use crate::trusted_types::trusted_script_url::TrustedScriptURL;
use crate::trusted_types::trusted_type_policy::{
    SCRIPT_SINK_GROUP, TrustedType, TrustedTypeOrString, get_trusted_types_compliant_attribute_value,
};
use libweb_rust::dom::attributes;
use libweb_rust::dom::bindings::{
    self as dom_bindings, ElementNamePart, HookException, SetAnAttributeResult, SetAttributeNsError,
};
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

    /// The pointer to the element, for C++.
    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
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

    /// https://dom.spec.whatwg.org/#concept-element-attributes-set-value
    pub(crate) fn set_attribute_value_ns(
        &self,
        name: &Utf16FlyString,
        value: Utf16String,
        prefix: &Utf16FlyString,
        namespace: &Utf16FlyString,
    ) {
        // SAFETY: The element is live, and this runs on the main thread.
        unsafe { attributes::element_set_attribute_value_ns(self.cell(), name, value, prefix, namespace) };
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

    /// The value of the attribute whose qualified name is `name`, https://dom.spec.whatwg.org/#dom-element-getattribute
    pub(crate) fn get_attribute(&self, name: &Utf16FlyString) -> Option<Utf16String> {
        // SAFETY: The element is live, and this runs on the main thread.
        unsafe { attributes::element_get_attribute_by_fly_name(self.cell(), name) }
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

fn name_part(this: &DomNode, part: ElementNamePart) -> Option<Utf16FlyString> {
    // SAFETY: The node is a live element, and the bindings run on the main thread.
    unsafe { dom_bindings::element_name_part(this.cell(), part) }
}

/// https://dom.spec.whatwg.org/#dom-element-namespaceuri
#[inline(always)]
pub(crate) fn namespace_uri(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Option<Utf16FlyString>> {
    Ok(name_part(this, ElementNamePart::Namespace))
}

/// https://dom.spec.whatwg.org/#dom-element-prefix
#[inline(always)]
pub(crate) fn prefix(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Option<Utf16FlyString>> {
    Ok(name_part(this, ElementNamePart::Prefix))
}

/// https://dom.spec.whatwg.org/#dom-element-localname
#[inline(always)]
pub(crate) fn local_name(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Utf16FlyString> {
    Ok(name_part(this, ElementNamePart::LocalName).expect("an element has a local name"))
}

/// https://dom.spec.whatwg.org/#dom-element-tagname
#[inline(always)]
pub(crate) fn tag_name(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Utf16FlyString> {
    // SAFETY: The node is a live element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::tag_name(this.cell()) })
}

/// https://dom.spec.whatwg.org/#dom-element-hasattributes
#[inline(always)]
pub(crate) fn has_attributes(this: &DomNode, _: &mut CallContext) -> WebIdlResult<bool> {
    // SAFETY: The node is a live element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::has_attributes(this.cell()) })
}

/// https://dom.spec.whatwg.org/#dom-element-getattributenames
#[inline(always)]
pub(crate) fn get_attribute_names(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Vec<Utf16String>> {
    // SAFETY: The node is a live element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::get_attribute_names(this.cell()) })
}

/// https://dom.spec.whatwg.org/#dom-element-getattribute
#[inline(always)]
pub(crate) fn get_attribute(
    this: &DomNode,
    _: &mut CallContext,
    qualified_name: Utf16String,
) -> WebIdlResult<Option<Utf16String>> {
    // SAFETY: The node is a live element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::get_attribute(this.cell(), &qualified_name) })
}

/// https://dom.spec.whatwg.org/#dom-element-getattributens
#[inline(always)]
pub(crate) fn get_attribute_ns(
    this: &DomNode,
    _: &mut CallContext,
    namespace: Option<Utf16String>,
    local_name: Utf16String,
) -> WebIdlResult<Option<Utf16String>> {
    // SAFETY: The node is a live element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::get_attribute_ns(this.cell(), namespace.as_ref(), &local_name) })
}

/// https://dom.spec.whatwg.org/#dom-element-removeattribute
#[inline(always)]
pub(crate) fn remove_attribute(this: &DomNode, _: &mut CallContext, qualified_name: Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live element, and the bindings run on the main thread.
    unsafe { dom_bindings::remove_attribute(this.cell(), &qualified_name) };
    Ok(())
}

/// https://dom.spec.whatwg.org/#dom-element-removeattributens
#[inline(always)]
pub(crate) fn remove_attribute_ns(
    this: &DomNode,
    _: &mut CallContext,
    namespace: Option<Utf16String>,
    local_name: Utf16String,
) -> WebIdlResult<()> {
    // SAFETY: The node is a live element, and the bindings run on the main thread.
    unsafe { dom_bindings::remove_attribute_ns(this.cell(), namespace.as_ref(), &local_name) };
    Ok(())
}

/// The DOMException that setAttribute() and toggleAttribute() throw for a name that is not a valid attribute local
/// name.
#[cold]
#[inline(never)]
fn invalid_attribute_name() -> crate::bindings::Exception {
    dom_exception(
        "InvalidCharacterError",
        "Attribute name must not be empty or contain invalid characters",
    )
}

/// https://dom.spec.whatwg.org/#dom-element-toggleattribute
#[inline(always)]
pub(crate) fn toggle_attribute(
    this: &DomNode,
    _: &mut CallContext,
    qualified_name: Utf16String,
    force: Option<bool>,
) -> WebIdlResult<bool> {
    // 1. If qualifiedName is not a valid attribute local name, then throw an "InvalidCharacterError" DOMException.
    if !dom_bindings::is_valid_attribute_local_name(&qualified_name) {
        return Err(invalid_attribute_name());
    }
    // SAFETY: The node is a live element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::toggle_attribute(this.cell(), &qualified_name, force) })
}

/// https://dom.spec.whatwg.org/#dom-element-hasattribute
#[inline(always)]
pub(crate) fn has_attribute(this: &DomNode, _: &mut CallContext, qualified_name: Utf16String) -> WebIdlResult<bool> {
    // SAFETY: The node is a live element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::has_attribute(this.cell(), &qualified_name) })
}

/// https://dom.spec.whatwg.org/#dom-element-hasattributens
#[inline(always)]
pub(crate) fn has_attribute_ns(
    this: &DomNode,
    _: &mut CallContext,
    namespace: Option<Utf16String>,
    local_name: Utf16String,
) -> WebIdlResult<bool> {
    // SAFETY: The node is a live element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::has_attribute_ns(this.cell(), namespace.as_ref(), &local_name) })
}

/// (TrustedType or DOMString), the value that setAttribute() and setAttributeNS() take.
pub(crate) enum TrustedTypeOrDOMString {
    TrustedHTML(Ref<TrustedHTML>),
    TrustedScript(Ref<TrustedScript>),
    TrustedScriptURL(Ref<TrustedScriptURL>),
    DOMString(Utf16String),
}

impl From<TrustedTypeOrDOMString> for TrustedTypeOrString {
    fn from(value: TrustedTypeOrDOMString) -> Self {
        match value {
            TrustedTypeOrDOMString::TrustedHTML(value) => Self::TrustedType(TrustedType::TrustedHTML(value)),
            TrustedTypeOrDOMString::TrustedScript(value) => Self::TrustedType(TrustedType::TrustedScript(value)),
            TrustedTypeOrDOMString::TrustedScriptURL(value) => Self::TrustedType(TrustedType::TrustedScriptURL(value)),
            TrustedTypeOrDOMString::DOMString(value) => Self::String(value),
        }
    }
}

/// The relevant global object of the element's node document.
fn relevant_global_object_of_node_document(this: &DomNode) -> Gc<Object> {
    // SAFETY: The node is live.
    let global = unsafe {
        web_bindings_relevant_global_object_of_node_document(core::ptr::from_ref(this.cell()).cast_mut().cast())
    };
    let global = NonNull::new(global.cast::<Object>()).expect("a document has a relevant global object");
    // SAFETY: LibWeb returns a live object.
    unsafe { Gc::from_non_null(global) }
}

/// Whether the CSP list of the relevant global object of the element's node document requires Trusted Types for the
/// 'script' sink group, including report-only policies, without which getting the Trusted Types-compliant value of any
/// attribute of the element returns stringified newValue.
#[inline(always)]
fn attribute_values_require_trusted_types(this: &DomNode) -> bool {
    // SAFETY: The service only reads a flag.
    let directive_was_made = unsafe { web_bindings_a_require_trusted_types_for_directive_was_made() };
    directive_was_made && script_requires_trusted_types(this)
}

#[cold]
#[inline(never)]
fn script_requires_trusted_types(this: &DomNode) -> bool {
    let script = Utf16String::from_utf8(SCRIPT_SINK_GROUP);
    does_sink_require_trusted_types(relevant_global_object_of_node_document(this), &script, true)
}

/// https://w3c.github.io/trusted-types/dist/spec/#validate-attribute-mutation
#[cold]
#[inline(never)]
fn trusted_types_compliant_attribute_value(
    this: &DomNode,
    cx: &CallContext,
    attribute_name: &Utf16String,
    attribute_ns: Option<&Utf16String>,
    new_value: &TrustedTypeOrString,
) -> WebIdlResult<Utf16String> {
    // NB: Unless 'script' requires Trusted Types, every step returns stringified newValue.
    if !attribute_values_require_trusted_types(this) {
        return Ok(new_value.stringified());
    }
    let element_local_name =
        Utf16String::from(name_part(this, ElementNamePart::LocalName).expect("an element has a local name"));
    let element_namespace = name_part(this, ElementNamePart::Namespace).map(Utf16String::from);
    get_trusted_types_compliant_attribute_value(
        cx.vm(),
        attribute_name,
        attribute_ns,
        &element_local_name,
        element_namespace.as_ref(),
        relevant_global_object_of_node_document(this),
        new_value,
    )
}

/// https://dom.spec.whatwg.org/#dom-element-setattribute
#[inline(always)]
pub(crate) fn set_attribute(
    this: &DomNode,
    cx: &mut CallContext,
    qualified_name: Utf16String,
    value: TrustedTypeOrDOMString,
) -> WebIdlResult<()> {
    // 1. If qualifiedName is not a valid attribute local name, then throw an "InvalidCharacterError" DOMException.
    if !dom_bindings::is_valid_attribute_local_name(&qualified_name) {
        return Err(invalid_attribute_name());
    }

    // NB: libweb_rust runs step 2 and the steps after step 3.
    // 3. Let verifiedValue be the result of calling get trusted type compliant attribute value with qualifiedName,
    //    null, this, and value.
    // OPTIMIZATION: Where Trusted Types do not apply, the verified value is the string given, and the name is not
    //               needed for it.
    match value {
        TrustedTypeOrDOMString::DOMString(value) if !attribute_values_require_trusted_types(this) => {
            // SAFETY: The node is a live element, and the bindings run on the main thread.
            unsafe { dom_bindings::set_attribute(this.cell(), &qualified_name, value) };
            Ok(())
        }
        value => set_attribute_with_trusted_types(this, cx, &qualified_name, value.into()),
    }
}

#[cold]
#[inline(never)]
fn set_attribute_with_trusted_types(
    this: &DomNode,
    cx: &CallContext,
    qualified_name: &Utf16String,
    value: TrustedTypeOrString,
) -> WebIdlResult<()> {
    // NB: Step 2 runs before step 3 here, whose qualifiedName it is.
    // SAFETY: The node is a live element, and the bindings run on the main thread.
    let qualified_name = unsafe { dom_bindings::qualified_name_to_set(this.cell(), qualified_name) };
    let verified_value = trusted_types_compliant_attribute_value(this, cx, &qualified_name, None, &value)?;
    // SAFETY: The node is a live element, and the bindings run on the main thread.
    unsafe { dom_bindings::set_attribute(this.cell(), &qualified_name, verified_value) };
    Ok(())
}

/// https://dom.spec.whatwg.org/#dom-element-setattributens
pub(crate) fn set_attribute_ns(
    this: &DomNode,
    cx: &mut CallContext,
    namespace: Option<Utf16String>,
    qualified_name: Utf16String,
    value: TrustedTypeOrDOMString,
) -> WebIdlResult<()> {
    let value = TrustedTypeOrString::from(value);
    // SAFETY: The node is a live element, and the bindings run on the main thread.
    let result = unsafe {
        dom_bindings::set_attribute_ns(
            this.cell(),
            namespace.as_ref(),
            &qualified_name,
            |local_name, namespace| {
                // 2. Let verifiedValue be the result of calling get Trusted Types-compliant attribute value with
                //    localName, namespace, this, and value.
                trusted_types_compliant_attribute_value(this, cx, local_name, namespace, &value)
            },
        )
    };
    match result {
        Ok(()) => Ok(()),
        Err(SetAttributeNsError::ValidateAndExtract(error)) => Err(validate_and_extract_exception(error)),
        Err(SetAttributeNsError::Verify(exception)) => Err(exception),
    }
}

/// The start of the cell of the element's NamedNodeMap, which LibWeb makes first where the element has none.
#[inline(always)]
fn attribute_map(this: &DomNode) -> NonNull<c_void> {
    // SAFETY: The node is a live element, and the bindings run on the main thread.
    unsafe { dom_bindings::attribute_map(this.cell()) }.unwrap_or_else(|| create_attribute_map(this))
}

#[cold]
#[inline(never)]
fn create_attribute_map(this: &DomNode) -> NonNull<c_void> {
    // SAFETY: The node is a live element.
    let map = unsafe { web_bindings_element_attribute_map(core::ptr::from_ref(this.cell()).cast_mut().cast()) };
    NonNull::new(map).expect("LibWeb makes the NamedNodeMap of the element")
}

/// https://dom.spec.whatwg.org/#dom-element-attributes
#[inline(always)]
pub(crate) fn attributes(this: &DomNode, cx: &mut CallContext) -> WebIdlResult<CppInterface> {
    let map = attribute_map(this);
    // SAFETY: The element keeps its NamedNodeMap alive, a Bindings::GCAllocatedWrappable whose wrapper is a wrapper of
    //         a NamedNodeMap.
    Ok(unsafe { CppInterface::from_wrapper(wrap_wrappable(cx, map)) })
}

/// The Attr node that the cell is, which its element's NamedNodeMap keeps alive.
#[inline(always)]
fn attr_node(cell: &NodeCell) -> DomNode {
    // SAFETY: The entry points of libweb_rust return live nodes.
    unsafe { DomNode::from_cell(cell) }
}

/// https://dom.spec.whatwg.org/#dom-element-getattributenode
pub(crate) fn get_attribute_node(
    this: &DomNode,
    _: &mut CallContext,
    qualified_name: Utf16String,
) -> WebIdlResult<Option<DomNode>> {
    // NB: The element's NamedNodeMap holds the Attr nodes of its attributes, so it is made only for an attribute that
    //     the element has.
    // SAFETY: The node is a live element, and the bindings run on the main thread.
    if !unsafe { dom_bindings::has_attribute(this.cell(), &qualified_name) } {
        return Ok(None);
    }
    attribute_map(this);
    // SAFETY: The node is a live element with a NamedNodeMap, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::get_attribute_node(this.cell(), &qualified_name) }.map(attr_node))
}

/// https://dom.spec.whatwg.org/#dom-element-getattributenodens
pub(crate) fn get_attribute_node_ns(
    this: &DomNode,
    _: &mut CallContext,
    namespace: Option<Utf16String>,
    local_name: Utf16String,
) -> WebIdlResult<Option<DomNode>> {
    // NB: See get_attribute_node().
    // SAFETY: The node is a live element, and the bindings run on the main thread.
    if !unsafe { dom_bindings::has_attribute_ns(this.cell(), namespace.as_ref(), &local_name) } {
        return Ok(None);
    }
    attribute_map(this);
    // SAFETY: The node is a live element with a NamedNodeMap, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::get_attribute_node_ns(this.cell(), namespace.as_ref(), &local_name) }.map(attr_node))
}

/// https://dom.spec.whatwg.org/#dom-element-setattributenode
pub(crate) fn set_attribute_node(this: &DomNode, cx: &mut CallContext, attr: DomNode) -> WebIdlResult<Option<DomNode>> {
    // The setAttributeNode(attr) and setAttributeNodeNS(attr) methods steps are to return the result of setting an
    // attribute given attr and this.
    attribute_map(this);
    let mut exception = HookException::new();
    // SAFETY: The nodes are live, the element has a NamedNodeMap, the slot holds no exception, and the bindings run on
    //         the main thread.
    match unsafe { dom_bindings::set_attribute_node(this.cell(), attr.cell(), &mut exception) } {
        Ok(old_attr) => Ok(old_attr.map(attr_node)),
        Err(SetAnAttributeResult::InUseAttribute) => Err(dom_exception(
            "InUseAttributeError",
            "Attribute must not already be in use",
        )),
        Err(SetAnAttributeResult::Thrown) => Err(hook_exception(cx.vm(), &mut exception)),
        Err(SetAnAttributeResult::Done) => unreachable!("setting an attribute that ends returns the old attribute"),
    }
}

/// https://dom.spec.whatwg.org/#dom-element-setattributenodens
pub(crate) fn set_attribute_node_ns(
    this: &DomNode,
    cx: &mut CallContext,
    attr: DomNode,
) -> WebIdlResult<Option<DomNode>> {
    set_attribute_node(this, cx, attr)
}

/// https://dom.spec.whatwg.org/#dom-element-removeattributenode
pub(crate) fn remove_attribute_node(this: &DomNode, _: &mut CallContext, attr: DomNode) -> WebIdlResult<DomNode> {
    // SAFETY: The nodes are live, and the bindings run on the main thread.
    if !unsafe { dom_bindings::remove_attribute_node(this.cell(), attr.cell()) } {
        return Err(dom_exception("NotFoundError", "Attribute not found"));
    }
    Ok(attr)
}

/// https://dom.spec.whatwg.org/#dom-element-shadowroot
#[inline(always)]
pub(crate) fn shadow_root(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is a live element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::open_shadow_root(this.cell()) }.map(node_of))
}

/// The metrics of an element that web_dom_element_metric() reads, which C++ finds from the layout.
#[derive(Clone, Copy)]
#[repr(u8)]
pub(crate) enum ElementMetric {
    ScrollTop = 0,
    ScrollLeft = 1,
    ScrollWidth = 2,
    ScrollHeight = 3,
    ClientTop = 4,
    ClientLeft = 5,
    ClientWidth = 6,
    ClientHeight = 7,
    CurrentCSSZoom = 8,
    OffsetTop = 9,
    OffsetLeft = 10,
    OffsetWidth = 11,
    OffsetHeight = 12,
}

unsafe extern "C" {
    fn web_dom_element_metric(element: *mut c_void, metric: ElementMetric) -> f64;
    fn web_dom_element_set_scroll_position(element: *mut c_void, is_left: bool, value: f64);
}

/// The metric of the element, which is an HTML element for the metrics of HTMLElement.
#[inline(always)]
pub(crate) fn element_metric(this: &DomNode, metric: ElementMetric) -> f64 {
    // SAFETY: The node is a live element, and the bindings run on the main thread.
    unsafe { web_dom_element_metric(NonNull::from(this.cell()).cast().as_ptr(), metric) }
}

/// The metric of the element, a long.
#[inline(always)]
pub(crate) fn element_long_metric(this: &DomNode, metric: ElementMetric) -> WebIdlResult<i32> {
    // NB: C++ answers an int, which a double holds exactly.
    Ok(element_metric(this, metric) as i32)
}

fn set_scroll_position(this: &DomNode, is_left: bool, value: f64) -> WebIdlResult<()> {
    // SAFETY: The node is a live element, and the bindings run on the main thread.
    unsafe { web_dom_element_set_scroll_position(NonNull::from(this.cell()).cast().as_ptr(), is_left, value) };
    Ok(())
}

/// https://drafts.csswg.org/cssom-view/#dom-element-scrolltop
pub(crate) fn scroll_top(this: &DomNode, _: &mut CallContext) -> WebIdlResult<f64> {
    Ok(element_metric(this, ElementMetric::ScrollTop))
}

/// https://drafts.csswg.org/cssom-view/#dom-element-scrolltop
pub(crate) fn set_scroll_top(this: &DomNode, _: &mut CallContext, value: f64) -> WebIdlResult<()> {
    set_scroll_position(this, false, value)
}

/// https://drafts.csswg.org/cssom-view/#dom-element-scrollleft
pub(crate) fn scroll_left(this: &DomNode, _: &mut CallContext) -> WebIdlResult<f64> {
    Ok(element_metric(this, ElementMetric::ScrollLeft))
}

/// https://drafts.csswg.org/cssom-view/#dom-element-scrollleft
pub(crate) fn set_scroll_left(this: &DomNode, _: &mut CallContext, value: f64) -> WebIdlResult<()> {
    set_scroll_position(this, true, value)
}

/// https://drafts.csswg.org/cssom-view/#dom-element-scrollwidth
pub(crate) fn scroll_width(this: &DomNode, _: &mut CallContext) -> WebIdlResult<i32> {
    element_long_metric(this, ElementMetric::ScrollWidth)
}

/// https://drafts.csswg.org/cssom-view/#dom-element-scrollheight
pub(crate) fn scroll_height(this: &DomNode, _: &mut CallContext) -> WebIdlResult<i32> {
    element_long_metric(this, ElementMetric::ScrollHeight)
}

/// https://drafts.csswg.org/cssom-view/#dom-element-clienttop
pub(crate) fn client_top(this: &DomNode, _: &mut CallContext) -> WebIdlResult<i32> {
    element_long_metric(this, ElementMetric::ClientTop)
}

/// https://drafts.csswg.org/cssom-view/#dom-element-clientleft
pub(crate) fn client_left(this: &DomNode, _: &mut CallContext) -> WebIdlResult<i32> {
    element_long_metric(this, ElementMetric::ClientLeft)
}

/// https://drafts.csswg.org/cssom-view/#dom-element-clientwidth
pub(crate) fn client_width(this: &DomNode, _: &mut CallContext) -> WebIdlResult<i32> {
    element_long_metric(this, ElementMetric::ClientWidth)
}

/// https://drafts.csswg.org/cssom-view/#dom-element-clientheight
pub(crate) fn client_height(this: &DomNode, _: &mut CallContext) -> WebIdlResult<i32> {
    element_long_metric(this, ElementMetric::ClientHeight)
}

/// https://drafts.csswg.org/cssom-view/#dom-element-currentcsszoom
pub(crate) fn current_css_zoom(this: &DomNode, _: &mut CallContext) -> WebIdlResult<f64> {
    Ok(element_metric(this, ElementMetric::CurrentCSSZoom))
}
