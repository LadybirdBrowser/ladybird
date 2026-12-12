/*
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2021-2025, Luke Wilde <luke@ladybird.org>
 * Copyright (c) 2021-2026, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2024, Matthew Olsson <mattco@serenityos.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2025, Simon Farre <simon.farre.cx@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The steps of the methods of Document that create elements and import nodes, https://dom.spec.whatwg.org/#interface-document.

use core::ptr::NonNull;

use super::attributes::fly_string_of;
use super::attributes::release_qualified_name;
use super::clone::CloneError;
use super::clone::Cloning;
use super::clone::clone_a_node;
use super::element_factory::ElementRegistry;
use super::element_factory::create_an_element;
use super::element_factory::with_qualified_name;
use super::hooks::HookException;
use super::node::NodeCell;
use super::node_class::NodeClassId;
use super::node_core::DOCUMENT_IS_HTML_DOCUMENT;
use super::node_ref::NodeRef;
use super::node_ref::NullableNodeRef;
use super::pre_insert::PreInsertValidity;
use super::qualified_name::ValidationContext;
use super::qualified_name::is_valid_element_local_name;
use super::qualified_name::validate_and_extract;
use super::rooted_nodes::RootedNodes;
use super::strings::BorrowedString;
use crate::html::custom_element_registry::CustomElementRegistry;
use crate::namespace;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

unsafe extern "C" {
    /// Whether the content type of the document is "application/xhtml+xml".
    fn web_dom_document_content_type_is_xhtml(document: NonNull<NodeCell>) -> bool;
}

/// https://dom.spec.whatwg.org/#dictdef-elementcreationoptions
#[derive(Default)]
pub(crate) struct ElementCreationOptions {
    pub(crate) custom_element_registry: Option<Option<CustomElementRegistry>>,
    pub(crate) is: Option<ak::Utf16FlyString>,
}

/// Why createElement() or createElementNS() threw.
pub enum CreateElementError {
    /// An "InvalidCharacterError" DOMException: localName is not a valid element local name.
    InvalidLocalName,
    /// The DOMException that the VALIDATE_AND_EXTRACT_* value names.
    ValidateAndExtract(u8),
    /// A "NotSupportedError" DOMException: both options["is"] and options["customElementRegistry"] exist.
    IsAndCustomElementRegistry,
    /// A "NotSupportedError" DOMException: options["customElementRegistry"] is neither scoped nor document's custom
    /// element registry.
    UnsuitableCustomElementRegistry,
}

/// https://dom.spec.whatwg.org/#flatten-element-creation-options
fn flatten_element_creation_options(
    options: ElementCreationOptions,
    document: NodeRef,
) -> Result<(ElementRegistry, Option<ak::Utf16FlyString>), CreateElementError> {
    // 1. Let registry be the result of looking up a custom element registry given document.
    // 2. Let is be null.
    // 3. If options["is"] exists, then set is to it.
    let is = options.is;

    // 4. If options["customElementRegistry"] exists:
    let Some(registry) = options.custom_element_registry else {
        // OPTIMIZATION: Step 5 never throws for document's own custom element registry.
        return Ok((ElementRegistry::of_document(document), is));
    };

    // 1. If is is non-null, then throw a "NotSupportedError" DOMException.
    if is.is_some() {
        return Err(CreateElementError::IsAndCustomElementRegistry);
    }

    // 2. Set registry to options["customElementRegistry"].

    // 5. If registry is non-null, registry's is scoped is false, and registry is not document's custom element
    //    registry, then throw a "NotSupportedError" DOMException.
    if let Some(registry) = registry
        && !registry.is_scoped()
        && Some(registry) != CustomElementRegistry::of_document(document)
    {
        return Err(CreateElementError::UnsuitableCustomElementRegistry);
    }

    // 6. Return registry and is.
    Ok((ElementRegistry::new(document, registry), is))
}

/// https://dom.spec.whatwg.org/#dom-document-createelement
///
/// Runs script where a custom element definition applies.
pub(crate) fn create_element(
    main_thread: &mut MainThread<'_>,
    this: NodeRef,
    local_name: BorrowedString,
    options: ElementCreationOptions,
) -> Result<NodeRef, CreateElementError> {
    // 1. If localName is not a valid element local name, then throw an "InvalidCharacterError" DOMException.
    if !is_valid_element_local_name(local_name.units()) {
        return Err(CreateElementError::InvalidLocalName);
    }

    // 2. If this is an HTML document, then set localName to localName in ASCII lowercase.
    let is_html_document = this.document_core().flags() & DOCUMENT_IS_HTML_DOCUMENT != 0;
    // NB: The parts of a qualified name are interned strings.
    let local_name = match is_html_document {
        true => {
            let local_name = local_name.to_utf16_string().to_ascii_lowercase();
            // SAFETY: The string lives for the call.
            fly_string_of(unsafe { BorrowedString::from_raw(local_name.raw_identity()) })
        }
        false => fly_string_of(local_name),
    };

    // 3. Let registry and is be the result of flattening element creation options given options and this.
    let (registry, is) = flatten_element_creation_options(options, this)?;

    // 4. Let namespace be the HTML namespace, if this is an HTML document or this's content type is
    //    "application/xhtml+xml"; otherwise null.
    // SAFETY: The document is live.
    let is_in_html_namespace =
        is_html_document || unsafe { web_dom_document_content_type_is_xhtml(NonNull::from(this.cell())) };
    let namespace = is_in_html_namespace.then(|| &*namespace::HTML);

    // 5. Return the result of creating an element given this, localName, namespace, null, is, true, and registry.
    Ok(with_qualified_name(
        main_thread,
        &local_name,
        None,
        namespace,
        |main_thread, name| create_an_element(main_thread, this, name, is.as_ref(), true, registry),
    ))
}

/// https://dom.spec.whatwg.org/#internal-createelementns-steps
///
/// Runs script where a custom element definition applies.
pub(crate) fn internal_create_element_ns(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    namespace: Option<&ak::Utf16FlyString>,
    qualified_name: &ak::Utf16FlyString,
    options: ElementCreationOptions,
) -> Result<NodeRef, CreateElementError> {
    // 1. Let (namespace, prefix, localName) be the result of validating and extracting namespace and qualifiedName
    //    given "element".
    // SAFETY: The interned strings live for the call.
    let extracted = unsafe {
        validate_and_extract(
            main_thread,
            namespace.map_or(0, ak::Utf16FlyString::raw_identity),
            qualified_name.raw_identity(),
            ValidationContext::Element,
        )
    };
    let Some(name) = extracted.name else {
        return Err(CreateElementError::ValidateAndExtract(extracted.error));
    };

    // 2. Let registry and is be the result of flattening element creation options given options and document.
    // 3. Return the result of creating an element given document, localName, namespace, prefix, is, true, and registry.
    let element = flatten_element_creation_options(options, document).map(|(registry, is)| {
        // SAFETY: The reference that validating and extracting passes on keeps the parts alive until it is released.
        let name = unsafe { name.as_ref() };
        create_an_element(main_thread, document, name, is.as_ref(), true, registry)
    });
    release_qualified_name(main_thread, name);
    element
}

/// https://dom.spec.whatwg.org/#dictdef-importnodeoptions
pub(crate) struct ImportNodeOptions {
    pub(crate) custom_element_registry: Option<CustomElementRegistry>,
    pub(crate) self_only: bool,
}

/// Why importNode() threw.
pub enum ImportNodeError {
    /// A "NotSupportedError" DOMException: node is a document or shadow root.
    IsADocumentOrShadowRoot,
    /// A "NotSupportedError" DOMException: options["customElementRegistry"] is neither scoped nor this's custom element
    /// registry.
    UnsuitableCustomElementRegistry,
    /// Appending a copy to its parent threw this DOMException.
    Append(PreInsertValidity),
    /// A step that C++ runs threw, whose exception the slot of the clone holds.
    Threw,
}

/// https://dom.spec.whatwg.org/#dom-document-importnode
///
/// `exception` holds the exception where a step that C++ runs throws. `copies` holds the nodes whose children are cloned,
/// and their copies.
pub(crate) fn import_node(
    main_thread: &mut MainThread<'_>,
    this: NodeRef,
    node: NodeRef,
    options: &ImportNodeOptions,
    exception: &mut HookException,
    copies: &mut RootedNodes<'_>,
) -> Result<NodeRef, ImportNodeError> {
    // 1. If node is a document or shadow root, then throw a "NotSupportedError" DOMException.
    if node.class_id().is_a(NodeClassId::Document) || node.is_shadow_root() {
        return Err(ImportNodeError::IsADocumentOrShadowRoot);
    }

    // 2. Let subtree be the negation of options["selfOnly"].
    let subtree = !options.self_only;

    // 3. Let registry be options["customElementRegistry"] if it exists; otherwise null.
    let registry = options.custom_element_registry;

    // 4. If registry's is scoped is false and registry is not this's custom element registry, then throw a
    //    "NotSupportedError" DOMException.
    if let Some(registry) = registry
        && !registry.is_scoped()
        && Some(registry) != CustomElementRegistry::of_document(this)
    {
        return Err(ImportNodeError::UnsuitableCustomElementRegistry);
    }

    // 5. If registry is null, then set registry to the result of looking up a custom element registry given this.
    let registry = registry.or_else(|| CustomElementRegistry::of_document(this));

    // 6. Return the result of cloning a node given node with document set to this, subtree set to subtree, and
    //    fallbackRegistry set to registry.
    let mut cloning = Cloning {
        exception,
        fallback_registry: registry.into(),
        document: this,
    };
    clone_a_node(
        main_thread,
        &mut cloning,
        node,
        subtree,
        None,
        registry.is_some(),
        copies,
    )
    .map_err(|error| match error {
        CloneError::Append(validity) => ImportNodeError::Append(validity),
        CloneError::Threw => ImportNodeError::Threw,
    })
}

/// Runs the internal createElementNS steps given `document`, the interned strings whose raw words are `namespace`, 0 for
/// null, and `qualified_name`, and an empty dictionary, for DOMImplementation::create_document(). Sets `element` to the
/// element and answers 0, or answers the VALIDATE_AND_EXTRACT_* value that names the DOMException they throw.
/// https://dom.spec.whatwg.org/#internal-createelementns-steps
///
/// # Safety
///
/// `document` must be a live document, the strings must live for the call, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_internal_create_element_ns(
    document: &NodeCell,
    namespace: usize,
    qualified_name: usize,
    element: &mut NullableNodeRef,
) -> u8 {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, document) = unsafe { main_thread_and_node(document) };
    // SAFETY: Guaranteed by the caller.
    let (namespace, qualified_name) = unsafe {
        (
            (namespace != 0).then(|| ak::Utf16FlyString::from_raw_borrowed(namespace)),
            ak::Utf16FlyString::from_raw_borrowed(qualified_name),
        )
    };
    match internal_create_element_ns(
        &mut main_thread,
        document,
        namespace.as_ref(),
        &qualified_name,
        ElementCreationOptions::default(),
    ) {
        Ok(new_element) => {
            *element = Some(new_element).into();
            0
        }
        Err(CreateElementError::ValidateAndExtract(error)) => error,
        Err(_) => unreachable!("flattening an empty dictionary throws nothing"),
    }
}
