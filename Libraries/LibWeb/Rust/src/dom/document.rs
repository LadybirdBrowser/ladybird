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
use core::sync::atomic::{AtomicU64, Ordering};
use std::rc::Rc;

use ak::Utf16View;
use libgc_api::ForeignCellRoot;
use liburl_rust::origin::{OpaqueOriginKind, Origin};
use liburl_rust::url::{ExcludeFragment, UrlInput, UrlRef};
use liburl_rust::{FfiOrigin, RustUrl, Url};
use libweb_html_tokenizer::code_units::RustFfiHtmlUtf16View;
use libwebcommon_rust::html::sandboxing_flag_set::SandboxingFlagSet;

use super::attributes::fly_string_of;
use super::attributes::release_qualified_name;
use super::clone::CloneError;
use super::clone::Cloning;
use super::clone::clone_a_node;
use super::element_factory::ElementRegistry;
use super::element_factory::create_an_element;
use super::element_factory::with_qualified_name;
use super::element_steps::attribute_is_presentational_hint;
use super::hooks::HookException;
use super::node::NodeCell;
use super::node_class::NodeClassId;
use super::node_core::DOCUMENT_IS_HTML_DOCUMENT;
use super::node_objects::DocumentObject;
use super::node_ref::NodeRef;
use super::node_ref::RawNodeRef;
use super::pre_insert::PreInsertValidity;
use super::qualified_name::ValidationContext;
use super::qualified_name::is_valid_element_local_name;
use super::qualified_name::validate_and_extract;
use super::queries::is_before;
use super::rooted_nodes::RootedNodes;
use super::strings::BorrowedString;
use super::strings::FlyStringField;
use super::tree::shadow_including_inclusive_descendants;
use crate::css::element_states::link_href;
use crate::css::element_states::note_local_link_state_withheld;
use crate::css::style::bridge::FfiStateFact;
use crate::css::style::dom_inputs::record_element_state_changed;
use crate::domurl;
use crate::encoding_detection::get_an_encoding;
use crate::html::custom_element_registry::CustomElementRegistry;
use crate::html::document_accessibility;
use crate::html::form_owner;
use crate::html::html_image_element::republish_presentational_hints;
use crate::html::navigable::NavigableRef;
use crate::html::navigable::RawLocalNavigableRef;
use crate::html::navigable::RawNullableNavigableRef;
use crate::html::navigable::ReceiveLentValue;
use crate::html::navigable::ReceiveNavigable;
use crate::html::navigable::lend_navigables;
use crate::html::navigable::root_navigable;
use crate::html::navigable::rooted_navigable;
use crate::html::navigable_container::content_navigable;
use crate::html::navigable_container::for_each_navigable_container;
use crate::html::navigable_container::node_navigable;
use crate::html::navigable_container::url_matches_about_blank;
use crate::html::navigable_container::url_matches_about_srcdoc;
use crate::html::parser::utf16_view_from_ffi;
use crate::html::presentational_hints::has_attribute;
use crate::namespace;
use crate::stage::MainThread;
use crate::svg::referrers;
use crate::svg::svg_element;

unsafe extern "C" {
    /// Has the cookie version of `document` follow its URL, which changed from `old_url` to `new_url`.
    fn web_dom_document_url_changed(document: RawNodeRef, old_url: &RustUrl, new_url: &RustUrl);
    /// Has the style of `document` follow its origin, which changed.
    fn web_dom_document_origin_changed(document: RawNodeRef);
    fn web_dom_document_is_temporary_for_fragment_parsing(document: NonNull<NodeCell>) -> bool;
    fn web_dom_document_shared_element_data_cache(document: NonNull<NodeCell>) -> *mut core::ffi::c_void;
    /// The bits of the active sandboxing flag set of `document`.
    fn web_dom_document_active_sandboxing_flag_set(document: RawNodeRef) -> u32;
    fn web_dom_document_node_navigable_changed(
        document: RawNodeRef,
        previous_navigable: RawNullableNavigableRef,
        navigable: RawNullableNavigableRef,
    );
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
    let is_in_html_namespace =
        is_html_document || Utf16View::from(this.document_core().content_type().units()) == "application/xhtml+xml";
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
        get_an_encoding(self.core().encoding()?.units())
    }

    pub(crate) fn encoding_or_default(&self) -> &'static str {
        self.encoding().unwrap_or("UTF-8")
    }

    /// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#fallback-base-url
    fn lend_fallback_base_url(&self) -> RustUrl {
        let url = self.core().url.get();

        // 1. If document's URL matches about:blank or matches about:srcdoc, and document's about base URL is non-null,
        //    then return document's about base URL.
        if (url_matches_about_blank(&url) || url_matches_about_srcdoc(&url))
            && let Some(about_base_url) = self.core().about_base_url.get()
        {
            return RustUrl::from_url(&about_base_url);
        }

        // 2. Return document's URL.
        RustUrl::from_url(&url)
    }

    /// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#document-base-url
    fn lend_base_url(&self) -> RustUrl {
        // 1. If document has a descendant base element that has an href attribute, then return the frozen base URL of
        //    the first such base element in tree order.
        if let Some(frozen_base_url) = self.core().frozen_base_url.get() {
            return RustUrl::from_url(&frozen_base_url);
        }

        // 2. If document's base URL override is non-null, then return document's base URL override.
        if let Some(base_url_override) = self.core().base_url_override.get() {
            return RustUrl::from_url(&base_url_override);
        }

        // 3. Return document's fallback base URL.
        self.lend_fallback_base_url()
    }

    pub(crate) fn fallback_base_url(&self) -> Url {
        // SAFETY: The document owns the fallback base URL, which we copy immediately.
        unsafe { self.lend_fallback_base_url().to_url() }
    }

    pub(crate) fn base_url(&self) -> Url {
        // SAFETY: The document owns the base URL, which we copy immediately.
        unsafe { self.lend_base_url().to_url() }
    }

    /// The base URL, which the document must not change while it is borrowed.
    pub(crate) fn borrow_base_url(&self) -> UrlRef<'_> {
        // SAFETY: The document owns the base URL.
        unsafe { self.lend_base_url().borrow() }
    }

    // https://html.spec.whatwg.org/multipage/urls-and-fetching.html#encoding-parsing-a-url
    pub(crate) fn encoding_parse_url<'a>(&self, url: impl Into<UrlInput<'a>>) -> Option<Url> {
        let url = url.into();

        // 1. Let encoding be UTF-8.
        // 2. If environment is a Document object, then set encoding to environment's character encoding.
        let encoding = self.encoding_or_default();

        // 3. Otherwise, if environment's relevant global object is a Window object, set encoding to environment's relevant global object's associated Document's character encoding.

        // 4. Let baseURL be environment's base URL, if environment is a Document object; otherwise environment's API base URL.
        let base_url = self.borrow_base_url();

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

pub(crate) fn serialized_document_url(document: NodeRef) -> ak::Utf16String {
    ak::Utf16String::from_ascii(document.document_core().url.get().as_str().as_bytes())
}

/// The URL of `document`, lent until the document changes it.
/// https://dom.spec.whatwg.org/#concept-document-url
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_url(document: EntryNode<'_>) -> RustUrl {
    let (_, document) = document.enter();
    RustUrl::from_url(&document.document_core().url.get())
}

/// https://dom.spec.whatwg.org/#concept-document-origin
pub(crate) fn set_document_origin(_: &mut MainThread<'_>, document: NodeRef, origin: Rc<Origin>) {
    document.document_core().origin.set(origin);
    // SAFETY: The document is live.
    unsafe { web_dom_document_origin_changed(document) };
}

/// https://dom.spec.whatwg.org/#concept-document-origin
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_set_origin(document: EntryNode<'_>, origin: &FfiOrigin) {
    let (mut main_thread, document) = document.enter();
    // SAFETY: The caller lends the origin for the call.
    let origin = unsafe { origin.to_origin() };
    set_document_origin(&mut main_thread, document, Rc::new(origin));
}

/// Calls `on_origin` with `context` and the origin of `document`.
/// https://dom.spec.whatwg.org/#concept-document-origin
///
/// # Safety
/// The callback must take `context`, and copy the origin before returning.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_document_origin(
    document: EntryNode<'_>,
    context: *mut c_void,
    on_origin: unsafe extern "C" fn(*mut c_void, *const FfiOrigin),
) {
    let (_, document) = document.enter();
    // SAFETY: Guaranteed by the caller.
    FfiOrigin::with_origin(&document.document_core().origin.get(), |origin| unsafe {
        on_origin(context, origin);
    });
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#set-the-url
pub(crate) fn set_the_url(main_thread: &mut MainThread<'_>, document: NodeRef, url: Url) {
    // NB: Link URLs resolve against the document's URL.
    if document.document_core().accessibility_interested() {
        document_accessibility::forget_records(document);
    }

    // OPTIMIZATION: Avoid unnecessary work if the URL is already set.
    let old_document_url = document.document_core().url.get();
    if old_document_url.as_str() == url.as_str() {
        return;
    }
    let old_base_url = document.document_object().base_url();

    // 1. Set document's URL to url.
    document.document_core().url.set(url);
    let new_document_url = document.document_core().url.get();
    // SAFETY: The document is live, and the URLs are lent for the call.
    unsafe {
        web_dom_document_url_changed(
            document,
            &RustUrl::from_url(&old_document_url),
            &RustUrl::from_url(&new_document_url),
        );
    };

    // 2. Respond to base URL changes given document.
    respond_to_base_url_changes(main_thread, document, &old_document_url, &old_base_url);
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#set-the-url
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_set_the_url(document: EntryNode<'_>, url: &RustUrl) {
    let (mut main_thread, document) = document.enter();
    // SAFETY: The caller lends the URL for the call.
    let url = unsafe { url.to_url() };
    set_the_url(&mut main_thread, document, url);
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#respond-to-base-url-changes
pub(crate) fn respond_to_base_url_changes(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    old_document_url: &Url,
    old_base_url: &Url,
) {
    // 1. The user agent should update any user interface elements which are displaying affected URLs, or data derived
    //    from such URLs, to the user. Examples of such user interface elements would be a status bar that displays a
    //    hyperlink's url, or some user interface which displays the URL specified by a q, blockquote, ins, or del
    //    element's cite attribute.
    // FIXME: Update those UI elements.

    // 2. Ensure that the CSS :link/:visited/etc. pseudo-classes are updated appropriately.
    // FIXME: When we track which links have been visited, then :link and :visited will also depend on the new URL and
    //        the link walk below will need to take those pseudo-classes into account.
    let new_document_url = document.document_core().url.get();
    let new_base_url = document.document_object().base_url();
    let base_url_unchanged = *old_base_url == new_base_url;
    if base_url_unchanged && *old_document_url == *new_document_url {
        return;
    }

    // OPTIMIZATION: Where no selector tests :local-link, the links publish whether they are local links once one does.
    let local_link_is_known_untested = document
        .document_core()
        .style_engine_host()
        .is_some_and(|host| host.known_selectors_test_local_link() == Some(false));
    if local_link_is_known_untested {
        note_local_link_state_withheld(main_thread, document);
    } else {
        record_changed_local_links(
            main_thread,
            document,
            old_document_url,
            old_base_url,
            &new_document_url,
            &new_base_url,
        );
    }

    // NB: The background attribute of a body, a table, a table section, a row or a cell maps to an image hint resolved
    //     against the base URL when it is published, so publish those hints again.
    if !base_url_unchanged {
        const BACKGROUND: usize = ak::fly_string_raw!("background");
        for node in shadow_including_inclusive_descendants(document) {
            let has_background = node
                .read(main_thread)
                .as_element()
                .is_some_and(|element| has_attribute(element, BACKGROUND));
            if has_background && attribute_is_presentational_hint(main_thread, node, BACKGROUND) {
                republish_presentational_hints(main_thread, node);
            }
        }
    }

    // FIXME: 3. For each descendant of document's shadow-including descendants:
    //        ...

    // FIXME: 4. Consider speculative loads given document.
}

/// Tells the style engine which links of `document` became local links, or no longer are, as its URLs changed.
fn record_changed_local_links(
    main_thread: &MainThread<'_>,
    document: NodeRef,
    old_document_url: &Url,
    old_base_url: &Url,
    new_document_url: &Url,
    new_base_url: &Url,
) {
    let encoding = document.document_object().encoding_or_default();
    let is_local_link = |target_url: Option<&Url>, document_url: &Url| {
        target_url.is_some_and(|target_url| {
            let exclude_fragment = match target_url.fragment() {
                Some(_) => ExcludeFragment::No,
                None => ExcludeFragment::Yes,
            };
            target_url.serialize(exclude_fragment) == document_url.serialize(exclude_fragment)
        })
    };
    let base_url_unchanged = old_base_url == new_base_url;
    for node in shadow_including_inclusive_descendants(document) {
        let Some(href) = link_href(main_thread, node) else {
            continue;
        };
        let old_target_url = domurl::parse(href.units(), Some(old_base_url.as_url_ref()), Some(encoding));
        let was_local_link = is_local_link(old_target_url.as_ref(), old_document_url);
        let new_target_url = match base_url_unchanged {
            true => old_target_url,
            false => domurl::parse(href.units(), Some(new_base_url.as_url_ref()), Some(encoding)),
        };
        let is_local_link = is_local_link(new_target_url.as_ref(), new_document_url);
        if was_local_link != is_local_link {
            record_element_state_changed(node, FfiStateFact::LocalLink, is_local_link);
        }
    }
}

/// The fallback base URL of `document`, lent until the document changes it.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_fallback_base_url(document: EntryNode<'_>) -> RustUrl {
    let (_, document) = document.enter();
    document.document_object().lend_fallback_base_url()
}

/// The document base URL of `document`, lent until the document changes it.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_base_url(document: EntryNode<'_>) -> RustUrl {
    let (_, document) = document.enter();
    document.document_object().lend_base_url()
}

/// Calls `on_url` with `result` and the about base URL of `document`, if it is non-null, and answers whether it is.
///
/// # Safety
/// The callback must take `result`, and copy the URL before returning.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_document_about_base_url(
    document: EntryNode<'_>,
    result: *mut c_void,
    on_url: unsafe extern "C" fn(*mut c_void, *const RustUrl),
) -> bool {
    let (_, document) = document.enter();
    let Some(url) = document.document_core().about_base_url.get() else {
        return false;
    };
    // SAFETY: Guaranteed by the caller.
    unsafe { on_url(result, &RustUrl::from_url(&url)) };
    true
}

/// Sets the about base URL of `document` to `url`, which lives for the call, or to null.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_set_about_base_url(document: EntryNode<'_>, url: Option<&RustUrl>) {
    let (_, document) = document.enter();
    // SAFETY: The caller lends the URL for the call.
    let url = url.map(|url| Rc::new(unsafe { url.to_url() }));
    document.document_core().about_base_url.set(url);
}

/// Sets the base URL override of `document` to `url`, which lives for the call.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_set_base_url_override(document: EntryNode<'_>, url: &RustUrl) {
    let (_, document) = document.enter();
    // SAFETY: The caller lends the URL for the call.
    let url = unsafe { url.to_url() };
    document.document_core().base_url_override.set(Some(Rc::new(url)));
}

/// https://html.spec.whatwg.org/multipage/dom.html#cookie-averse-document-object
pub(crate) fn is_cookie_averse(document: NodeRef) -> bool {
    // A Document object that falls into one of the following conditions is a cookie-averse Document object:

    // * A Document object whose browsing context is null.
    if !document.document_core().has_browsing_context() {
        return true;
    }

    // * A Document whose URL's scheme is not an HTTP(S) scheme.
    let url = document.document_core().url.get();
    !matches!(url.scheme(), "http" | "https")
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_is_cookie_averse(document: EntryNode<'_>) -> bool {
    let (_, document) = document.enter();
    is_cookie_averse(document)
}

/// https://html.spec.whatwg.org/multipage/browsers.html#active-sandboxing-flag-set
pub(crate) fn active_sandboxing_flag_set(document: NodeRef) -> SandboxingFlagSet {
    // SAFETY: The document is live.
    SandboxingFlagSet::from_bits(unsafe { web_dom_document_active_sandboxing_flag_set(document) })
}

/// https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#document-requests
fn site_for_cookies(document: NodeRef) -> Origin {
    let opaque_origin = || Origin::new_opaque(OpaqueOriginKind::Standard);

    // Note: This algorithm only applies when the entire chain of documents from top-document to document are all active.
    // NB: A pending document can fetch Link header preloads before activation.
    let Some(document_navigable) =
        node_navigable(document).or_else(|| document.document_core().navigable_awaiting_activation().get())
    else {
        return opaque_origin();
    };
    let document_navigable = *document_navigable;

    // NB: Ancestors may be hosted by another process, so their documents are read through their navigables. This
    //     document is read directly, since it may not be its navigable's active document yet.
    let origin_for_cookies = |navigable: NavigableRef| {
        if navigable == document_navigable {
            return Some(
                if active_sandboxing_flag_set(document).contains(SandboxingFlagSet::SANDBOXED_ORIGIN) {
                    document.document_core().url.get().origin()
                } else {
                    Origin::clone(&document.document_core().origin.get())
                },
            );
        }
        if navigable
            .active_document_sandboxing_flag_set()
            .contains(SandboxingFlagSet::SANDBOXED_ORIGIN)
        {
            return navigable.active_document_url().map(|url| url.origin());
        }
        navigable.active_document_origin()
    };

    // 1. Let top-document be the active document in document's navigable's top-level traversable.
    let top_document_navigable = document_navigable.top_level_traversable();

    // 2. Let top-origin be the origin of top-document's URI if top-document's sandboxed origin browsing context flag
    //    is set, and top-document's origin otherwise.
    let Some(top_origin) = origin_for_cookies(top_document_navigable) else {
        return opaque_origin();
    };

    // 3. Let documents be a list consisting of the active documents of document's inclusive ancestor navigables.
    // 4. For each item in documents:
    for item in document_navigable.inclusive_ancestors() {
        // 1. Let origin be the origin of item's URI if item's sandboxed origin browsing context flag is set, and
        //    item's origin otherwise.
        let origin = origin_for_cookies(item);

        // 2. If origin is not same-site with top-origin, return an origin set to an opaque origin.
        if !origin.is_some_and(|origin| origin.is_same_site(&top_origin)) {
            return opaque_origin();
        }
    }

    // 5. Return top-origin.
    top_origin
}

/// Calls `receive` with the site for cookies of `document`, a URL::FFI::FfiOrigin.
///
/// # Safety
///
/// `receive` must take `context`, and copy the origin before returning.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_document_site_for_cookies(
    document: EntryNode<'_>,
    context: *mut c_void,
    receive: ReceiveLentValue,
) {
    let (_, document) = document.enter();
    FfiOrigin::with_origin(&site_for_cookies(document), |origin| {
        // SAFETY: Guaranteed by the caller.
        unsafe { receive(context, (&raw const *origin).cast()) };
    });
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

static FULL_ACTIVITY_EPOCH: AtomicU64 = AtomicU64::new(1);

pub(crate) fn invalidate_full_activity() {
    FULL_ACTIVITY_EPOCH.fetch_add(1, Ordering::Relaxed);
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_invalidate_full_activity() {
    invalidate_full_activity();
}

/// https://html.spec.whatwg.org/multipage/document-sequences.html#fully-active
pub(crate) fn is_fully_active(document: NodeRef) -> bool {
    // OPTIMIZATION: The answer is kept until invalidate_full_activity().
    let epoch = FULL_ACTIVITY_EPOCH.load(Ordering::Relaxed);
    if let Some(is_fully_active) = document.document_core().known_full_activity(epoch) {
        return is_fully_active;
    }
    let is_fully_active = compute_is_fully_active(document);
    document.document_core().set_known_full_activity(epoch, is_fully_active);
    is_fully_active
}

fn compute_is_fully_active(document: NodeRef) -> bool {
    // A Document d is said to be fully active when d is the active document of a navigable navigable, and either
    // navigable is a top-level traversable or navigable's container document is fully active.
    let Some(navigable) = node_navigable(document) else {
        return false;
    };

    // NB: A destroyed navigable has no container, but its document keeps its navigable until it has unloaded, which
    //     happens after a round-trip through the UI process.
    // INTEROP: Other engines unload the documents of a removed iframe — its own and its descendants' — before they
    //          detach it, so their pagehide, visibilitychange, and unload handlers see fully active documents. So a
    //          document in a destroyed subtree is fully active exactly while it's unloading, whether or not the document
    //          its container belongs to has started unloading yet.
    if navigable.is_in_a_destroyed_subtree() {
        return document.document_core().unload_counter() > 0;
    }

    // NB: The container document is the parent navigable's active document. Asking the parent navigable lets a parent
    //     hosted in another process answer from its replicated state.
    navigable.is_top_level_traversable()
        || navigable
            .parent()
            .is_some_and(NavigableRef::active_document_is_fully_active)
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_is_fully_active(document: EntryNode<'_>) -> bool {
    let (_, document) = document.enter();
    is_fully_active(document)
}

/// https://html.spec.whatwg.org/multipage/document-sequences.html#node-navigable
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_set_node_navigable(document: EntryNode<'_>, navigable: RawNullableNavigableRef) {
    let (main_thread, document) = document.enter();
    let navigable = Option::<NavigableRef>::from(navigable).and_then(NavigableRef::as_local);
    let previous_navigable = node_navigable(document);
    if previous_navigable == navigable {
        return;
    }
    let core = document.document_core();
    core.node_navigable().set(&main_thread, navigable);
    if navigable.is_some() {
        core.navigable_awaiting_activation().set(&main_thread, None);
    }
    invalidate_full_activity();
    // SAFETY: The document and the navigables are live.
    unsafe {
        web_dom_document_node_navigable_changed(
            document,
            previous_navigable.map(|navigable| *navigable).into(),
            navigable.map(|navigable| *navigable).into(),
        );
    };
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_set_navigable_awaiting_activation(
    document: EntryNode<'_>,
    navigable: RawLocalNavigableRef,
) {
    let (main_thread, document) = document.enter();
    document
        .document_core()
        .navigable_awaiting_activation()
        .set(&main_thread, Some(navigable));
}

/// https://html.spec.whatwg.org/multipage/document-sequences.html#ancestor-navigables
pub(crate) fn ancestor_navigables(document: NodeRef) -> Vec<ForeignCellRoot> {
    // FIXME: The document's node navigable should not be null here. But we currently do not implement the "unload a
    //        document and its descendants" steps correctly, and the navigable becomes null during unloading. We are
    //        essentially destroying the document too early. See: https://github.com/LadybirdBrowser/ladybird/issues/7825
    let Some(document_node_navigable) = node_navigable(document) else {
        return Vec::new();
    };

    // 1. Let navigable be document's node navigable's parent.
    let mut navigable = document_node_navigable.parent();

    // 2. Let ancestors be an empty list.
    let mut ancestors = Vec::new();

    // 3. While navigable is not null:
    while let Some(ancestor) = navigable {
        // 1. Prepend navigable to ancestors.
        ancestors.insert(0, root_navigable(ancestor));

        // 2. Set navigable to navigable's parent.
        navigable = ancestor.parent();
    }

    // 4. Return ancestors.
    ancestors
}

/// https://html.spec.whatwg.org/multipage/document-sequences.html#inclusive-ancestor-navigables
fn inclusive_ancestor_navigables(document: NodeRef) -> Vec<ForeignCellRoot> {
    // FIXME: The document's node navigable should not be null here. But we currently do not implement the "unload a
    //        document and its descendants" steps correctly, and the navigable becomes null during unloading. We are
    //        essentially destroying the document too early. See: https://github.com/LadybirdBrowser/ladybird/issues/7825
    let Some(document_node_navigable) = node_navigable(document) else {
        return Vec::new();
    };

    // 1. Let navigables be document's ancestor navigables.
    let mut navigables = ancestor_navigables(document);

    // 2. Append document's node navigable to navigables.
    navigables.push(root_navigable(*document_node_navigable));

    // 3. Return navigables.
    navigables
}

/// https://html.spec.whatwg.org/multipage/document-sequences.html#descendant-navigables
pub(crate) fn descendant_navigables(document: NodeRef) -> Vec<ForeignCellRoot> {
    // 1. Let navigables be new list.
    let mut navigables = Vec::new();

    // 2. Let navigableContainers be a list of all shadow-including descendants of document that are navigable
    //    containers, in shadow-including tree order.
    // 3. For each navigableContainer of navigableContainers:
    for navigable_container in shadow_including_inclusive_descendants(document).skip(1) {
        // 1. If navigableContainer's content navigable is null, then continue.
        let Some(content_navigable) = content_navigable(navigable_container) else {
            continue;
        };

        // 2. Extend navigables with navigableContainer's content navigable's active document's inclusive descendant
        //    navigables.
        navigables.extend(content_navigable.active_document_inclusive_descendant_navigables());
    }

    // 4. Return navigables.
    navigables
}

/// https://html.spec.whatwg.org/multipage/document-sequences.html#inclusive-descendant-navigables
pub(crate) fn inclusive_descendant_navigables(document: NodeRef) -> Vec<ForeignCellRoot> {
    // FIXME: The document's node navigable should not be null here. But we currently do not implement the "unload a
    //        document and its descendants" steps correctly, and the navigable becomes null during unloading. We are
    //        essentially destroying the document too early. See: https://github.com/LadybirdBrowser/ladybird/issues/7825
    let Some(document_node_navigable) = node_navigable(document) else {
        return Vec::new();
    };

    // 1. Let navigables be « document's node navigable ».
    let mut navigables = vec![root_navigable(*document_node_navigable)];

    // 2. Extend navigables with document's descendant navigables.
    navigables.extend(descendant_navigables(document));

    // 3. Return navigables.
    navigables
}

/// https://html.spec.whatwg.org/multipage/document-sequences.html#document-tree-child-navigables
pub(crate) fn document_tree_child_navigables(document: NodeRef) -> Vec<ForeignCellRoot> {
    // 1. If document's node navigable is null, then return the empty list.
    // AD-HOC: A document in a destroyed navigable's subtree is no longer in the navigable tree, although it keeps its
    //         navigable until the destruction completes.
    if node_navigable(document).is_none_or(|navigable| navigable.is_in_a_destroyed_subtree()) {
        return Vec::new();
    }

    // 2. Let navigables be new list.
    let mut navigables: Vec<ForeignCellRoot> = Vec::new();

    // 3. Let navigableContainers be a list of all descendants of document that are navigable containers, in tree order.
    // 4. For each navigableContainer of navigableContainers:
    //     1. If navigableContainer's content navigable is null, then continue.
    //     2. Append navigableContainer's content navigable to navigables.
    // OPTIMIZATION: Iterate all navigable containers to avoid a full tree traversal.
    for_each_navigable_container(|navigable_container| {
        let Some(content_navigable) = content_navigable(navigable_container) else {
            return;
        };
        if !document.is_ancestor_of(navigable_container) {
            return;
        }
        let index = navigables
            .iter()
            .position(|navigable| {
                let container = rooted_navigable(navigable).container();
                is_before(
                    navigable_container,
                    container.expect("a content navigable has a container"),
                )
            })
            .unwrap_or(navigables.len());
        navigables.insert(index, root_navigable(content_navigable));
    });

    // 5. Return navigables.
    navigables
}

/// # Safety
///
/// `receive` must take `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_document_ancestor_navigables(
    document: EntryNode<'_>,
    context: *mut c_void,
    receive: ReceiveNavigable,
) {
    let (_, document) = document.enter();
    // SAFETY: Guaranteed by the caller.
    unsafe { lend_navigables(&ancestor_navigables(document), context, receive) };
}

/// # Safety
///
/// `receive` must take `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_document_inclusive_ancestor_navigables(
    document: EntryNode<'_>,
    context: *mut c_void,
    receive: ReceiveNavigable,
) {
    let (_, document) = document.enter();
    // SAFETY: Guaranteed by the caller.
    unsafe { lend_navigables(&inclusive_ancestor_navigables(document), context, receive) };
}

/// # Safety
///
/// `receive` must take `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_document_descendant_navigables(
    document: EntryNode<'_>,
    context: *mut c_void,
    receive: ReceiveNavigable,
) {
    let (_, document) = document.enter();
    // SAFETY: Guaranteed by the caller.
    unsafe { lend_navigables(&descendant_navigables(document), context, receive) };
}

/// # Safety
///
/// `receive` must take `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_document_inclusive_descendant_navigables(
    document: EntryNode<'_>,
    context: *mut c_void,
    receive: ReceiveNavigable,
) {
    let (_, document) = document.enter();
    // SAFETY: Guaranteed by the caller.
    unsafe { lend_navigables(&inclusive_descendant_navigables(document), context, receive) };
}

/// # Safety
///
/// `receive` must take `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_document_document_tree_child_navigables(
    document: EntryNode<'_>,
    context: *mut c_void,
    receive: ReceiveNavigable,
) {
    let (_, document) = document.enter();
    // SAFETY: Guaranteed by the caller.
    unsafe { lend_navigables(&document_tree_child_navigables(document), context, receive) };
}
