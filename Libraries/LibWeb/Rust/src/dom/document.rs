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

//! https://dom.spec.whatwg.org/#interface-document

use crate::dom::entry_node::EntryNode;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16View;
use liburl_rust::url::{ExcludeFragment, UrlInput, UrlRef};
use liburl_rust::{RustUrl, Url};
use libweb_html_tokenizer::code_units::RustFfiHtmlUtf16View;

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
use super::node_objects::DocumentObject;
use super::node_objects::PayloadObject;
use super::node_ref::NodeRef;
use super::pre_insert::PreInsertValidity;
use super::qualified_name::ValidationContext;
use super::qualified_name::is_valid_element_local_name;
use super::qualified_name::validate_and_extract;
use super::rooted_nodes::RootedNodes;
use super::strings::BorrowedString;
use super::strings::FlyStringField;
use super::tree::shadow_including_inclusive_descendants;
use crate::domurl;
use crate::encoding_detection::standardized_encoding;
use crate::html::custom_element_registry::CustomElementRegistry;
use crate::html::form_owner;
use crate::html::parser::utf16_view_from_ffi;
use crate::namespace;
use crate::stage::MainThread;
use crate::svg::referrers;
use crate::svg::svg_element;

unsafe extern "C" {
    fn web_dom_document_encoding(document: &NodeCell) -> RustFfiHtmlUtf16View;
    fn web_dom_document_base_url(document: &NodeCell) -> RustUrl;
    fn web_dom_document_fallback_base_url(document: &NodeCell) -> RustUrl;
    /// Whether the content type of the document is "application/xhtml+xml".
    fn web_dom_document_content_type_is_xhtml(document: NonNull<NodeCell>) -> bool;
    fn web_dom_document_is_temporary_for_fragment_parsing(document: NonNull<NodeCell>) -> bool;
    fn web_dom_document_shared_element_data_cache(document: NonNull<NodeCell>) -> *mut core::ffi::c_void;
}

/// The initial attribute lists a document keeps for its elements to share.
pub(crate) fn shared_element_data_cache(document: NodeRef) -> *mut core::ffi::c_void {
    // SAFETY: The document is live. The caller must not keep the pointer across script or an event loop turn.
    unsafe { web_dom_document_shared_element_data_cache(document.cell().into()) }
}

pub(crate) fn is_temporary_document_for_fragment_parsing(document: NodeRef) -> bool {
    // SAFETY: The document is live.
    unsafe { web_dom_document_is_temporary_for_fragment_parsing(document.cell().into()) }
}

pub(super) fn element_id_changed(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    element: NodeRef,
    old_id: Option<ak::Utf16FlyString>,
) {
    form_owner::reset_form_owners_after_id_change(main_thread, document);

    let new_id = id_of(element);
    svg_element::note_paint_resources_changed(document);
    if let Some(old_id) = old_id {
        referrers::resource_id_changed(main_thread, document, &old_id);
    }
    if let Some(new_id) = new_id {
        referrers::resource_id_changed(main_thread, document, &new_id);
    }
}

pub(super) fn element_with_id_was_added_or_removed(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    element: NodeRef,
) {
    form_owner::reset_form_owners_after_id_change(main_thread, document);

    if let Some(id) = id_of(element) {
        svg_element::note_paint_resources_changed(document);
        referrers::resource_id_changed(main_thread, document, &id);
    }
}

pub(super) fn subtree_was_moved(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    subtree: NodeRef,
    old_root: NodeRef,
) {
    if !subtree.is_connected() {
        return;
    }

    // NB: move_node.rs has moved the elements between the maps of elements by ID, see id_map.rs, and among the
    //     potentially named elements, see html/named_properties.rs.
    let ids: Vec<_> = shadow_including_inclusive_descendants(subtree)
        .filter_map(|node| node.element_core()?.id().map(FlyStringField::to_fly_string))
        .collect();

    // NB: Form owners and SVG references must observe all of the subtree's IDs in their final scopes and order.
    let moved_ids = !ids.is_empty();
    form_owner::reset_form_owners_after_subtree_move(
        main_thread,
        document,
        subtree,
        old_root != subtree.root(),
        moved_ids,
    );
    if moved_ids {
        svg_element::note_paint_resources_changed(document);
        for id in &ids {
            referrers::resource_id_changed(main_thread, document, id);
        }
    }
}

fn id_of(element: NodeRef) -> Option<ak::Utf16FlyString> {
    let core = element.element_core().expect("only an element has an ID");
    core.id().map(FlyStringField::to_fly_string)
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
            fly_string_of(BorrowedString::of(&local_name))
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
    let namespace = is_in_html_namespace.then_some(&namespace::HTML);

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

impl DocumentObject {
    pub(crate) fn encoding(&self) -> Option<&'static str> {
        // SAFETY: The document owns its encoding and cannot change it during lookup.
        let encoding = unsafe { utf16_view_from_ffi(web_dom_document_encoding(self.node())) };
        match encoding {
            Utf16View::Latin1(bytes) => standardized_encoding(bytes),
            Utf16View::Utf16(units) => standardized_encoding(String::from_utf16(units).ok()?.as_bytes()),
        }
    }

    pub(crate) fn encoding_or_default(&self) -> &'static str {
        self.encoding().unwrap_or("UTF-8")
    }

    pub(crate) fn fallback_base_url(&self) -> Url {
        // SAFETY: The document owns the fallback base URL, which we copy immediately.
        unsafe { web_dom_document_fallback_base_url(self.node()).to_url() }
    }

    pub(crate) fn base_url(&self) -> Url {
        // SAFETY: The document owns the base URL, which we copy immediately.
        unsafe { web_dom_document_base_url(self.node()).to_url() }
    }

    /// The base URL, which the document must not change while it is borrowed.
    pub(crate) fn borrow_base_url(&self) -> UrlRef<'_> {
        // SAFETY: The document owns the base URL.
        unsafe { web_dom_document_base_url(self.node()).borrow() }
    }

    // https://html.spec.whatwg.org/multipage/urls-and-fetching.html#encoding-parsing-a-url
    pub(crate) fn encoding_parse_url<'a>(&self, url: impl Into<UrlInput<'a>>) -> Option<Url> {
        let url = url.into();

        // 1. Let encoding be UTF-8.
        // 2. If environment is a Document object, then set encoding to environment's character encoding.
        let encoding = self.encoding_or_default();

        // 3. Otherwise, if environment's relevant global object is a Window object, set encoding to environment's relevant global object's associated Document's character encoding.

        // 4. Let baseURL be environment's base URL, if environment is a Document object; otherwise environment's API base URL.
        // SAFETY: The document owns the base URL and cannot change it during parsing.
        let base_url = unsafe { web_dom_document_base_url(self.node()).borrow() };

        // 5. Return the result of applying the URL parser to url, with baseURL and encoding.
        domurl::parse(url, Some(base_url), Some(encoding))
    }

    // https://html.spec.whatwg.org/multipage/urls-and-fetching.html#encoding-parsing-and-serializing-a-url
    pub(crate) fn encoding_parse_and_serialize_url<'a>(&self, url: impl Into<UrlInput<'a>>) -> Option<ak::Utf16String> {
        // 1. Let url be the result of encoding-parsing a URL given url, relative to environment.
        let url = self.encoding_parse_url(url);

        // 2. If url is failure, then return failure.
        let url = url?;

        // 3. Return the result of applying the URL serializer to url.
        Some(ak::Utf16String::from_ascii(
            url.serialize(ExcludeFragment::No).as_bytes(),
        ))
    }
}

/// # Safety
/// The document and input must be live on the main thread and the callback must copy the URL before returning.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_document_encoding_parse_url(
    document: EntryNode<'_>,
    input: RustFfiHtmlUtf16View,
    result: *mut c_void,
    on_url: unsafe extern "C" fn(*mut c_void, *const RustUrl),
) -> bool {
    let (_, document) = document.enter();
    // SAFETY: The input lives for the call.
    let input = unsafe { utf16_view_from_ffi(input) };
    let Some(url) = document.document_object().encoding_parse_url(input) else {
        return false;
    };
    // SAFETY: The callback copies the URL before returning.
    unsafe { on_url(result, &RustUrl::from_url(&url)) };
    true
}
