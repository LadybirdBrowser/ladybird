/*
 * Copyright (c) 2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2025, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Looking up custom element registries and custom element definitions, which the Rust bindings define, see
//! Bindings/Rust/src/html/custom_element_registry.rs.

use core::ffi::c_void;
use core::ptr::NonNull;

use crate::dom::attributes::HTML_NAMESPACE;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::shadow_root::is_valid_custom_element_name;
use crate::dom::strings::units_equal_ascii;

crate::stage::main_thread_ffi_entries!(without_host);

/// Which name of a custom element definition the bindings give.
/// NB: Laid out as DefinitionName of the bindings.
#[repr(u8)]
#[derive(Clone, Copy)]
enum DefinitionName {
    Name = 0,
    LocalName = 1,
}

unsafe extern "C" {
    /// The custom element registry of the document.
    fn web_dom_document_custom_element_registry(document: NonNull<NodeCell>) -> RawCustomElementRegistry;
    /// The custom element registry of the element.
    fn web_dom_element_custom_element_registry(element: NonNull<NodeCell>) -> RawCustomElementRegistry;
    /// The custom element registry of the shadow root.
    fn web_dom_shadow_root_custom_element_registry(shadow_root: NonNull<NodeCell>) -> RawCustomElementRegistry;
    fn web_dom_element_set_custom_element_registry(element: NonNull<NodeCell>, registry: RawCustomElementRegistry);
    fn web_dom_element_keep_custom_element_registry_null(element: NonNull<NodeCell>) -> bool;
    fn web_dom_element_set_keep_custom_element_registry_null(element: NonNull<NodeCell>, keep: bool);

    // NB: These are exports of the Rust bindings, which build.rs leaves out of the header for C++.
    fn web_rust_custom_element_registry_definition_with_name_and_local_name(
        registry: CustomElementRegistry,
        name: usize,
        local_name: usize,
    ) -> Option<CustomElementDefinition>;
    fn web_rust_custom_element_registry_is_scoped(registry: CustomElementRegistry) -> bool;
    fn web_rust_custom_element_definition_name(definition: CustomElementDefinition, which: DefinitionName) -> usize;
}

/// A live HTML::CustomElementRegistry.
#[repr(transparent)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct CustomElementRegistry(NonNull<c_void>);

impl CustomElementRegistry {
    pub(crate) fn cell(self) -> NonNull<c_void> {
        self.0
    }

    /// The custom element registry of `document`.
    pub(crate) fn of_document(document: NodeRef) -> Option<Self> {
        // SAFETY: The document is live.
        unsafe { web_dom_document_custom_element_registry(NonNull::from(document.cell())).get() }
    }

    /// https://html.spec.whatwg.org/multipage/custom-elements.html#is-scoped
    pub(crate) fn is_scoped(self) -> bool {
        // SAFETY: The registry is live.
        unsafe { web_rust_custom_element_registry_is_scoped(self) }
    }

    /// The definition in the custom element definition set of this whose name is `name` and whose local name is
    /// `local_name`, the raw words of live interned strings, if any.
    fn definition_with_name_and_local_name(self, name: usize, local_name: usize) -> Option<CustomElementDefinition> {
        // SAFETY: The registry and the strings are live.
        unsafe { web_rust_custom_element_registry_definition_with_name_and_local_name(self, name, local_name) }
    }
}

/// An HTML::CustomElementRegistry that C++ passes or gets, or null.
#[repr(transparent)]
#[derive(Clone, Copy)]
pub struct RawCustomElementRegistry(*mut c_void);

impl RawCustomElementRegistry {
    #[inline(always)]
    pub const fn null() -> Self {
        Self(core::ptr::null_mut())
    }

    #[inline(always)]
    pub fn is_null(self) -> bool {
        self.0.is_null()
    }

    /// The registry, if it is not null.
    ///
    /// # Safety
    ///
    /// The registry must be null or live, and live for as long as what this returns is used.
    pub(crate) unsafe fn get(self) -> Option<CustomElementRegistry> {
        NonNull::new(self.0).map(CustomElementRegistry)
    }
}

impl RawCustomElementRegistry {
    /// The custom element registry at `registry`, or null.
    #[inline(always)]
    pub const fn from_raw(registry: *mut c_void) -> Self {
        Self(registry)
    }
}

impl From<Option<CustomElementRegistry>> for RawCustomElementRegistry {
    fn from(registry: Option<CustomElementRegistry>) -> Self {
        Self(registry.map_or(core::ptr::null_mut(), |registry| registry.0.as_ptr()))
    }
}

/// An HTML::CustomElementDefinition that C++ gets, or null.
#[repr(transparent)]
#[derive(Clone, Copy)]
pub struct RawCustomElementDefinition(*mut c_void);

impl From<Option<CustomElementDefinition>> for RawCustomElementDefinition {
    fn from(definition: Option<CustomElementDefinition>) -> Self {
        Self(definition.map_or(core::ptr::null_mut(), |definition| definition.0.as_ptr()))
    }
}

/// A live custom element definition.
#[repr(transparent)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct CustomElementDefinition(NonNull<c_void>);

impl CustomElementDefinition {
    /// Whether the name of the definition equals its local name, which it does for an autonomous custom element.
    pub(crate) fn name_equals_local_name(self) -> bool {
        // NB: Equal interned strings have the same raw word.
        // SAFETY: The definition is live.
        unsafe {
            web_rust_custom_element_definition_name(self, DefinitionName::Name)
                == web_rust_custom_element_definition_name(self, DefinitionName::LocalName)
        }
    }
}

/// Sets the custom element registry of `element` to `registry`.
pub(crate) fn set_custom_element_registry(element: NodeRef, registry: Option<CustomElementRegistry>) {
    // SAFETY: The element and the registry are live.
    unsafe { web_dom_element_set_custom_element_registry(NonNull::from(element.cell()), registry.into()) };
}

/// Sets the keep custom element registry null of `element` to `keep`.
pub(crate) fn set_keep_custom_element_registry_null(element: NodeRef, keep: bool) {
    // SAFETY: The element is live.
    unsafe { web_dom_element_set_keep_custom_element_registry_null(NonNull::from(element.cell()), keep) };
}

/// The keep custom element registry null of `element`.
/// https://dom.spec.whatwg.org/#element-keep-custom-element-registry-null
pub(crate) fn keep_custom_element_registry_null(element: NodeRef) -> bool {
    // SAFETY: The element is live.
    unsafe { web_dom_element_keep_custom_element_registry_null(NonNull::from(element.cell())) }
}

/// https://dom.spec.whatwg.org/#is-a-global-custom-element-registry
pub(crate) fn is_a_global_custom_element_registry(registry: Option<CustomElementRegistry>) -> bool {
    // Null or a CustomElementRegistry object registry is a global custom element registry if registry is non-null and
    // registry's is scoped is false.
    registry.is_some_and(|registry| !registry.is_scoped())
}

/// https://html.spec.whatwg.org/multipage/custom-elements.html#look-up-a-custom-element-registry
pub(crate) fn look_up_a_custom_element_registry(node: NodeRef) -> Option<CustomElementRegistry> {
    // To look up a custom element registry, given a Node object node:
    // 1. If node is an Element object, then return node's custom element registry.
    if node.is_element() {
        // SAFETY: The element is live.
        return unsafe { web_dom_element_custom_element_registry(NonNull::from(node.cell())).get() };
    }

    // 2. If node is a ShadowRoot object, then return node's custom element registry.
    if node.is_shadow_root() {
        // SAFETY: The shadow root is live.
        return unsafe { web_dom_shadow_root_custom_element_registry(NonNull::from(node.cell())).get() };
    }

    // 3. If node is a Document object, then return node's custom element registry.
    if node.class_id().is_a(NodeClassId::Document) {
        return CustomElementRegistry::of_document(node);
    }

    // 4. Return null.
    None
}

/// https://html.spec.whatwg.org/multipage/custom-elements.html#look-up-a-custom-element-definition
///
/// `name` is namespace and localName.
pub(crate) fn look_up_a_custom_element_definition(
    registry: Option<CustomElementRegistry>,
    name: &QualifiedNameImpl,
    is: Option<&ak::Utf16FlyString>,
) -> Option<CustomElementDefinition> {
    // 1. If registry is null, then return null.
    let registry = registry?;

    // 2. If namespace is not the HTML namespace, then return null.
    if !name
        .namespace()
        .is_some_and(|namespace| units_equal_ascii(namespace.units(), HTML_NAMESPACE))
    {
        return None;
    }

    // OPTIMIZATION: Without an `is` value, an ordinary built-in local name cannot match either kind of custom
    //               element definition. Avoid searching the registry for names that cannot be registered.
    if is.is_none() && !is_valid_custom_element_name(name.local_name()) {
        return None;
    }

    // 3. If registry's custom element definition set contains an item with name and local name both equal to
    //    localName, then return that item.
    let local_name = name.local_name().raw_identity();
    if let Some(definition) = registry.definition_with_name_and_local_name(local_name, local_name) {
        return Some(definition);
    }

    // 4. If registry's custom element definition set contains an item with name equal to is and local name equal to
    //    localName, then return that item.
    // 5. Return null.

    // NB: If `is` has no value, it can never match as custom element definitions always have a name and localName.
    registry.definition_with_name_and_local_name(is?.raw_identity(), local_name)
}

/// The result of looking up a custom element definition given `registry`, the namespace and local name of `name`, and
/// the interned string whose raw word is `is`, 0 for null, for C++.
/// https://html.spec.whatwg.org/multipage/custom-elements.html#look-up-a-custom-element-definition
///
/// # Safety
///
/// `registry` must be null or live, `name` live parts of a qualified name, and `is` 0 or the raw word of a live interned
/// string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_look_up_a_custom_element_definition(
    registry: RawCustomElementRegistry,
    name: &QualifiedNameImpl,
    is: usize,
) -> RawCustomElementDefinition {
    // SAFETY: Guaranteed by the caller.
    let (registry, is) = unsafe {
        (
            registry.get(),
            (is != 0).then(|| ak::Utf16FlyString::from_raw_borrowed(is)),
        )
    };
    look_up_a_custom_element_definition(registry, name, is.as_ref()).into()
}

/// The result of looking up a custom element registry given `node`, for C++.
/// https://html.spec.whatwg.org/multipage/custom-elements.html#look-up-a-custom-element-registry
///
/// # Safety
///
/// `node` must be a live node, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_look_up_a_custom_element_registry(node: &NodeCell) -> RawCustomElementRegistry {
    // SAFETY: Guaranteed by the caller.
    let (_, node) = unsafe { main_thread_and_node(node) };
    look_up_a_custom_element_registry(node).into()
}
