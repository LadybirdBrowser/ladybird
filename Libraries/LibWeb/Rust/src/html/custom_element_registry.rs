/*
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2021-2025, Luke Wilde <luke@ladybird.org>
 * Copyright (c) 2021-2026, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2024, Matthew Olsson <mattco@serenityos.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2025, Simon Farre <simon.farre.cx@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Looking up custom element registries and custom element definitions, which the Rust bindings define, see
//! Bindings/Rust/src/html/custom_element_registry.rs, and the steps of a registry that walk the elements of a tree.

use core::cell::Cell;
use core::cell::RefCell;
use core::ffi::c_void;
use core::ptr::NonNull;

use libgc_api::Trace;

use super::custom_element_algorithms::try_to_upgrade;
use super::custom_element_reactions::enqueue_a_custom_element_upgrade_reaction;
use crate::dom::attributes::HTML_NAMESPACE;
use crate::dom::element_core::ELEMENT_IS_FORM_ASSOCIATED_CUSTOM;
use crate::dom::element_core::ELEMENT_USES_DOCUMENT_GLOBAL_CUSTOM_ELEMENT_REGISTRY;
use crate::dom::element_factory::ElementRegistry;
use crate::dom::hooks::custom_element_hooks;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::rare_extras::ensure_rare_extras;
use crate::dom::rare_extras::rare_extras;
use crate::dom::shadow_root::is_valid_custom_element_name;
use crate::dom::strings::units_equal_ascii;
use crate::dom::trace::WrappableMember;
use crate::dom::tree::for_each_shadow_including_descendant;
use crate::dom::tree::for_each_shadow_including_inclusive_descendant;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The names of a custom element definition that the bindings give.
#[repr(u8)]
#[derive(Clone, Copy)]
pub enum DefinitionName {
    Name = 0,
    LocalName = 1,
}

/// The flags of a custom element definition that the bindings give, as CustomElementDefinition.cpp numbers them.
#[repr(u8)]
#[derive(Clone, Copy)]
pub enum DefinitionFlag {
    FormAssociated = 0,
    DisableInternals = 1,
    DisableShadow = 2,
}

/// The lifecycle callbacks of a custom element definition.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LifecycleCallback {
    ConnectedCallback = 0,
    DisconnectedCallback = 1,
    ConnectedMoveCallback = 2,
    AdoptedCallback = 3,
    AttributeChangedCallback = 4,
    FormAssociatedCallback = 5,
    FormResetCallback = 6,
    FormDisabledCallback = 7,
    FormStateRestoreCallback = 8,
}

unsafe extern "C" {
    /// Has the collections of the form controls of the document filter its elements again.
    fn web_dom_document_bump_form_controls_version(document: NonNull<NodeCell>);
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
        document.document_core().custom_element_registry().get()
    }

    /// https://html.spec.whatwg.org/multipage/custom-elements.html#is-scoped
    pub(crate) fn is_scoped(self) -> bool {
        // SAFETY: The registry is live.
        unsafe { (custom_element_hooks().is_scoped)(Some(self).into()) }
    }

    /// Appends `document` to the scoped document set of the registry.
    /// https://html.spec.whatwg.org/multipage/custom-elements.html#scoped-document-set
    pub(crate) fn append_scoped_document(self, document: NodeRef) {
        // SAFETY: The registry and the document are live.
        unsafe { (custom_element_hooks().append_scoped_document)(Some(self).into(), document) };
    }

    /// The definition in the custom element definition set of this whose name is `name` and whose local name is
    /// `local_name`, the raw words of live interned strings, if any.
    fn definition_with_name_and_local_name(self, name: usize, local_name: usize) -> Option<CustomElementDefinition> {
        // SAFETY: The registry and the strings are live.
        unsafe {
            (custom_element_hooks().definition_with_name_and_local_name)(Some(self).into(), name, local_name).get()
        }
    }
}

/// A field that holds a custom element registry or null, laid out as C++'s GC::Member<HTML::CustomElementRegistry>,
/// which is what C++ sees it as.
#[derive(Trace)]
#[repr(transparent)]
pub struct CustomElementRegistryMember(WrappableMember);

impl CustomElementRegistryMember {
    #[inline(always)]
    pub(crate) const fn null() -> Self {
        Self(WrappableMember::null())
    }

    #[inline(always)]
    pub(crate) fn get(&self) -> Option<CustomElementRegistry> {
        self.0.get().map(CustomElementRegistry)
    }

    #[inline(always)]
    pub(crate) fn set(&self, registry: Option<CustomElementRegistry>) {
        match registry {
            Some(registry) => self.0.set(registry.0),
            None => self.0.clear(),
        }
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

    /// The start of the cell of the registry, or null.
    #[inline(always)]
    pub fn as_ptr(self) -> *mut c_void {
        self.0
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

impl RawCustomElementDefinition {
    /// The custom element definition at `definition`, or null.
    #[inline(always)]
    pub const fn from_raw(definition: *mut c_void) -> Self {
        Self(definition)
    }

    /// The start of the cell of the definition, or null.
    #[inline(always)]
    pub fn as_ptr(self) -> *mut c_void {
        self.0
    }

    /// The definition, if it is not null.
    ///
    /// # Safety
    ///
    /// The definition must be null or live, and live for as long as what this returns is used.
    pub(crate) unsafe fn get(self) -> Option<CustomElementDefinition> {
        NonNull::new(self.0).map(CustomElementDefinition)
    }
}

/// A live WebIDL::CallbackType.
#[repr(transparent)]
#[derive(Clone, Copy)]
pub struct CallbackType(NonNull<c_void>);

impl CallbackType {
    /// The callback whose live cell starts at `cell`.
    pub(crate) fn from_cell(cell: NonNull<c_void>) -> Self {
        Self(cell)
    }

    pub(crate) fn cell(self) -> NonNull<c_void> {
        self.0
    }
}

/// A live custom element definition.
#[repr(transparent)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct CustomElementDefinition(NonNull<c_void>);

impl CustomElementDefinition {
    /// The definition whose live cell starts at `cell`.
    pub(crate) fn from_cell(cell: NonNull<c_void>) -> Self {
        Self(cell)
    }

    pub(crate) fn cell(self) -> NonNull<c_void> {
        self.0
    }

    /// https://html.spec.whatwg.org/multipage/custom-elements.html#concept-custom-element-definition-disable-shadow
    pub(crate) fn disable_shadow(self) -> bool {
        // SAFETY: The definition is live.
        unsafe { (custom_element_hooks().definition_flag)(Some(self).into(), DefinitionFlag::DisableShadow) }
    }

    /// The value of the entry in the lifecycle callbacks of the definition with key `callback_name`.
    /// https://html.spec.whatwg.org/multipage/custom-elements.html#concept-custom-element-definition-lifecycle-callbacks
    pub(crate) fn lifecycle_callback(self, callback_name: LifecycleCallback) -> Option<CallbackType> {
        // SAFETY: The definition is live.
        unsafe { (custom_element_hooks().definition_lifecycle_callback)(Some(self).into(), callback_name) }
            .map(CallbackType::from_cell)
    }

    /// Whether the observed attributes of the definition contain the live interned string whose raw word is
    /// `attribute_name`.
    /// https://html.spec.whatwg.org/multipage/custom-elements.html#concept-custom-element-definition-observed-attributes
    pub(crate) fn observes_attribute(self, attribute_name: usize) -> bool {
        // SAFETY: The definition is live.
        unsafe { (custom_element_hooks().definition_observes_attribute)(Some(self).into(), attribute_name) }
    }

    /// https://html.spec.whatwg.org/multipage/custom-elements.html#concept-custom-element-definition-form-associated
    fn is_form_associated(self) -> bool {
        // SAFETY: The definition is live.
        unsafe { (custom_element_hooks().definition_flag)(Some(self).into(), DefinitionFlag::FormAssociated) }
    }

    /// Whether the name of the definition equals its local name, which it does for an autonomous custom element.
    pub(crate) fn name_equals_local_name(self) -> bool {
        let name = |which| {
            // SAFETY: The definition is live.
            unsafe { (custom_element_hooks().definition_name)(Some(self).into(), which) }
        };
        // NB: Equal interned strings have the same raw word.
        name(DefinitionName::Name) == name(DefinitionName::LocalName)
    }
}

/// What an element that is or can become a custom element keeps of its custom elements state beyond the state itself,
/// in its rare extras. Most elements use the global custom element registry of their document, which a flag says.
pub(crate) struct CustomElementFields {
    /// https://dom.spec.whatwg.org/#element-custom-element-registry
    registry: CustomElementRegistryMember,
    /// https://dom.spec.whatwg.org/#concept-element-custom-element-definition
    definition: WrappableMember,
    /// https://dom.spec.whatwg.org/#concept-element-is-value
    is_value: RefCell<Option<ak::Utf16FlyString>>,
    /// https://dom.spec.whatwg.org/#element-keep-custom-element-registry-null
    keep_registry_null: Cell<bool>,
}

impl Default for CustomElementFields {
    fn default() -> Self {
        Self {
            registry: CustomElementRegistryMember::null(),
            definition: WrappableMember::null(),
            is_value: RefCell::new(None),
            keep_registry_null: Cell::new(false),
        }
    }
}

// SAFETY: Visits the cells the fields hold, in memory the element owns.
unsafe impl Trace for CustomElementFields {
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        self.registry.trace(visitor);
        self.definition.trace(visitor);
    }
}

/// The custom element fields of `element`, if it keeps any.
#[inline(always)]
fn fields<'a>(element: NodeRef) -> Option<&'a CustomElementFields> {
    rare_extras(element).map(|extras| &extras.custom_element)
}

/// The custom element fields of `element`, which it is given if it keeps none yet.
#[inline(always)]
fn ensure_fields<'a>(main_thread: &mut MainThread<'_>, element: NodeRef) -> &'a CustomElementFields {
    &ensure_rare_extras(main_thread, element).custom_element
}

/// The custom element registry of `element`.
/// https://dom.spec.whatwg.org/#element-custom-element-registry
fn custom_element_registry(element: NodeRef) -> Option<CustomElementRegistry> {
    let core = element.element_core().expect("an element has an element core");
    if core.flags() & ELEMENT_USES_DOCUMENT_GLOBAL_CUSTOM_ELEMENT_REGISTRY != 0 {
        let document = element.document();
        return ElementRegistry::of_effective_global_registry(document).registry(document);
    }
    fields(element)?.registry.get()
}

/// Sets the custom element registry of `element` to `registry`.
pub(crate) fn set_custom_element_registry(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    registry: Option<CustomElementRegistry>,
) {
    let uses_document_global_registry = is_a_global_custom_element_registry(registry)
        && registry == CustomElementRegistry::of_document(element.document());
    element
        .element_core()
        .expect("an element has an element core")
        .set_flag(
            ELEMENT_USES_DOCUMENT_GLOBAL_CUSTOM_ELEMENT_REGISTRY,
            uses_document_global_registry,
        );
    if registry.is_some() && !uses_document_global_registry {
        ensure_fields(main_thread, element).registry.set(registry);
    } else if let Some(fields) = fields(element) {
        fields.registry.set(None);
    }
}

/// Sets the custom element registry of `document` to `registry`.
/// https://dom.spec.whatwg.org/#document-custom-element-registry
fn set_custom_element_registry_of_document(document: NodeRef, registry: Option<CustomElementRegistry>) {
    let core = document.document_core();
    core.custom_element_registry().set(registry);
    core.set_custom_element_registry_is_global(is_a_global_custom_element_registry(registry));
}

/// Sets the keep custom element registry null of `element` to `keep`.
pub(crate) fn set_keep_custom_element_registry_null(main_thread: &mut MainThread<'_>, element: NodeRef, keep: bool) {
    if keep {
        ensure_fields(main_thread, element).keep_registry_null.set(true);
    } else if let Some(fields) = fields(element) {
        fields.keep_registry_null.set(false);
    }
}

/// The keep custom element registry null of `element`.
/// https://dom.spec.whatwg.org/#element-keep-custom-element-registry-null
pub(crate) fn keep_custom_element_registry_null(element: NodeRef) -> bool {
    fields(element).is_some_and(|fields| fields.keep_registry_null.get())
}

/// The custom element definition of `element`.
/// https://dom.spec.whatwg.org/#concept-element-custom-element-definition
pub(crate) fn custom_element_definition(element: NodeRef) -> Option<CustomElementDefinition> {
    fields(element)?.definition.get().map(CustomElementDefinition)
}

/// Sets the custom element definition of `element` to `definition`.
pub(crate) fn set_custom_element_definition(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    definition: Option<CustomElementDefinition>,
) {
    let was_form_associated =
        custom_element_definition(element).is_some_and(CustomElementDefinition::is_form_associated);
    let is_form_associated = definition.is_some_and(CustomElementDefinition::is_form_associated);

    if let Some(definition) = definition {
        ensure_fields(main_thread, element).definition.set(definition.0);
    } else if let Some(fields) = fields(element) {
        fields.definition.clear();
    }

    // NB: A form-associated custom element runs the tree steps and attribute change steps of a form-associated element,
    //     which are otherwise skipped for some elements, see steps.rs and attributes.rs in dom.
    element
        .element_core()
        .expect("an element has an element core")
        .set_flag(ELEMENT_IS_FORM_ASSOCIATED_CUSTOM, is_form_associated);

    if was_form_associated != is_form_associated {
        // SAFETY: The document is live.
        unsafe { web_dom_document_bump_form_controls_version(NonNull::from(element.document().cell())) };
    }
}

/// The is value of `element`.
/// https://dom.spec.whatwg.org/#concept-element-is-value
pub(crate) fn is_value(element: NodeRef) -> Option<ak::Utf16FlyString> {
    fields(element)?.is_value.borrow().clone()
}

/// Sets the is value of `element` to `is`.
pub(crate) fn set_is_value(main_thread: &mut MainThread<'_>, element: NodeRef, is: Option<&ak::Utf16FlyString>) {
    if is.is_some() {
        *ensure_fields(main_thread, element).is_value.borrow_mut() = is.cloned();
    } else if let Some(fields) = fields(element) {
        *fields.is_value.borrow_mut() = None;
    }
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
        return custom_element_registry(node);
    }

    // 2. If node is a ShadowRoot object, then return node's custom element registry.
    if let Some(shadow_root) = node.shadow_root_core() {
        return shadow_root.custom_element_registry().get();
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

/// https://html.spec.whatwg.org/multipage/custom-elements.html#upgrade-particular-elements-within-a-document
///
/// Runs no script, and leaves the tree as it is.
pub(crate) fn upgrade_particular_elements_within_a_document(
    main_thread: &mut MainThread<'_>,
    registry: CustomElementRegistry,
    document: NodeRef,
    definition: CustomElementDefinition,
    local_name: &ak::Utf16FlyString,
    name: Option<&ak::Utf16FlyString>,
) {
    // To upgrade particular elements within a document given a CustomElementRegistry object registry, a Document
    // object document, a custom element definition definition, a string localName, and optionally a string name
    // (default localName):
    // NB: Equal interned strings have the same raw word.
    let name = name.unwrap_or(local_name).raw_identity();
    let local_name = local_name.raw_identity();
    let only_include_elements_with_matching_is_value = name != local_name;

    // 1. Let upgradeCandidates be all elements that are shadow-including descendants of document, whose custom element
    //    registry is registry, whose namespace is the HTML namespace, and whose local name is localName, in
    //    shadow-including tree order.
    //    Additionally, if name is not localName, only include elements whose is value is equal to name.
    for_each_shadow_including_descendant(document, &mut |inclusive_descendant| {
        let Some(core) = inclusive_descendant.element_core() else {
            return;
        };
        // NB: Looking up the registry of the element takes the longest, so it is compared last.
        let qualified_name = core.qualified_name();
        if qualified_name.local_name().raw_identity() != local_name
            || !qualified_name
                .namespace()
                .is_some_and(|namespace| units_equal_ascii(namespace.units(), HTML_NAMESPACE))
            || look_up_a_custom_element_registry(inclusive_descendant) != Some(registry)
        {
            return;
        }

        if only_include_elements_with_matching_is_value
            && is_value(inclusive_descendant).is_none_or(|is| is.raw_identity() != name)
        {
            return;
        }

        // 2. For each element element of upgradeCandidates:
        //    enqueue a custom element upgrade reaction given element and definition.
        enqueue_a_custom_element_upgrade_reaction(main_thread, inclusive_descendant, definition);
    });
}

/// https://html.spec.whatwg.org/multipage/custom-elements.html#dom-customelementregistry-upgrade
///
/// Runs no script, and leaves the tree as it is.
pub(crate) fn upgrade(main_thread: &mut MainThread<'_>, registry: CustomElementRegistry, root: NodeRef) {
    // 1. For each shadow-including inclusive descendant candidate of root, in shadow-including tree order:
    for_each_shadow_including_inclusive_descendant(root, &mut |candidate| {
        // 1. If candidate is not an Element node, then continue.
        if !candidate.is_element() {
            return;
        }

        // 2. If candidate's custom element registry is not this, then continue.
        if look_up_a_custom_element_registry(candidate) != Some(registry) {
            return;
        }

        // 3. Try to upgrade candidate.
        try_to_upgrade(main_thread, candidate);
    });
}

/// That initialize() throws a "NotSupportedError" DOMException.
pub struct InitializeError;

/// https://html.spec.whatwg.org/multipage/custom-elements.html#dom-customelementregistry-initialize
///
/// Runs no script, and leaves the tree as it is.
pub(crate) fn initialize(
    main_thread: &mut MainThread<'_>,
    registry: CustomElementRegistry,
    root: NodeRef,
) -> Result<(), InitializeError> {
    let is_scoped = registry.is_scoped();
    let root_is_document = root.class_id().is_a(NodeClassId::Document);

    // 1. If this's is scoped is false and either root is a Document node or root's node document's custom element
    //    registry is not this, then throw a "NotSupportedError" DOMException.
    if !is_scoped && (root_is_document || CustomElementRegistry::of_document(root.document()) != Some(registry)) {
        return Err(InitializeError);
    }

    // 2. If root is a Document node whose custom element registry is null, then set root's custom element registry to
    //    this.
    if root_is_document && CustomElementRegistry::of_document(root).is_none() {
        set_custom_element_registry_of_document(root, Some(registry));
    }
    // 3. Otherwise, if root is a ShadowRoot node whose custom element registry is null, then set root's custom element
    //    registry to this.
    else if let Some(shadow_root) = root.shadow_root_core()
        && shadow_root.custom_element_registry().get().is_none()
    {
        shadow_root.custom_element_registry().set(Some(registry));
    }

    // 4. For each inclusive descendant inclusiveDescendant of root, in tree order:
    let mut next = Some(root);
    while let Some(inclusive_descendant) = next {
        next = inclusive_descendant.next_in_subtree(root);

        // 1. If inclusiveDescendant is not an Element node, then continue.
        if !inclusive_descendant.is_element() {
            continue;
        }

        // 2. If inclusiveDescendant's custom element registry is null:
        let mut descendant_registry = look_up_a_custom_element_registry(inclusive_descendant);
        if descendant_registry.is_none() {
            // 1. Set inclusiveDescendant's custom element registry to this.
            set_custom_element_registry(main_thread, inclusive_descendant, Some(registry));
            descendant_registry = Some(registry);

            // 2. Set inclusiveDescendant's keep custom element registry null to false.
            set_keep_custom_element_registry_null(main_thread, inclusive_descendant, false);

            // 3. If this's is scoped is true, then append inclusiveDescendant's node document to this's scoped
            //    document set.
            if is_scoped {
                registry.append_scoped_document(inclusive_descendant.document());
            }
        }

        // 3. If inclusiveDescendant's custom element registry is not this, then continue.
        if descendant_registry != Some(registry) {
            continue;
        }

        // 4. Try to upgrade inclusiveDescendant.
        try_to_upgrade(main_thread, inclusive_descendant);
    }

    Ok(())
}

/// The result of looking up a custom element definition given the custom element registry, the namespace and the local
/// name of `element`, and null, for C++.
/// https://html.spec.whatwg.org/multipage/custom-elements.html#look-up-a-custom-element-definition
///
/// # Safety
///
/// `element` must be a live element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_look_up_a_custom_element_definition_of_element(
    element: &NodeCell,
) -> RawCustomElementDefinition {
    // SAFETY: Guaranteed by the caller.
    let (_, element) = unsafe { main_thread_and_node(element) };
    let core = element.element_core().expect("an element has an element core");
    look_up_a_custom_element_definition(custom_element_registry(element), core.qualified_name().parts(), None).into()
}

/// The custom element definition of `element`, or null, for C++.
/// https://dom.spec.whatwg.org/#concept-element-custom-element-definition
///
/// # Safety
///
/// `element` must be a live element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_custom_element_definition(element: &NodeCell) -> RawCustomElementDefinition {
    // SAFETY: Guaranteed by the caller.
    let (_, element) = unsafe { main_thread_and_node(element) };
    custom_element_definition(element).into()
}

/// The is value of `element`, as the raw word of an interned string that the element lends, or 0 for null, for C++.
/// https://dom.spec.whatwg.org/#concept-element-is-value
///
/// # Safety
///
/// `element` must be a live element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_is_value(element: &NodeCell) -> usize {
    // SAFETY: Guaranteed by the caller.
    let (_, element) = unsafe { main_thread_and_node(element) };
    fields(element).map_or(0, |fields| {
        fields
            .is_value
            .borrow()
            .as_ref()
            .map_or(0, ak::Utf16FlyString::raw_identity)
    })
}

/// Sets the custom element registry of `document` to `registry`, for C++.
///
/// # Safety
///
/// `document` must be a live document, `registry` null or live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_set_custom_element_registry_of_document(
    document: &NodeCell,
    registry: RawCustomElementRegistry,
) {
    // SAFETY: Guaranteed by the caller.
    let ((_, document), registry) = unsafe { (main_thread_and_node(document), registry.get()) };
    set_custom_element_registry_of_document(document, registry);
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
