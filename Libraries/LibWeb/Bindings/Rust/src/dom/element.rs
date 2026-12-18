/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of Element that are implemented in Rust, https://dom.spec.whatwg.org/#interface-element

use core::ffi::c_void;
use core::ptr::NonNull;
use libweb_rust::dom::bindings::OnMainThreadByContract;

use ak::{Utf16FlyString, Utf16String, Utf16StringUnits};
use libjs_rust::api::{Gc, MarkedVec, Object, Trace, Utf16View};
use libweb_rust::dom::cssom_view::{ElementScroll, LayoutMetric, element_scroll};

use super::document::CppDocument;
pub(crate) use super::document_or_shadow_root::{
    assigned_slot, children, custom_element_registry, get_elements_by_class_name, get_elements_by_tag_name,
    get_elements_by_tag_name_ns, move_before, query_selector, query_selector_all,
};
pub(crate) use super::node::{
    after, after_html, after_html_unsafe, append, before, before_html, before_html_unsafe, child_element_count,
    first_element_child, last_element_child, next_element_sibling, prepend, previous_element_sibling, remove,
    replace_children, replace_with, replace_with_html, replace_with_html_unsafe,
};
use super::node::{node_of, tree_link};
use crate::animations::animatable::{self, GetAnimationsOptions, UnrestrictedDoubleOrKeyframeAnimationOptions};
use crate::animations::animation::AnyAnimation;
use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::dom_node::{
    DomNode, check_validity, dom_exception, hook_exception, kept_object, validate_and_extract_exception,
    validity_exception,
};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::{Interface, Ref, allocate, cell_from_abi, cell_into_abi};
use crate::bindings::promise::WebIdlPromise;
use crate::bindings::services::{
    web_bindings_a_require_trusted_types_for_directive_was_made, web_bindings_element_attribute_map,
    web_bindings_relevant_settings_object_of_node_document,
};
use crate::bindings::world::{self, BrandedCallContext, StoredPromise};
use crate::bindings::{Exception, WebIdlResult};
use crate::css::css::{
    CheckVisibilityOptions, ScrollBehavior, ScrollIntoViewContainer, ScrollIntoViewOptions, ScrollLogicalPosition,
    ScrollToOptions,
};
use crate::css::style_property_map_read_only::StylePropertyMapReadOnly;
use crate::dom::dom_token_list::{DOMTokenList, reflected_token_list};
use crate::dom::named_node_map::NamedNodeMap;
use crate::dom::shadow_root::{ShadowRootMode, SlotAssignmentMode};
use crate::geometry::dom_rect::DOMRect;
use crate::geometry::dom_rect_list::DOMRectList;
use crate::html::custom_element_registry::CustomElementRegistry;
use crate::html::environments::realm_execution_context_of_raw_settings_object;
use crate::html::html_insertion::{
    FragmentFastPath, FragmentParserMode, InsertionOptions, create_body_element, filter_and_pre_insert_html,
    filter_and_set_html, filter_and_set_html_with_fast_path, fragment_parsing_algorithm_steps,
    fragment_serializing_algorithm_steps, get_trusted_type_compliant_input_for_legacy_sink,
    html_fragment_serialization, insert, is_in_xml_document, target_for_html_insertion,
};
use crate::html::navigable_scrolling::scroll_into_view::scroll_element_into_view;
use crate::html::sanitizer::SetHTMLOptions;
use crate::trusted_types::require_trusted_types_for_directive::does_sink_require_trusted_types;
use crate::trusted_types::trusted_html::{TrustedHTML, TrustedHTMLOrDOMString};
use crate::trusted_types::trusted_html_parser_options::{
    SetHTMLUnsafeOptionsOrTrustedHTMLParserOptions, TrustedHTMLParserOptions,
};
use crate::trusted_types::trusted_script::TrustedScript;
use crate::trusted_types::trusted_script_url::TrustedScriptURL;
use crate::trusted_types::trusted_type_policy::{
    DocumentType, SCRIPT_SINK_GROUP, TrustedType, TrustedTypeOrString, get_trusted_type_compliant_input,
    get_trusted_types_compliant_attribute_value,
};
use crate::trusted_types::trusted_type_policy_factory::HTML_NAMESPACE;
use libweb_rust::dom::attributes;
use libweb_rust::dom::bindings::{
    self as dom_bindings, ElementNamePart, HookException, KeptObject, OnMainThread, PreInsertValidity,
    SetAnAttributeResult, SetAttributeNsError, TokenListAttribute, TreeLink,
};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_class::{NodeClassId, node_classes};
use libweb_rust::dom::qualified_name;
use libweb_rust::html::scroll_into_view::{ScrollIntoViewAlignment, ScrollIntoViewMode};

/// https://dom.spec.whatwg.org/#concept-element
#[derive(Clone, Trace)]
pub(crate) struct CppElement(CppCell);

impl From<DomNode<node_classes::Element>> for CppElement {
    fn from(node: DomNode<node_classes::Element>) -> Self {
        // SAFETY: The node is an Element.
        unsafe { Self::from_raw(node.as_ptr()) }
    }
}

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

    pub(crate) fn as_cell(&self) -> &CppCell {
        &self.0
    }

    /// The proof that the element's steps run on the main thread.
    pub(crate) fn on_main_thread(&self) -> OnMainThreadByContract {
        // SAFETY: This runs on the main thread.
        unsafe { OnMainThreadByContract::new() }
    }

    pub(crate) fn cell(&self) -> &NodeCell {
        // SAFETY: The cell is a live Element, which is a node.
        unsafe { &*self.0.as_ptr().cast::<NodeCell>() }
    }

    pub(crate) fn local_name(&self) -> Utf16FlyString {
        attributes::element_local_name(self.on_main_thread(), self.cell())
    }

    pub(crate) fn get_attribute_ns(
        &self,
        namespace: Option<&Utf16FlyString>,
        name: &Utf16FlyString,
    ) -> Option<Utf16String> {
        // SAFETY: The element is live, and this runs on the main thread.
        unsafe { attributes::element_get_attribute_ns(self.on_main_thread(), self.cell(), namespace, name) }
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
        for (name, value) in attributes::element_attributes(self.on_main_thread(), self.cell()) {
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

    /// https://dom.spec.whatwg.org/#concept-node-document
    pub(crate) fn document(&self) -> CppDocument {
        // SAFETY: The element is live, and so is its node document, which the handle keeps alive.
        unsafe {
            let document = dom_bindings::node_document(self.on_main_thread(), self.cell());
            CppDocument::from_raw(core::ptr::from_ref(document).cast_mut().cast())
        }
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#relevant-settings-object
    pub(crate) fn relevant_settings_object(&self) -> CppEnvironmentSettingsObject {
        // SAFETY: The element is live, and LibWeb returns the live relevant settings object of its node document.
        unsafe {
            CppEnvironmentSettingsObject::from_raw(web_bindings_relevant_settings_object_of_node_document(
                self.0.as_ptr(),
            ))
        }
    }
}

/// https://dom.spec.whatwg.org/#valid-attribute-local-name
pub(crate) fn is_valid_attribute_local_name(name: &Utf16String) -> bool {
    qualified_name::is_valid_attribute_local_name(name.as_units())
}

/// https://drafts.csswg.org/web-animations-1/#dom-animatable-getanimations
pub(crate) fn get_animations<'vm>(
    this: &DomNode,
    cx: &BrandedCallContext<'vm>,
    options: GetAnimationsOptions,
) -> WebIdlResult<MarkedVec<'vm, AnyAnimation>> {
    animatable::get_animations(this, cx, options)
}

/// https://drafts.csswg.org/web-animations-1/#dom-animatable-animate
pub(crate) fn animate<'w>(
    this: &DomNode,
    cx: &mut BrandedCallContext<'w>,
    keyframes: Option<world::Object<'w>>,
    options: UnrestrictedDoubleOrKeyframeAnimationOptions,
) -> WebIdlResult<AnyAnimation> {
    animatable::animate(this, cx, keyframes.map(world::Object::raw), options)
}

fn name_part(this: &DomNode, cx: &BrandedCallContext<'_>, part: ElementNamePart) -> Option<Utf16FlyString> {
    dom_bindings::element_name_part(cx, this.cell(), part)
}

/// https://dom.spec.whatwg.org/#dom-element-namespaceuri
#[inline(always)]
pub(crate) fn namespace_uri(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<Utf16FlyString>> {
    Ok(name_part(this, cx, ElementNamePart::Namespace))
}

/// https://dom.spec.whatwg.org/#dom-element-prefix
#[inline(always)]
pub(crate) fn prefix(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<Utf16FlyString>> {
    Ok(name_part(this, cx, ElementNamePart::Prefix))
}

/// https://dom.spec.whatwg.org/#dom-element-localname
#[inline(always)]
pub(crate) fn local_name(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16FlyString> {
    Ok(name_part(this, cx, ElementNamePart::LocalName).expect("an element has a local name"))
}

/// https://dom.spec.whatwg.org/#dom-element-tagname
#[inline(always)]
pub(crate) fn tag_name(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16FlyString> {
    Ok(dom_bindings::tag_name(cx, this.cell()))
}

/// https://dom.spec.whatwg.org/#dom-element-hasattributes
#[inline(always)]
pub(crate) fn has_attributes(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    Ok(dom_bindings::has_attributes(cx, this.cell()))
}

/// https://dom.spec.whatwg.org/#dom-element-getattributenames
#[inline(always)]
pub(crate) fn get_attribute_names(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Vec<Utf16String>> {
    Ok(dom_bindings::get_attribute_names(cx, this.cell()))
}

/// https://dom.spec.whatwg.org/#dom-element-getattribute
#[inline(always)]
pub(crate) fn get_attribute(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    qualified_name: Utf16String,
) -> WebIdlResult<Option<Utf16String>> {
    // SAFETY: The node is a live element, and the bindings run on the main thread.
    Ok(unsafe { attributes::element_get_attribute(this.cell(), &qualified_name) })
}

/// https://dom.spec.whatwg.org/#dom-element-getattributens
#[inline(always)]
pub(crate) fn get_attribute_ns(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    namespace: Option<Utf16String>,
    local_name: Utf16String,
) -> WebIdlResult<Option<Utf16String>> {
    Ok(dom_bindings::get_attribute_ns(
        cx,
        this.cell(),
        namespace.as_ref(),
        &local_name,
    ))
}

/// https://dom.spec.whatwg.org/#dom-element-removeattribute
#[inline(always)]
pub(crate) fn remove_attribute(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    qualified_name: Utf16String,
) -> WebIdlResult<()> {
    dom_bindings::remove_attribute(cx, this.cell(), &qualified_name);
    Ok(())
}

/// https://dom.spec.whatwg.org/#dom-element-removeattributens
#[inline(always)]
pub(crate) fn remove_attribute_ns(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    namespace: Option<Utf16String>,
    local_name: Utf16String,
) -> WebIdlResult<()> {
    dom_bindings::remove_attribute_ns(cx, this.cell(), namespace.as_ref(), &local_name);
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
    cx: &BrandedCallContext<'_>,
    qualified_name: Utf16String,
    force: Option<bool>,
) -> WebIdlResult<bool> {
    // 1. If qualifiedName is not a valid attribute local name, then throw an "InvalidCharacterError" DOMException.
    if !is_valid_attribute_local_name(&qualified_name) {
        return Err(invalid_attribute_name());
    }
    Ok(dom_bindings::toggle_attribute(cx, this.cell(), &qualified_name, force))
}

/// https://dom.spec.whatwg.org/#dom-element-hasattribute
#[inline(always)]
pub(crate) fn has_attribute(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    qualified_name: Utf16String,
) -> WebIdlResult<bool> {
    Ok(dom_bindings::has_attribute(cx, this.cell(), &qualified_name))
}

/// https://dom.spec.whatwg.org/#dom-element-hasattributens
#[inline(always)]
pub(crate) fn has_attribute_ns(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    namespace: Option<Utf16String>,
    local_name: Utf16String,
) -> WebIdlResult<bool> {
    Ok(dom_bindings::has_attribute_ns(
        cx,
        this.cell(),
        namespace.as_ref(),
        &local_name,
    ))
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
pub(crate) fn relevant_global_object_of_node_document(this: &DomNode) -> Gc<Object> {
    // SAFETY: The node is live.
    let settings_object = unsafe {
        web_bindings_relevant_settings_object_of_node_document(core::ptr::from_ref(this.cell()).cast_mut().cast())
    };
    // SAFETY: LibWeb returns a live settings object.
    unsafe { realm_execution_context_of_raw_settings_object(settings_object).as_ref() }
        .realm()
        .expect("a settings object has a realm")
        .global_object()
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
    cx: &BrandedCallContext<'_>,
    attribute_name: &Utf16String,
    attribute_ns: Option<&Utf16String>,
    new_value: &TrustedTypeOrString,
) -> WebIdlResult<Utf16String> {
    // NB: Unless 'script' requires Trusted Types, every step returns stringified newValue.
    if !attribute_values_require_trusted_types(this) {
        return Ok(new_value.stringified());
    }
    let element_local_name =
        Utf16String::from(name_part(this, cx, ElementNamePart::LocalName).expect("an element has a local name"));
    let element_namespace = name_part(this, cx, ElementNamePart::Namespace).map(Utf16String::from);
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
    cx: &BrandedCallContext<'_>,
    qualified_name: Utf16String,
    value: TrustedTypeOrDOMString,
) -> WebIdlResult<()> {
    // 1. If qualifiedName is not a valid attribute local name, then throw an "InvalidCharacterError" DOMException.
    if !is_valid_attribute_local_name(&qualified_name) {
        return Err(invalid_attribute_name());
    }

    // NB: libweb_rust runs step 2 and the steps after step 3.
    // 3. Let verifiedValue be the result of calling get trusted type compliant attribute value with qualifiedName,
    //    null, this, and value.
    // OPTIMIZATION: Where Trusted Types do not apply, the verified value is the string given, and the name is not
    //               needed for it.
    match value {
        TrustedTypeOrDOMString::DOMString(value) if !attribute_values_require_trusted_types(this) => {
            dom_bindings::set_attribute(cx, this.cell(), &qualified_name, value);
            Ok(())
        }
        value => set_attribute_with_trusted_types(this, cx, &qualified_name, value.into()),
    }
}

#[cold]
#[inline(never)]
fn set_attribute_with_trusted_types(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    qualified_name: &Utf16String,
    value: TrustedTypeOrString,
) -> WebIdlResult<()> {
    // NB: Step 2 runs before step 3 here, whose qualifiedName it is.
    let qualified_name = dom_bindings::qualified_name_to_set(cx, this.cell(), qualified_name);
    let verified_value = trusted_types_compliant_attribute_value(this, cx, &qualified_name, None, &value)?;
    dom_bindings::set_attribute(cx, this.cell(), &qualified_name, verified_value);
    Ok(())
}

/// https://dom.spec.whatwg.org/#dom-element-setattributens
pub(crate) fn set_attribute_ns(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    namespace: Option<Utf16String>,
    qualified_name: Utf16String,
    value: TrustedTypeOrDOMString,
) -> WebIdlResult<()> {
    let value = TrustedTypeOrString::from(value);
    let result = {
        dom_bindings::set_attribute_ns(
            cx,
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
fn attribute_map(this: &DomNode, cx: &BrandedCallContext<'_>) -> NonNull<c_void> {
    dom_bindings::attribute_map(cx, this.cell()).unwrap_or_else(|| create_attribute_map(this))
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
pub(crate) fn attributes(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<NamedNodeMap>> {
    let map = attribute_map(this, cx);
    // SAFETY: The element keeps its NamedNodeMap alive, the cell of an interface implemented in Rust.
    Ok(unsafe { cell_from_abi(map.as_ptr()) })
}

/// https://dom.spec.whatwg.org/#dom-element-getattributenode
pub(crate) fn get_attribute_node(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    qualified_name: Utf16String,
) -> WebIdlResult<Option<DomNode>> {
    // NB: The element's NamedNodeMap holds the Attr nodes of its attributes, so it is made only for an attribute that
    //     the element has.
    if !dom_bindings::has_attribute(cx, this.cell(), &qualified_name) {
        return Ok(None);
    }
    attribute_map(this, cx);
    // SAFETY: The node is wrapped before anything calls into C++.
    Ok(unsafe { dom_bindings::get_attribute_node(cx, this.cell(), &qualified_name) }.map(node_of))
}

/// https://dom.spec.whatwg.org/#dom-element-getattributenodens
pub(crate) fn get_attribute_node_ns(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    namespace: Option<Utf16String>,
    local_name: Utf16String,
) -> WebIdlResult<Option<DomNode>> {
    // NB: See get_attribute_node().
    if !dom_bindings::has_attribute_ns(cx, this.cell(), namespace.as_ref(), &local_name) {
        return Ok(None);
    }
    attribute_map(this, cx);
    // SAFETY: The node is wrapped before anything calls into C++.
    Ok(unsafe { dom_bindings::get_attribute_node_ns(cx, this.cell(), namespace.as_ref(), &local_name) }.map(node_of))
}

/// https://dom.spec.whatwg.org/#dom-element-setattributenode
pub(crate) fn set_attribute_node(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    attr: DomNode,
) -> WebIdlResult<Option<DomNode>> {
    // The setAttributeNode(attr) and setAttributeNodeNS(attr) methods steps are to return the result of setting an
    // attribute given attr and this.
    attribute_map(this, cx);
    let mut exception = HookException::new();
    // SAFETY: The node is wrapped before anything calls into C++.
    match unsafe { dom_bindings::set_attribute_node(cx, this.cell(), attr.cell(), &mut exception) } {
        Ok(old_attr) => Ok(old_attr.map(node_of)),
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
    cx: &BrandedCallContext<'_>,
    attr: DomNode,
) -> WebIdlResult<Option<DomNode>> {
    set_attribute_node(this, cx, attr)
}

/// https://dom.spec.whatwg.org/#dom-element-removeattributenode
pub(crate) fn remove_attribute_node(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    attr: DomNode,
) -> WebIdlResult<DomNode> {
    if !dom_bindings::remove_attribute_node(cx, this.cell(), attr.cell()) {
        return Err(dom_exception("NotFoundError", "Attribute not found"));
    }
    Ok(attr)
}

/// https://dom.spec.whatwg.org/#dom-element-shadowroot
#[inline(always)]
pub(crate) fn shadow_root(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is wrapped before anything calls into C++.
    Ok(unsafe { dom_bindings::open_shadow_root(cx, this.cell()) }.map(node_of))
}

/// The metrics of an element that web_dom_element_metric() reads, which C++ finds from the style.
#[derive(Clone, Copy)]
#[repr(u8)]
enum ElementMetric {
    ClientTop = 0,
    ClientLeft = 1,
    CurrentCSSZoom = 2,
}

unsafe extern "C" {
    fn web_dom_element_metric(element: *mut c_void, metric: ElementMetric) -> f64;
}

/// The metric of the element.
#[inline(always)]
fn element_metric(this: &DomNode, metric: ElementMetric) -> f64 {
    // SAFETY: The node is a live element, and the bindings run on the main thread.
    unsafe { web_dom_element_metric(NonNull::from(this.cell()).cast().as_ptr(), metric) }
}

/// The metric of the element that its boxes give, which is an HTML element for the metrics of HTMLElement.
#[inline(always)]
pub(crate) fn layout_metric(this: &DomNode, cx: &BrandedCallContext<'_>, metric: LayoutMetric) -> f64 {
    libweb_rust::dom::cssom_view::element_layout_metric(cx, this.cell(), metric)
}

/// The metric of the element that its boxes give, a long.
#[inline(always)]
pub(crate) fn long_layout_metric(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    metric: LayoutMetric,
) -> WebIdlResult<i32> {
    // NB: The metrics that are longs are integers, which a double holds exactly.
    Ok(layout_metric(this, cx, metric) as i32)
}

fn set_scroll_position(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    metric: LayoutMetric,
    value: f64,
) -> WebIdlResult<()> {
    libweb_rust::dom::cssom_view::element_set_scroll_position(cx, this.cell(), metric, value);
    Ok(())
}

/// https://drafts.csswg.org/cssom-view/#dom-element-scrolltop
pub(crate) fn scroll_top(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    Ok(layout_metric(this, cx, LayoutMetric::ScrollTop))
}

/// https://drafts.csswg.org/cssom-view/#dom-element-scrolltop
pub(crate) fn set_scroll_top(this: &DomNode, cx: &BrandedCallContext<'_>, value: f64) -> WebIdlResult<()> {
    set_scroll_position(this, cx, LayoutMetric::ScrollTop, value)
}

/// https://drafts.csswg.org/cssom-view/#dom-element-scrollleft
pub(crate) fn scroll_left(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    Ok(layout_metric(this, cx, LayoutMetric::ScrollLeft))
}

/// https://drafts.csswg.org/cssom-view/#dom-element-scrollleft
pub(crate) fn set_scroll_left(this: &DomNode, cx: &BrandedCallContext<'_>, value: f64) -> WebIdlResult<()> {
    set_scroll_position(this, cx, LayoutMetric::ScrollLeft, value)
}

/// https://drafts.csswg.org/cssom-view/#dom-element-scrollwidth
pub(crate) fn scroll_width(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    long_layout_metric(this, cx, LayoutMetric::ScrollWidth)
}

/// https://drafts.csswg.org/cssom-view/#dom-element-scrollheight
pub(crate) fn scroll_height(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    long_layout_metric(this, cx, LayoutMetric::ScrollHeight)
}

/// https://drafts.csswg.org/cssom-view/#dom-element-clienttop
pub(crate) fn client_top(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    // NB: C++ answers an int, which a double holds exactly.
    Ok(element_metric(this, ElementMetric::ClientTop) as i32)
}

/// https://drafts.csswg.org/cssom-view/#dom-element-clientleft
pub(crate) fn client_left(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    // NB: C++ answers an int, which a double holds exactly.
    Ok(element_metric(this, ElementMetric::ClientLeft) as i32)
}

/// https://drafts.csswg.org/cssom-view/#dom-element-clientwidth
pub(crate) fn client_width(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    long_layout_metric(this, cx, LayoutMetric::ClientWidth)
}

/// https://drafts.csswg.org/cssom-view/#dom-element-clientheight
pub(crate) fn client_height(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    long_layout_metric(this, cx, LayoutMetric::ClientHeight)
}

/// https://drafts.csswg.org/cssom-view/#dom-element-currentcsszoom
pub(crate) fn current_css_zoom(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    Ok(element_metric(this, ElementMetric::CurrentCSSZoom))
}

/// https://dom.spec.whatwg.org/#dictdef-shadowrootinit
pub(crate) struct ShadowRootInit {
    pub(crate) clonable: bool,
    pub(crate) custom_element_registry: Option<Option<Ref<CustomElementRegistry>>>,
    pub(crate) delegates_focus: bool,
    pub(crate) mode: ShadowRootMode,
    pub(crate) serializable: bool,
    pub(crate) slot_assignment: SlotAssignmentMode,
}

/// (boolean or ScrollIntoViewOptions), the argument of scrollIntoView().
pub(crate) enum BooleanOrScrollIntoViewOptions {
    Boolean(bool),
    ScrollIntoViewOptions(ScrollIntoViewOptions),
}

/// The objects of an element that web_dom_element_object() reads or makes.
#[derive(Clone, Copy)]
#[repr(u8)]
enum ElementObject {
    ClassList = 0,
}

/// The steps with a pointer ID that web_dom_element_pointer_capture() runs.
#[derive(Clone, Copy)]
#[repr(u8)]
enum PointerCapture {
    Set = 0,
    Release = 1,
    Has = 2,
}

unsafe extern "C" {
    fn web_dom_element_object(element: *mut c_void, which: ElementObject) -> *mut c_void;
    fn web_dom_element_matches(
        exception: *mut HookException,
        element: *mut c_void,
        selectors: usize,
        result: *mut bool,
    ) -> bool;
    fn web_dom_element_closest(
        exception: *mut HookException,
        element: *mut c_void,
        selectors: usize,
        result: *mut *mut c_void,
    ) -> bool;
    fn web_dom_element_check_visibility(element: *mut c_void, flags: u8) -> bool;
    fn web_dom_element_attach_shadow(
        exception: *mut HookException,
        element: *mut c_void,
        mode: u8,
        delegates_focus: bool,
        slot_assignment: u8,
        clonable: bool,
        serializable: bool,
        has_registry: bool,
        registry: *mut c_void,
        result: *mut *mut c_void,
    ) -> bool;
    fn web_dom_element_pointer_capture(
        exception: *mut HookException,
        element: *mut c_void,
        which: PointerCapture,
        pointer_id: i32,
        result: *mut bool,
    ) -> bool;
    fn web_dom_element_request_fullscreen(element: *mut c_void, promise: *mut c_void);
}

/// The object of the element, which is the cell of an interface implemented in Rust.
fn element_object<T: Interface>(this: &DomNode, which: ElementObject) -> Ref<T> {
    // SAFETY: The node is a live element, and LibWeb returns the live cell of the interface that the IDL names.
    unsafe { cell_from_abi(web_dom_element_object(this.as_ptr(), which)) }
}

/// https://dom.spec.whatwg.org/#dom-element-classlist
pub(crate) fn class_list(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMTokenList>> {
    Ok(element_object(this, ElementObject::ClassList))
}

/// https://drafts.csswg.org/css-shadow-1/#dom-element-part
pub(crate) fn part(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMTokenList>> {
    // The part attribute’s getter must return a DOMTokenList object whose associated element is the context object and
    // whose associated attribute’s local name is part.
    reflected_token_list(this, cx, TokenListAttribute::Part)
}

/// https://drafts.css-houdini.org/css-typed-om-1/#dom-element-computedstylemap
pub(crate) fn computed_style_map(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
) -> WebIdlResult<Ref<StylePropertyMapReadOnly>> {
    // The computedStyleMap() method must, when called on an Element this, perform the following steps:

    // 1. If this’s [[computedStyleMapCache]] internal slot is set to null, set its value to a new
    //    StylePropertyMapReadOnly object, whose [[declarations]] internal slot are the name and computed value of
    //    every longhand CSS property supported by the User Agent, every registered custom property, and every
    //    non-registered custom property which is not set to its initial value on this, in the standard order.
    //
    //    The computed values in the [[declarations]] of this object must remain up-to-date, changing as style
    //    resolution changes the properties on this and how they’re computed.
    //
    // NOTE: In practice, since the values are "hidden" behind a .get() method call, UAs can delay computing anything
    //    until a given property is actually requested.
    // 2. Return this’s [[computedStyleMapCache]] internal slot.
    Ok(kept_object(this, cx, KeptObject::ComputedStyleMap, |vm| {
        // SAFETY: The node is a live element.
        StylePropertyMapReadOnly::create_computed_style(vm, unsafe { CppCell::from_raw(this.as_ptr()) })
    }))
}

/// https://drafts.csswg.org/cssom-view/#dom-element-getboundingclientrect
pub(crate) fn get_bounding_client_rect(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMRect>> {
    let rect = libweb_rust::dom::cssom_view::element_bounding_client_rect(cx, this.cell());
    Ok(allocate(cx.vm(), |_| {
        DOMRect::new(
            rect.x.to_double(),
            rect.y.to_double(),
            rect.width.to_double(),
            rect.height.to_double(),
        )
    }))
}

/// https://drafts.csswg.org/cssom-view/#dom-element-getclientrects
pub(crate) fn get_client_rects(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMRectList>> {
    let rects = libweb_rust::dom::cssom_view::element_client_rects(cx, this.cell());
    let vm = cx.vm();
    // NB: Creating a rectangle can collect, so the rectangles created before it are kept in a MarkedVec until the list
    //     holds them.
    let created = MarkedVec::with_capacity(vm, rects.len());
    for rect in rects {
        created.push(allocate(vm, |_| {
            DOMRect::new(
                rect.x.to_double(),
                rect.y.to_double(),
                rect.width.to_double(),
                rect.height.to_double(),
            )
        }));
    }
    Ok(allocate(vm, |defer_gc| DOMRectList::new(defer_gc, &created.values())))
}

/// https://dom.spec.whatwg.org/#dom-element-attachshadow
pub(crate) fn attach_shadow(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    init: ShadowRootInit,
) -> WebIdlResult<DomNode> {
    let registry = init.custom_element_registry;
    let mut exception = HookException::new();
    let mut shadow_root = core::ptr::null_mut();
    // SAFETY: The slot holds no exception, the node is a live element, and the registry is lent for the call.
    let completed = unsafe {
        web_dom_element_attach_shadow(
            &raw mut exception,
            this.as_ptr(),
            init.mode as u8,
            init.delegates_focus,
            init.slot_assignment as u8,
            init.clonable,
            init.serializable,
            registry.is_some(),
            registry.flatten().map_or(core::ptr::null_mut(), cell_into_abi),
            &raw mut shadow_root,
        )
    };
    if !completed {
        return Err(hook_exception(cx.vm(), &mut exception));
    }
    // SAFETY: LibWeb wrote a live shadow root where the call completed normally.
    Ok(unsafe { DomNode::from_ptr(shadow_root) }.expect("attachShadow() returns a shadow root"))
}

/// https://dom.spec.whatwg.org/#dom-element-closest
pub(crate) fn closest(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    selectors: Utf16String,
) -> WebIdlResult<Option<DomNode>> {
    let mut exception = HookException::new();
    let mut element = core::ptr::null_mut();
    // SAFETY: The slot holds no exception, the node is a live element, and the selectors are lent for the call.
    let completed = unsafe {
        web_dom_element_closest(
            &raw mut exception,
            this.as_ptr(),
            selectors.raw_identity(),
            &raw mut element,
        )
    };
    if !completed {
        return Err(hook_exception(cx.vm(), &mut exception));
    }
    // SAFETY: LibWeb wrote null or a live element where the call completed normally.
    Ok(unsafe { DomNode::from_ptr(element) })
}

/// https://dom.spec.whatwg.org/#dom-element-matches
pub(crate) fn matches(this: &DomNode, cx: &BrandedCallContext<'_>, selectors: Utf16String) -> WebIdlResult<bool> {
    let mut exception = HookException::new();
    let mut result = false;
    // SAFETY: The slot holds no exception, the node is a live element, and the selectors are lent for the call.
    let completed = unsafe {
        web_dom_element_matches(
            &raw mut exception,
            this.as_ptr(),
            selectors.raw_identity(),
            &raw mut result,
        )
    };
    if !completed {
        return Err(hook_exception(cx.vm(), &mut exception));
    }
    Ok(result)
}

/// Throws the DOMException that libweb_rust's answer `validity` to running insert adjacent with `where` says to throw.
#[cold]
#[inline(never)]
fn insert_adjacent_exception(validity: PreInsertValidity, r#where: &Utf16String) -> Exception {
    // -> Otherwise
    // Throw a "SyntaxError" DOMException.
    if validity == PreInsertValidity::InvalidAdjacentPosition {
        return Exception::Dom(
            "SyntaxError",
            Utf16String::from_units_concatenation([
                Utf16StringUnits::Ascii(b"Unknown position '"),
                r#where.as_units(),
                Utf16StringUnits::Ascii(b"'. Must be one of 'beforebegin', 'afterbegin', 'beforeend' or 'afterend'"),
            ]),
        );
    }
    validity_exception(validity)
}

/// https://dom.spec.whatwg.org/#dom-element-insertadjacentelement
pub(crate) fn insert_adjacent_element(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    r#where: Utf16String,
    element: DomNode,
) -> WebIdlResult<Option<DomNode>> {
    match dom_bindings::insert_adjacent_element(cx, this.cell(), &r#where, element.cell()) {
        Ok(inserted) => Ok(inserted.then_some(element)),
        Err(validity) => Err(insert_adjacent_exception(validity, &r#where)),
    }
}

/// https://dom.spec.whatwg.org/#dom-element-insertadjacenttext
pub(crate) fn insert_adjacent_text(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    r#where: Utf16String,
    data: Utf16String,
) -> WebIdlResult<()> {
    dom_bindings::insert_adjacent_text(cx, this.cell(), &r#where, &data)
        .map_err(|validity| insert_adjacent_exception(validity, &r#where))
}

/// https://drafts.csswg.org/cssom-view/#dom-element-checkvisibility
pub(crate) fn check_visibility(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    options: CheckVisibilityOptions,
) -> WebIdlResult<bool> {
    let flags = u8::from(options.check_opacity)
        | (u8::from(options.check_visibility_css) << 1)
        | (u8::from(options.content_visibility_auto) << 2)
        | (u8::from(options.opacity_property) << 3)
        | (u8::from(options.visibility_property) << 4);
    // SAFETY: The node is a live element.
    Ok(unsafe { web_dom_element_check_visibility(this.as_ptr(), flags) })
}

fn scroll_with_options(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    kind: ElementScroll,
    options: &ScrollToOptions,
    promise: WebIdlPromise,
) {
    let options = libweb_rust::dom::cssom_view::ScrollToOptions {
        left: options.left,
        top: options.top,
        behavior: options.parent.behavior as u8,
    };
    // SAFETY: The promise is live.
    unsafe { element_scroll(cx, this.cell(), kind, options, promise.as_ptr().cast()) };
}

fn scroll_with_coordinates(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    kind: ElementScroll,
    x: f64,
    y: f64,
    promise: WebIdlPromise,
) {
    // 2. If invoked with two arguments, follow these substeps:
    //     1. Let options be null converted to a ScrollToOptions dictionary. [WEBIDL]
    //     2. Let x and y be the arguments, respectively.
    //     3. Normalize non-finite values for x and y.
    //     4. Let the left dictionary member of options have the value x.
    //     5. Let the top dictionary member of options have the value y.
    // NB: scroll() and scrollBy() with options normalize the values.
    let options = libweb_rust::dom::cssom_view::ScrollToOptions {
        left: Some(x),
        top: Some(y),
        behavior: ScrollBehavior::Auto as u8,
    };
    // SAFETY: The promise is live.
    unsafe { element_scroll(cx, this.cell(), kind, options, promise.as_ptr().cast()) };
}

/// https://drafts.csswg.org/cssom-view/#dom-element-scrollintoview
pub(crate) fn scroll_into_view(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    promise: StoredPromise,
    arg: BooleanOrScrollIntoViewOptions,
) -> WebIdlResult<()> {
    // 1. Let behavior be "auto".
    // 2. Let block be "start".
    // 3. Let inline be "nearest".
    // 5. If arg is a ScrollIntoViewOptions dictionary, then:
    //    1. Set behavior to the behavior dictionary member of options.
    //    2. Set block to the block dictionary member of options.
    //    3. Set inline to the inline dictionary member of options.
    // 6. Otherwise, if arg is false, then set block to "end".
    let (behavior, block, inline, container) = match arg {
        BooleanOrScrollIntoViewOptions::Boolean(align_to_top) => (
            ScrollBehavior::Auto,
            if align_to_top {
                ScrollLogicalPosition::Start
            } else {
                ScrollLogicalPosition::End
            },
            ScrollLogicalPosition::Nearest,
            ScrollIntoViewContainer::All,
        ),
        BooleanOrScrollIntoViewOptions::ScrollIntoViewOptions(options) => (
            options.parent.behavior,
            options.block,
            options.inline,
            options.container,
        ),
    };
    let alignment = |position| match position {
        ScrollLogicalPosition::Start => ScrollIntoViewAlignment::Start,
        ScrollLogicalPosition::Center => ScrollIntoViewAlignment::Center,
        ScrollLogicalPosition::End => ScrollIntoViewAlignment::End,
        ScrollLogicalPosition::Nearest => ScrollIntoViewAlignment::Nearest,
    };
    scroll_element_into_view(
        this.cell(),
        behavior.into(),
        alignment(block),
        alignment(inline),
        matches!(container, ScrollIntoViewContainer::Nearest),
        Some(promise),
        ScrollIntoViewMode::Always,
    );
    Ok(())
}

/// https://drafts.csswg.org/cssom-view/#dom-element-scroll
pub(crate) fn scroll(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    promise: StoredPromise,
    options: ScrollToOptions,
) -> WebIdlResult<()> {
    let promise = promise.raw();
    scroll_with_options(this, cx, ElementScroll::Scroll, &options, promise);
    Ok(())
}

/// https://drafts.csswg.org/cssom-view/#dom-element-scroll
pub(crate) fn scroll_coordinates(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    promise: StoredPromise,
    x: f64,
    y: f64,
) -> WebIdlResult<()> {
    let promise = promise.raw();
    scroll_with_coordinates(this, cx, ElementScroll::Scroll, x, y, promise);
    Ok(())
}

/// https://drafts.csswg.org/cssom-view/#dom-element-scrollby
pub(crate) fn scroll_by(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    promise: StoredPromise,
    options: ScrollToOptions,
) -> WebIdlResult<()> {
    let promise = promise.raw();
    scroll_with_options(this, cx, ElementScroll::ScrollBy, &options, promise);
    Ok(())
}

/// https://drafts.csswg.org/cssom-view/#dom-element-scrollby
pub(crate) fn scroll_by_coordinates(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    promise: StoredPromise,
    x: f64,
    y: f64,
) -> WebIdlResult<()> {
    let promise = promise.raw();
    scroll_with_coordinates(this, cx, ElementScroll::ScrollBy, x, y, promise);
    Ok(())
}

fn pointer_capture(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    which: PointerCapture,
    pointer_id: i32,
) -> WebIdlResult<bool> {
    let mut exception = HookException::new();
    let mut result = false;
    // SAFETY: The slot holds no exception, and the node is a live element.
    let completed = unsafe {
        web_dom_element_pointer_capture(&raw mut exception, this.as_ptr(), which, pointer_id, &raw mut result)
    };
    if !completed {
        return Err(hook_exception(cx.vm(), &mut exception));
    }
    Ok(result)
}

/// https://w3c.github.io/pointerevents/#dom-element-setpointercapture
pub(crate) fn set_pointer_capture(this: &DomNode, cx: &BrandedCallContext<'_>, pointer_id: i32) -> WebIdlResult<()> {
    pointer_capture(this, cx, PointerCapture::Set, pointer_id)?;
    Ok(())
}

/// https://w3c.github.io/pointerevents/#dom-element-releasepointercapture
pub(crate) fn release_pointer_capture(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    pointer_id: i32,
) -> WebIdlResult<()> {
    pointer_capture(this, cx, PointerCapture::Release, pointer_id)?;
    Ok(())
}

/// https://w3c.github.io/pointerevents/#dom-element-haspointercapture
pub(crate) fn has_pointer_capture(this: &DomNode, cx: &BrandedCallContext<'_>, pointer_id: i32) -> WebIdlResult<bool> {
    pointer_capture(this, cx, PointerCapture::Has, pointer_id)
}

/// https://w3c.github.io/pointerlock/#dom-element-requestpointerlock
pub(crate) fn request_pointer_lock(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    promise: StoredPromise,
    options: crate::pointer_lock::pointer_lock_element_extensions::PointerLockOptions,
) -> WebIdlResult<()> {
    crate::pointer_lock::request_pointer_lock(cx.vm(), *this, promise, options.unadjusted_movement);
    Ok(())
}

/// https://fullscreen.spec.whatwg.org/#dom-element-requestfullscreen
pub(crate) fn request_fullscreen(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    promise: StoredPromise,
) -> WebIdlResult<()> {
    let promise = promise.raw();
    // SAFETY: The node is a live element, and the promise is live.
    unsafe { web_dom_element_request_fullscreen(this.as_ptr(), promise.as_ptr().cast()) };
    Ok(())
}

/// https://fullscreen.spec.whatwg.org/#dom-element-webkitrequestfullscreen
pub(crate) fn webkit_request_fullscreen(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // SAFETY: The node is a live element.
    unsafe { web_dom_element_request_fullscreen(this.as_ptr(), core::ptr::null_mut()) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-element-sethtml
pub(crate) fn set_html(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    html: Utf16String,
    options: SetHTMLOptions,
) -> WebIdlResult<()> {
    // 1. Let target be the target for HTML insertion given this.
    let target = target_for_html_insertion(this, cx);

    // 2. Filter and set HTML given target, html, options, and Safe.
    filter_and_set_html(
        &target,
        cx,
        &html,
        InsertionOptions::SetHTML(options),
        FragmentParserMode::Safe,
    )
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-element-appendhtml
pub(crate) fn append_html(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    html: Utf16String,
    options: SetHTMLOptions,
) -> WebIdlResult<()> {
    // 1. Let target be the target for HTML insertion given this.
    let target = target_for_html_insertion(this, cx);

    // 2. Filter and pre-insert HTML given target, null, html, options, and Safe.
    filter_and_pre_insert_html(
        &target,
        cx,
        None,
        &html,
        InsertionOptions::SetHTML(options),
        FragmentParserMode::Safe,
    )
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-element-prependhtml
pub(crate) fn prepend_html(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    html: Utf16String,
    options: SetHTMLOptions,
) -> WebIdlResult<()> {
    // 1. Let target be the target for HTML insertion given this.
    let target = target_for_html_insertion(this, cx);

    // 2. Filter and pre-insert HTML given target, target's first child, html, options, and Safe.
    filter_and_pre_insert_html(
        &target,
        cx,
        tree_link(&target, cx, TreeLink::FirstChild).as_ref(),
        &html,
        InsertionOptions::SetHTML(options),
        FragmentParserMode::Safe,
    )
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-element-sethtmlunsafe
pub(crate) fn set_html_unsafe(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    html: TrustedHTMLOrDOMString,
    options: SetHTMLUnsafeOptionsOrTrustedHTMLParserOptions,
) -> WebIdlResult<()> {
    // 1. Let (compliantHTML, compliantOptions) be the result of invoking the get trusted type compliant input algorithm
    //    with this's relevant global object, html, options, and "Element setHTMLUnsafe".
    let (compliant_html, compliant_options) = get_trusted_type_compliant_input(
        cx.vm(),
        relevant_global_object_of_node_document(this),
        html,
        options,
        "Element setHTMLUnsafe",
        DocumentType::Html,
        true,
    )?;

    // 2. Let target be the target for HTML insertion given this.
    let target = target_for_html_insertion(this, cx);

    // 3. Filter and set HTML given target, compliantHTML, compliantOptions, and Unsafe.
    filter_and_set_html(
        &target,
        cx,
        &compliant_html,
        compliant_options.into(),
        FragmentParserMode::Unsafe,
    )
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-element-appendhtmlunsafe
pub(crate) fn append_html_unsafe(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    html: TrustedHTMLOrDOMString,
    options: SetHTMLUnsafeOptionsOrTrustedHTMLParserOptions,
) -> WebIdlResult<()> {
    // 1. Let (compliantHTML, compliantOptions) be the result of invoking the get trusted type compliant input algorithm
    //    with this's relevant global object, html, options, and "Element appendHTMLUnsafe".
    let (compliant_html, compliant_options) = get_trusted_type_compliant_input(
        cx.vm(),
        relevant_global_object_of_node_document(this),
        html,
        options,
        "Element appendHTMLUnsafe",
        DocumentType::Html,
        true,
    )?;

    // 2. Let target be the target for HTML insertion given this.
    let target = target_for_html_insertion(this, cx);

    // 3. Filter and pre-insert HTML given target, null, compliantHTML, compliantOptions, and Unsafe.
    filter_and_pre_insert_html(
        &target,
        cx,
        None,
        &compliant_html,
        compliant_options.into(),
        FragmentParserMode::Unsafe,
    )
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-element-prependhtmlunsafe
pub(crate) fn prepend_html_unsafe(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    html: TrustedHTMLOrDOMString,
    options: SetHTMLUnsafeOptionsOrTrustedHTMLParserOptions,
) -> WebIdlResult<()> {
    // 1. Let (compliantHTML, compliantOptions) be the result of invoking the get trusted type compliant input algorithm
    //    with this's relevant global object, html, options, and "Element prependHTMLUnsafe".
    let (compliant_html, compliant_options) = get_trusted_type_compliant_input(
        cx.vm(),
        relevant_global_object_of_node_document(this),
        html,
        options,
        "Element prependHTMLUnsafe",
        DocumentType::Html,
        true,
    )?;

    // 2. Let target be the target for HTML insertion given this.
    let target = target_for_html_insertion(this, cx);

    // 3. Filter and pre-insert HTML given target, target's first child, compliantHTML, compliantOptions, and Unsafe.
    filter_and_pre_insert_html(
        &target,
        cx,
        tree_link(&target, cx, TreeLink::FirstChild).as_ref(),
        &compliant_html,
        compliant_options.into(),
        FragmentParserMode::Unsafe,
    )
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-element-innerhtml
pub(crate) fn inner_html(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<TrustedHTMLOrDOMString> {
    // Element's innerHTML getter steps are to return the result of running fragment serializing algorithm steps with
    // this and true.
    fragment_serializing_algorithm_steps(this, cx, true, false).map(TrustedHTMLOrDOMString::DOMString)
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-element-innerhtml
pub(crate) fn set_inner_html(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    value: TrustedHTMLOrDOMString,
) -> WebIdlResult<()> {
    // 1. Let (compliantString, compliantOptions) be the result of invoking the get trusted type compliant input
    //    algorithm with this's relevant global object, the given value, a new SetHTMLUnsafeOptions dictionary,
    //    "Element innerHTML", this's node document's type, and false.
    let (compliant_string, trusted_options) =
        get_trusted_type_compliant_input_for_legacy_sink(cx.vm(), this, value, "Element innerHTML", false)?;

    set_inner_html_to_compliant_input(this, cx, &compliant_string, trusted_options)
}

/// The innerHTML setter steps of Element that follow the get trusted type compliant input algorithm.
fn set_inner_html_to_compliant_input(
    this: &DomNode,
    cx: impl OnMainThread,
    compliant_string: &Utf16String,
    trusted_options: Option<Ref<TrustedHTMLParserOptions>>,
) -> WebIdlResult<()> {
    // 2. Let target be the target for HTML insertion given this.
    let target = target_for_html_insertion(this, cx);

    // NB: Where target is this and no Trusted Types default policy gave options, LibWeb first tries to insert the nodes
    //     that the fast fragment parser parses, and the fragment parser then skips its own fast path.
    let fast_path = match trusted_options {
        Some(_) => FragmentFastPath::Allow,
        None if target == *this
            && dom_bindings::replace_all_with_fast_parsed_html(cx, this.cell(), compliant_string) =>
        {
            return Ok(());
        }
        None => FragmentFastPath::Skip,
    };

    // 3. Filter and set HTML given target, compliantString, compliantOptions, and Legacy.
    filter_and_set_html_with_fast_path(
        &target,
        cx,
        compliant_string,
        InsertionOptions::legacy(trusted_options, false),
        FragmentParserMode::Legacy,
        fast_path,
    )
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-element-outerhtml
pub(crate) fn outer_html(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<TrustedHTMLOrDOMString> {
    // 1. Let element be a fictional node whose only child is this.
    // 2. Return the result of running fragment serializing algorithm steps with element and true.
    fragment_serializing_algorithm_steps(this, cx, true, true).map(TrustedHTMLOrDOMString::DOMString)
}

/// The dictionary GetHTMLOptions of DOM/Element.idl.
pub(crate) struct GetHTMLOptions<'vm> {
    pub(crate) serializable_shadow_roots: bool,
    pub(crate) shadow_roots: MarkedVec<'vm, CppInterface>,
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-element-gethtml
pub(crate) fn get_html(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    options: GetHTMLOptions<'_>,
) -> WebIdlResult<Utf16String> {
    // Element's getHTML(options) method steps are to return the result of HTML fragment serialization algorithm with
    // this, options["serializableShadowRoots"], and options["shadowRoots"].
    Ok(html_fragment_serialization(
        this,
        cx,
        options.serializable_shadow_roots,
        &options.shadow_roots.to_vec(),
    ))
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-element-outerhtml
pub(crate) fn set_outer_html(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    value: TrustedHTMLOrDOMString,
) -> WebIdlResult<()> {
    // 1. Let (compliantString, compliantOptions) be the result of invoking the get trusted type compliant input
    //    algorithm with this's relevant global object, the given value, a new SetHTMLUnsafeOptions dictionary,
    //    "Element outerHTML", this's node document's type, and false.
    let (compliant_string, trusted_options) =
        get_trusted_type_compliant_input_for_legacy_sink(cx.vm(), this, value, "Element outerHTML", false)?;

    set_outer_html_to_compliant_input(this, cx, &compliant_string, trusted_options)
}

fn parent_of(node: &DomNode, cx: impl OnMainThread) -> Option<DomNode> {
    // SAFETY: The node is wrapped before anything calls into C++.
    unsafe { dom_bindings::tree_link(cx, node.cell(), TreeLink::Parent) }.map(node_of)
}

fn node_is_a(node: &DomNode, cx: impl OnMainThread, class: NodeClassId) -> bool {
    dom_bindings::node_is_a(cx, node.cell(), class)
}

/// The outerHTML setter steps that follow the get trusted type compliant input algorithm.
fn set_outer_html_to_compliant_input(
    this: &DomNode,
    cx: impl OnMainThread,
    compliant_string: &Utf16String,
    trusted_options: Option<Ref<TrustedHTMLParserOptions>>,
) -> WebIdlResult<()> {
    // 2. Let parent be this's parent.
    // 3. If parent is null, return. There would be no way to obtain a reference to the nodes created even if the
    //    remaining steps were run.
    let Some(mut parent) = parent_of(this, cx) else {
        return Ok(());
    };

    // 4. If parent is a Document, throw a "NoModificationAllowedError" DOMException.
    if node_is_a(&parent, cx, NodeClassId::Document) {
        return Err(dom_exception(
            "NoModificationAllowedError",
            "Cannot set outer HTML on document",
        ));
    }

    // 5. If parent is a DocumentFragment, set parent to the result of creating an element given this's node document,
    //    "body", and the HTML namespace.
    if node_is_a(&parent, cx, NodeClassId::DocumentFragment) {
        parent = create_body_element(this)?;
    }

    // 6. Let fragment be the result of invoking the fragment parsing algorithm steps given parent, compliantString,
    //    compliantOptions, and Legacy.
    let fragment = fragment_parsing_algorithm_steps(
        &parent,
        cx,
        compliant_string,
        InsertionOptions::legacy(trusted_options, false),
        FragmentParserMode::Legacy,
        FragmentFastPath::Allow,
    )?;

    // 7. Replace this with fragment within this's parent.
    let parent = parent_of(this, cx).expect("parsing a fragment does not remove this");
    check_validity(dom_bindings::replace_child(
        cx,
        parent.cell(),
        fragment.cell(),
        this.cell(),
    ))?;
    Ok(())
}

/// The positions of insertAdjacentHTML().
#[derive(Clone, Copy, PartialEq, Eq)]
enum AdjacentPosition {
    BeforeBegin,
    AfterBegin,
    BeforeEnd,
    AfterEnd,
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-element-insertadjacenthtml
pub(crate) fn insert_adjacent_html(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    position: Utf16String,
    string: TrustedHTMLOrDOMString,
) -> WebIdlResult<()> {
    // 1. Let (compliantString, compliantOptions) be the result of invoking the get trusted type compliant input
    //    algorithm with this's relevant global object, string, a new SetHTMLUnsafeOptions dictionary, "Element
    //    insertAdjacentHTML", this's node document's type, and false.
    let (compliant_string, trusted_options) =
        get_trusted_type_compliant_input_for_legacy_sink(cx.vm(), this, string, "Element insertAdjacentHTML", false)?;

    // 2. Let context be null.
    // 3. Use the first matching item from this list:
    let position = Utf16View::of_string(&position);
    let position = if position.equals_ignoring_ascii_case(Utf16View::Ascii(b"beforebegin")) {
        AdjacentPosition::BeforeBegin
    } else if position.equals_ignoring_ascii_case(Utf16View::Ascii(b"afterend")) {
        AdjacentPosition::AfterEnd
    } else if position.equals_ignoring_ascii_case(Utf16View::Ascii(b"afterbegin")) {
        AdjacentPosition::AfterBegin
    } else if position.equals_ignoring_ascii_case(Utf16View::Ascii(b"beforeend")) {
        AdjacentPosition::BeforeEnd
    } else {
        // -> Otherwise
        //    Throw a "SyntaxError" DOMException.
        return Err(dom_exception(
            "SyntaxError",
            "insertAdjacentHTML: invalid position argument",
        ));
    };
    let mut context = match position {
        // -> If position is an ASCII case-insensitive match for the string "beforebegin"
        // -> If position is an ASCII case-insensitive match for the string "afterend"
        AdjacentPosition::BeforeBegin | AdjacentPosition::AfterEnd => {
            // 1. Set context to this's parent.
            let context = parent_of(this, cx);

            // 2. If context is null or a Document, throw a "NoModificationAllowedError" DOMException.
            match context {
                Some(context) if !node_is_a(&context, cx, NodeClassId::Document) => context,
                _ => {
                    return Err(dom_exception(
                        "NoModificationAllowedError",
                        "insertAdjacentHTML: context is null or a Document",
                    ));
                }
            }
        }
        // -> If position is an ASCII case-insensitive match for the string "afterbegin"
        // -> If position is an ASCII case-insensitive match for the string "beforeend"
        //    Set context to this.
        AdjacentPosition::AfterBegin | AdjacentPosition::BeforeEnd => *this,
    };

    // 4. If context is not an Element or all of the following are true:
    //    - context's node document is an HTML document;
    //    - context's local name is "html"; and
    //    - context's namespace is the HTML namespace,
    //    then set context to the result of creating an element given this's node document, "body", and the HTML
    //    namespace.
    if !node_is_a(&context, cx, NodeClassId::Element) || is_html_element_of_html_document(&context, cx) {
        context = create_body_element(this)?;
    }

    // 5. Let fragment be the result of invoking the fragment parsing algorithm steps given context, compliantString,
    //    compliantOptions, and Legacy.
    let fragment = fragment_parsing_algorithm_steps(
        &context,
        cx,
        &compliant_string,
        InsertionOptions::legacy(trusted_options, false),
        FragmentParserMode::Legacy,
        FragmentFastPath::Allow,
    )?;

    // 6. Use the first matching item from this list:
    // SAFETY: The node is wrapped before anything calls into C++.
    let tree_link = |link| unsafe { dom_bindings::tree_link(cx, this.cell(), link) }.map(node_of);
    match position {
        // -> If position is an ASCII case-insensitive match for the string "beforebegin"
        //    Insert fragment into this's parent before this.
        AdjacentPosition::BeforeBegin => insert(
            &fragment,
            &parent_of(this, cx).expect("parsing a fragment does not remove this"),
            Some(this),
        ),
        // -> If position is an ASCII case-insensitive match for the string "afterbegin"
        //    Insert fragment into this before its first child.
        AdjacentPosition::AfterBegin => insert(&fragment, this, tree_link(TreeLink::FirstChild).as_ref()),
        // -> If position is an ASCII case-insensitive match for the string "beforeend"
        //    Append fragment to this.
        AdjacentPosition::BeforeEnd => {
            check_validity(dom_bindings::pre_insert(cx, this.cell(), fragment.cell(), None))?;
        }
        // -> If position is an ASCII case-insensitive match for the string "afterend"
        //    Insert fragment into this's parent before this's next sibling.
        AdjacentPosition::AfterEnd => insert(
            &fragment,
            &parent_of(this, cx).expect("parsing a fragment does not remove this"),
            tree_link(TreeLink::NextSibling).as_ref(),
        ),
    }
    Ok(())
}

/// Whether the element's node document is an HTML document, its local name is "html", and its namespace is the HTML
/// namespace.
pub(crate) fn is_html_element_of_html_document(element: &DomNode, cx: impl OnMainThread) -> bool {
    let (local_name, namespace) = (
        dom_bindings::element_name_part(cx, element.cell(), ElementNamePart::LocalName)
            .expect("an element has a local name"),
        dom_bindings::element_name_part(cx, element.cell(), ElementNamePart::Namespace),
    );
    !is_in_xml_document(element)
        && Utf16View::of_fly_string(&local_name) == "html"
        && namespace.is_some_and(|namespace| Utf16View::of_fly_string(&namespace) == HTML_NAMESPACE)
}

/// Sets the innerHTML of the element for C++, which has no Trusted Types step: false if the steps threw.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_dom_element_set_inner_html(element: &NodeCell, html: usize) -> bool {
    // SAFETY: C++ gives its reference to the string.
    let html = unsafe { Utf16String::from_raw_owned(html) };
    // SAFETY: Guaranteed by the caller.
    let cx = unsafe { OnMainThreadByContract::new() };
    set_inner_html_to_compliant_input(&node_of(element), cx, &html, None).is_ok()
}

/// Sets the outerHTML of the element for C++, which has no Trusted Types step: false if the steps threw.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_dom_element_set_outer_html(element: &NodeCell, html: usize) -> bool {
    // SAFETY: C++ gives its reference to the string.
    let html = unsafe { Utf16String::from_raw_owned(html) };
    // SAFETY: Guaranteed by the caller.
    let cx = unsafe { OnMainThreadByContract::new() };
    set_outer_html_to_compliant_input(&node_of(element), cx, &html, None).is_ok()
}
