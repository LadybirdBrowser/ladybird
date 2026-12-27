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
use crate::html::offset_parent::flat_tree_parent_element;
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
use smallvec::SmallVec;

use super::attributes::fly_string_of;
use super::attributes::release_qualified_name;
use super::bindings::main_thread_and_node;
use super::clone::CloneError;
use super::clone::Cloning;
use super::clone::clone_a_node;
use super::cssom_view::document_element;
use super::cssom_view::forced_read;
use super::cssom_view::layout_node;
use super::cssom_view::viewport_and_page_facts;
use super::cssom_view::viewport_rect;
use super::document_load_event_delayer::web_dom_document_report_navigable_state_to_remote_container;
use super::element::as_element;
use super::element_core::ELEMENT_STYLE_IS_STYLE_QUERY_CONTAINER;
use super::element_factory::ElementRegistry;
use super::element_factory::create_an_element;
use super::element_factory::with_qualified_name;
use super::element_steps::attribute_is_presentational_hint;
use super::hooks::HookException;
use super::layout_invalidation::set_needs_repaint_and_hit_test;
use super::node::NodeCell;
use super::node_class::NodeClassId;
use super::node_core::DOCUMENT_IS_HTML_DOCUMENT;
use super::node_core::DOCUMENT_OPEN_NAVIGATION_PARSER_WAS_ABORTED;
use super::node_core::DocumentLoadingFlag;
use super::node_core::ParserStartHold;
use super::node_objects::DocumentObject;
use super::node_ref::NodeRef;
use super::node_ref::RawNodeRef;
use super::pre_insert::PreInsertValidity;
use super::qualified_name::ValidationContext;
use super::qualified_name::is_valid_element_local_name;
use super::qualified_name::validate_and_extract;
use super::queries::flat_tree_parent;
use super::queries::is_before;
use super::rooted_nodes::RootedNodes;
use super::rooted_nodes::with_rooted_nodes;
use super::strings::BorrowedString;
use super::strings::FlyStringField;
use super::tree::shadow_including_inclusive_descendants;
use crate::css::css_enums::scroll_snap_strictness;
use crate::css::css_pixels::{CssPixelPoint, CssPixelRect};
use crate::css::element_states::link_href;
use crate::css::scroll_state::snapshot_post_layout_state;
use crate::css::style::arrival_walk::has_pending_list_box_updates;
use crate::css::style::bridge::FfiStateFact;
use crate::css::style::dom_inputs::record_element_state_changed;
use crate::css::style::engine_calls::has_size_containers_needing_evaluation_after_layout;
use crate::css::style::engine_calls::may_have_styles_decided_by_size_containers;
use crate::css::style::engine_calls::style_engine_has_pending_transaction;
use crate::css::style::scope_sheets::layout_node_arena_host;
use crate::css::style::sheet_input::host_of;
use crate::css::style::style_computer::style_engine_begin_style_record_view_epoch;
use crate::css::style::style_computer::style_engine_end_style_record_view_epoch;
use crate::domurl;
use crate::encoding_detection::get_an_encoding;
use crate::html::body::body_element;
use crate::html::custom_element_registry::CustomElementRegistry;
use crate::html::document_accessibility;
use crate::html::document_lifecycle::web_html_run_function;
use crate::html::event_loop::task::TaskSource;
use crate::html::event_loop::task::queue_a_global_task;
use crate::html::form_owner;
use crate::html::html_image_element::republish_presentational_hints;
use crate::html::navigable::LocalNavigableRef;
use crate::html::navigable::NavigableRef;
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
use crate::html::parser::active_parser;
use crate::html::parser::utf16_view_from_ffi;
use crate::html::presentational_hints::has_attribute;
use crate::html::script::web_dom_document_schedule_html_parser_end_check;
use crate::html::the_end::release_service_worker_jobs;
use crate::layout::CommittedRect;
use crate::layout::FfiLayoutUpdateInputs;
use crate::layout::committed_box_rect_holds;
use crate::layout::committed_box_sizes_that_hold;
use crate::layout::document_host_update_layout_is_running;
use crate::layout::fragment_tree::SizeHeld;
use crate::layout::known_layout_staleness as known_layout_staleness_of_host;
use crate::layout::layout_changes;
use crate::layout::layout_is_up_to_date as layout_of_host_is_up_to_date;
use crate::layout::node_data::NodeSlotId;
use crate::layout::run_layout_update;
use crate::namespace;
use crate::painting::ffi::render_state_has_paintable_row;
use crate::render_state::BegunRead;
use crate::render_state::DocumentHost;
use crate::stage::MainThread;
use crate::stage::OnMainThread;
use crate::svg::referrers;
use crate::svg::svg_element;

unsafe extern "C" {
    /// Has the cookie version of `document` follow its URL, which changed from `old_url` to `new_url`.
    fn web_dom_document_url_changed(document: RawNodeRef, old_url: &RustUrl, new_url: &RustUrl);
    /// Has the style of `document` follow its origin, which changed.
    fn web_dom_document_origin_changed(document: RawNodeRef);
    fn web_dom_document_is_temporary_for_fragment_parsing(document: NonNull<NodeCell>) -> bool;
    fn web_dom_document_shared_element_data_cache(document: NonNull<NodeCell>) -> *mut core::ffi::c_void;
    fn web_dom_document_layout_state(document: RawNodeRef, state: &mut DocumentLayoutState);
    fn web_dom_document_pending_work(document: RawNodeRef, work: &mut DocumentPendingWork);
    fn web_dom_document_layout_step(document: RawNodeRef, step: DocumentLayoutStep) -> bool;
    fn web_dom_document_flush_throttled_animation_style_update_for_node(document: RawNodeRef, node: RawNodeRef);
    fn web_dom_document_pending_tree_build_may_reconcile_stale_list_above(
        document: RawNodeRef,
        inherited_from: *const u32,
        inherited_from_length: usize,
    ) -> bool;
    fn web_dom_document_node_navigable_changed(
        document: RawNodeRef,
        previous_navigable: RawNullableNavigableRef,
        navigable: RawNullableNavigableRef,
    );
    /// Returns a Platform::Timer that releases the held parser start of `document`, or null in test mode.
    fn web_dom_document_start_parser_start_hold_cap(document: RawNodeRef) -> Option<NonNull<c_void>>;
    fn web_dom_document_current_high_resolution_time(document: RawNodeRef) -> f64;
    fn web_dom_document_request_rendering_update(document: RawNodeRef);
}

/// https://www.w3.org/TR/hr-time-3/#dfn-current-high-resolution-time
pub(crate) fn current_high_resolution_time(document: NodeRef) -> f64 {
    // SAFETY: The document is live.
    unsafe { web_dom_document_current_high_resolution_time(document) }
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
        Some(serialized_url(&url))
    }
}

/// The result of applying the URL serializer to `url`.
pub(crate) fn serialized_url(url: &Url) -> ak::Utf16String {
    ak::Utf16String::from_ascii(url.serialize(ExcludeFragment::No).as_bytes())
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

/// Origins that C++ gathers to hand them over.
pub struct OriginList(Vec<Origin>);

impl OriginList {
    /// # Safety
    ///
    /// `list` must be a list of rust_dom_create_origin_list() that C++ hands over.
    pub unsafe fn into_origins(list: NonNull<Self>) -> Vec<Origin> {
        // SAFETY: Guaranteed by the caller.
        unsafe { Box::from_raw(list.as_ptr()) }.0
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_create_origin_list() -> NonNull<OriginList> {
    NonNull::from(Box::leak(Box::new(OriginList(Vec::new()))))
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_origin_list_append(list: &mut OriginList, origin: &FfiOrigin) {
    // SAFETY: The caller lends the origin for the call.
    list.0.push(unsafe { origin.to_origin() });
}

/// Calls `on_origin` with `context` and each origin of the list, or returns false if the list is null.
/// https://html.spec.whatwg.org/multipage/dom.html#concept-document-internal-ancestor-origin-objects-list
///
/// # Safety
/// The callback must take `context`, and copy the origin before returning.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_document_internal_ancestor_origin_objects_list(
    document: EntryNode<'_>,
    context: *mut c_void,
    on_origin: unsafe extern "C" fn(*mut c_void, *const FfiOrigin),
) -> bool {
    let (_, document) = document.enter();
    let Some(list) = document.document_core().internal_ancestor_origin_objects_list.get() else {
        return false;
    };
    for origin in list.iter() {
        // SAFETY: Guaranteed by the caller.
        FfiOrigin::with_origin(origin, |origin| unsafe {
            on_origin(context, origin);
        });
    }
    true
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
    let host_without_local_link_selectors = document
        .document_core()
        .style_engine_host()
        .filter(|host| host.known_selectors_test_local_link() == Some(false));
    if let Some(host) = host_without_local_link_selectors {
        host.engine_memo().local_link_state_is_withheld.set(true);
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
                if document
                    .document_core()
                    .active_sandboxing_flag_set()
                    .contains(SandboxingFlagSet::SANDBOXED_ORIGIN)
                {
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

pub(crate) fn set_ready_to_run_scripts_unless_parser_start_is_held(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
) {
    let core = document.document_core();
    if core.parser_start_hold().get() != ParserStartHold::Requested {
        set_ready_to_run_scripts(main_thread, document);
        return;
    }

    core.parser_start_hold().set(ParserStartHold::Holding);
    // SAFETY: The document is live.
    if let Some(cap) = unsafe { web_dom_document_start_parser_start_hold_cap(document) } {
        core.parser_start_hold_cap().set(cap);
    }
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#scripts-may-run-for-the-newly-created-document
fn set_ready_to_run_scripts(main_thread: &mut MainThread<'_>, document: NodeRef) {
    let core = document.document_core();
    core.set_loading_flag(DocumentLoadingFlag::ReadyToRunScripts, true);
    // The parser starts in a task of its own: This runs while a history step is being applied, and the parser can
    // run script.
    if core.deferred_parser_start().get().is_some() {
        queue_a_global_task(main_thread, document, TaskSource::Networking, |_, document| {
            let deferred_parser_start = document.document_core().deferred_parser_start();
            if let Some(callback) = deferred_parser_start.get() {
                deferred_parser_start.clear();
                // SAFETY: The stack keeps the function alive.
                unsafe { web_html_run_function(callback) };
            }
        });
    }
}

pub(crate) fn release_held_parser_start(main_thread: &mut MainThread<'_>, document: NodeRef) {
    let core = document.document_core();
    core.parser_start_hold_cap().stop_and_clear();
    if core.parser_start_hold().replace(ParserStartHold::None) == ParserStartHold::Holding {
        set_ready_to_run_scripts(main_thread, document);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_release_held_parser_start(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter();
    release_held_parser_start(&mut main_thread, document);
}

pub(crate) fn abort_pending_navigation_parser_for_open(main_thread: &mut MainThread<'_>, document: NodeRef) {
    let core = document.document_core();
    if !core.has_loading_flag(DocumentLoadingFlag::NavigationParserIsPending) {
        return;
    }
    core.set_loading_flag(DocumentLoadingFlag::NavigationParserIsPending, false);
    core.set_open_flag(DOCUMENT_OPEN_NAVIGATION_PARSER_WAS_ABORTED, true);
    core.deferred_parser_start().clear();
    // NB: The parser that the hold kept from starting will not start, so the hold has nothing left to hold.
    release_held_parser_start(main_thread, document);
    release_service_worker_jobs(document.cell());
}

/// https://html.spec.whatwg.org/multipage/dom.html#render-blocked
fn is_render_blocked(document: NodeRef) -> bool {
    // A Document document is render-blocked if both of the following are true:
    // - document's render-blocking element set is non-empty, or document allows adding render-blocking elements.
    // - The current high resolution time given document's relevant global object has not exceeded an implementation-defined timeout value.

    // NOTE: This timeout is implementation-defined.
    //       Other browsers are willing to wait longer, but let's start with 30 seconds.
    const MAX_TIME_TO_BLOCK_RENDERING_IN_MS: f64 = 30000.0;

    // SAFETY: The document is live.
    let now = unsafe { web_dom_document_current_high_resolution_time(document) };
    if now > MAX_TIME_TO_BLOCK_RENDERING_IN_MS {
        return false;
    }

    let core = document.document_core();
    if !core.render_blocking_elements().is_empty() {
        return true;
    }

    // AD-HOC: HTML blocks a bodyless document even after parsing. Removing the body while deferred scripts are
    //         pending shouldn't stop rendering once the parser has stopped.
    if !allows_adding_render_blocking_elements(document) {
        return false;
    }
    if core.has_loading_flag(DocumentLoadingFlag::NavigationParserIsPending) {
        return true;
    }
    // SAFETY: The document keeps its parser alive.
    active_parser(document).is_some_and(|parser| !unsafe { parser.as_ref() }.is_stopped())
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_is_render_blocked(document: EntryNode<'_>) -> bool {
    let (_, document) = document.enter();
    is_render_blocked(document)
}

/// https://html.spec.whatwg.org/multipage/dom.html#allows-adding-render-blocking-elements
pub(super) fn allows_adding_render_blocking_elements(document: NodeRef) -> bool {
    // A document allows adding render-blocking elements if document's content type is "text/html" and the body element of document is null.
    Utf16View::from(document.document_core().content_type().units()) == "text/html" && body_element(document).is_none()
}

// The container of a render-blocked document paints nothing for it, and leaves the wheel events over it to the main
// thread, so it paints again once the document is no longer render-blocked.
fn repaint_container(main_thread: &mut MainThread<'_>, document: NodeRef) {
    if let Some(container) = node_navigable(document).and_then(|navigable| navigable.container()) {
        set_needs_repaint_and_hit_test(main_thread, container);
    }
}

pub(crate) fn body_element_may_have_changed(main_thread: &mut MainThread<'_>, document: NodeRef, has_body: bool) {
    let core = document.document_core();
    if core.had_body_element().replace(has_body) || !has_body {
        return;
    }
    // NB: A document without a body allows adding render-blocking elements, which has it render-blocked while it is parsed.
    if core.render_blocking_elements().is_empty() {
        repaint_container(main_thread, document);
    }
}

pub(crate) fn add_render_blocking_element(document: NodeRef, element: NodeRef) {
    let render_blocking_elements = document.document_core().render_blocking_elements();
    if !render_blocking_elements.contains(element) {
        render_blocking_elements.push(element);
    }
}

pub(super) fn remove_render_blocking_element(main_thread: &mut MainThread<'_>, document: NodeRef, element: NodeRef) {
    let render_blocking_elements = document.document_core().render_blocking_elements();
    if let Some(index) = render_blocking_elements.position(element) {
        render_blocking_elements.swap_remove(index);
    }
    if !render_blocking_elements.is_empty() {
        return;
    }

    repaint_container(main_thread, document);

    request_rendering_update(document);
}

/// Has the event loop update the rendering of `document` again.
pub(crate) fn request_rendering_update(document: NodeRef) {
    // SAFETY: The document is live.
    unsafe { web_dom_document_request_rendering_update(document) };
}

/// https://html.spec.whatwg.org/multipage/parsing.html#ready-for-post-load-tasks
pub(crate) fn set_ready_for_post_load_tasks(document: NodeRef, ready: bool) {
    let core = document.document_core();
    core.set_is_ready_for_post_load_tasks(ready);
    if ready {
        core.opened_contents_still_loading().set(false);
        did_change_whether_it_delays_its_container(document);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_set_ready_for_post_load_tasks(document: EntryNode<'_>, ready: bool) {
    let (_, document) = document.enter();
    set_ready_for_post_load_tasks(document, ready);
}

pub(crate) fn did_change_whether_it_delays_its_container(document: NodeRef) {
    if let Some(navigable) = node_navigable(document) {
        // SAFETY: The documents are live.
        unsafe {
            if let Some(container) = navigable.container() {
                web_dom_document_schedule_html_parser_end_check(container.document().cell().into());
            } else {
                web_dom_document_report_navigable_state_to_remote_container(document);
            }
        }
    }
}

pub(crate) fn reset_load_completion_for_open(document: NodeRef) {
    let container_document = node_navigable(document)
        .and_then(|navigable| navigable.container())
        .map(NodeRef::document);
    if container_document.is_none_or(|document| document.document_core().load_event_still_needed()) {
        set_ready_for_post_load_tasks(document, false);
    }
    document.document_core().opened_contents_still_loading().set(true);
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
pub(crate) fn inclusive_ancestor_navigables(document: NodeRef) -> Vec<ForeignCellRoot> {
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

/// Why the layout of a document is updated.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateLayoutReason {
    AnimationCommitStyles,
    AutoScrollSelection,
    CanvasFont,
    ChildDocumentStyleUpdate,
    CursorLineNavigation,
    Debugging,
    DocumentCaretPositionFromPoint,
    DocumentElementFromPoint,
    DocumentElementsFromPoint,
    DocumentFindMatchingText,
    DocumentReadinessComplete,
    DocumentSetDesignMode,
    DumpDisplayList,
    ElementCheckVisibility,
    ElementClientHeight,
    ElementClientWidth,
    ElementFocusableAreaRendering,
    ElementGetClientRects,
    ElementIsFocusableScrollContainer,
    ElementIsPotentiallyScrollable,
    ElementScroll,
    ElementScrollHeight,
    ElementScrollIntoView,
    ElementScrollLeft,
    ElementScrollTop,
    ElementScrollWidth,
    ElementSetScrollLeft,
    ElementSetScrollTop,
    EventHandlerHandleKeyDown,
    EventHandlerHandleMouseDown,
    EventHandlerHandleMouseMove,
    EventHandlerHandleMouseWheel,
    EventHandlerShowContextMenu,
    ExtensionPopupPreferredSize,
    FontFaceSetReady,
    GetAnimations,
    HTMLElementGetTheTextSteps,
    HTMLElementOffsetHeight,
    HTMLElementOffsetLeft,
    HTMLElementOffsetParent,
    HTMLElementOffsetTop,
    HTMLElementOffsetWidth,
    HTMLElementScrollParent,
    HTMLEmbedElement,
    HTMLEventLoopRenderingUpdate,
    HTMLImageElementHeight,
    HTMLImageElementWidth,
    HTMLImageElementX,
    HTMLImageElementY,
    HTMLInputElementHeight,
    HTMLInputElementWidth,
    HTMLLabelElementActivationBehavior,
    HTMLTextAreaElementHardWrap,
    InputCaretRect,
    InspectAccessibilityTree,
    InspectDOMTree,
    InspectDevToolsLayoutData,
    InternalsHitTest,
    MediaQueryListMatches,
    NavigableSelectedText,
    NavigableViewportScroll,
    ProcessScreenshot,
    RangeGetClientRects,
    RasterizeElement,
    ResolvedCSSStyleDeclarationProperty,
    SVGDecodedImageDataRender,
    SVGGraphicsElementGetBBox,
    SVGGraphicsElementGetCTM,
    SVGGraphicsElementGetScreenCTM,
    SVGLengthValue,
    SVGPathLength,
    SVGTextContentElementTextQuery,
    ScrollCursorIntoView,
    ScrollTimelineSource,
    ViewTimelineSource,
    ViewTransitionCapture,
    ViewTransitionPseudoElementStyles,
    ViewportScrollOffset,
    ViewportSize,
    WindowScroll,
}

impl UpdateLayoutReason {
    /// Whether a read for the reason of a node in the contents an element skips needs their layout.
    fn reads_layout_of_skipped_contents(self) -> bool {
        self.reads_layout_geometry()
            || matches!(
                self,
                Self::ElementIsFocusableScrollContainer
                    | Self::HTMLTextAreaElementHardWrap
                    | Self::ResolvedCSSStyleDeclarationProperty
                    | Self::SVGGraphicsElementGetCTM
                    | Self::SVGGraphicsElementGetScreenCTM
                    | Self::SVGLengthValue
                    | Self::SVGPathLength
            )
    }

    /// Whether the layout is painted or hit, unlike one that a script reads.
    fn shows_layout(self) -> bool {
        matches!(
            self,
            Self::DocumentCaretPositionFromPoint
                | Self::DocumentElementFromPoint
                | Self::DocumentElementsFromPoint
                | Self::EventHandlerHandleMouseDown
                | Self::EventHandlerHandleMouseMove
                | Self::EventHandlerHandleMouseWheel
                | Self::EventHandlerShowContextMenu
                | Self::HTMLEventLoopRenderingUpdate
                | Self::InternalsHitTest
                | Self::ProcessScreenshot
                | Self::RasterizeElement
        )
    }

    /// Whether up-to-date layout geometry is all that a read for the reason needs, so that the read can be answered from
    /// what committed layout already holds. A read that also consults computed style, paint state or the visual context
    /// tree is not one of these, and neither is anything that mutates.
    fn reads_layout_geometry(self) -> bool {
        matches!(
            self,
            Self::CursorLineNavigation
                | Self::ElementClientHeight
                | Self::ElementClientWidth
                | Self::ElementGetClientRects
                | Self::ElementScrollLeft
                | Self::ElementScrollTop
                | Self::HTMLElementOffsetHeight
                | Self::HTMLElementOffsetLeft
                | Self::HTMLElementOffsetParent
                | Self::HTMLElementOffsetTop
                | Self::HTMLElementOffsetWidth
                | Self::HTMLElementScrollParent
                | Self::HTMLImageElementHeight
                | Self::HTMLImageElementWidth
                | Self::HTMLImageElementX
                | Self::HTMLImageElementY
                | Self::HTMLInputElementHeight
                | Self::HTMLInputElementWidth
                | Self::SVGGraphicsElementGetBBox
                | Self::SVGTextContentElementTextQuery
                | Self::ViewportSize
        )
    }
}

/// The state of a document that decides, before its host is asked, whether its layout is up to date.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DocumentLayoutState {
    /// Whether the document reads its layout as a frame in flight left it.
    pub reads_layout_as_it_flew: bool,
    /// Whether a style update computed off the main thread isn't applied yet.
    pub has_flown_style_update: bool,
    pub has_layout_node_arena: bool,
    /// Whether an element joins or leaves the top layer, which rebuilds its box.
    pub has_pending_top_layer_changes: bool,
}

/// The work that waits for the next style or layout update of a document, and what that work may affect.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DocumentPendingWork {
    pub has_completed_style_update: bool,
    /// Whether elements have style or SVG presentation attributes that are not synchronized yet.
    pub has_dirty_style_attributes: bool,
    /// Whether the style engine is still to submit input that the host recorded for it.
    pub has_recorded_style_input: bool,
    pub needs_media_rule_evaluation: bool,
    pub needs_animated_style_update: bool,
    pub needs_scroll_container_resnap: bool,
    pub may_have_scroll_snap_areas: bool,
    pub has_list_items_pending_renumber: bool,
    pub css_transitions_may_observe_style_changes: bool,
}

/// A step of bringing the style or layout of a document up to date.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocumentLayoutStep {
    ObserveIntersectionsInLayoutInFlight,
    DrainFlownStyleUpdate,
    NoteStyleReadBetweenRenderingUpdates,
    FlushThrottledAnimationStyleUpdate,
    SynchronizeDirtyStyleAttributes,
    UpdateStyle,
    ProcessPendingListItemRenumbers,
    /// Answers whether the pending style input may move layout.
    PendingStyleMayAffectLayoutGeometry,
    DeferPendingStyleForGeometryRead,
    /// Answers whether a style update would do nothing.
    CanKeepStyleForGeometryRead,
    BeginStyleStabilizationEpoch,
    EndStyleStabilizationEpoch,
    RequestWantedFontFaces,
    /// Answers whether an image or a font face that the last layout update went without may be there by now.
    TakeOwedImageOrFontFace,
    HandSvgRootNaturalSizeToContainer,
    ReSnapScrollContainers,
    FlushPendingDomMutations,
}

fn layout_state(document: NodeRef) -> DocumentLayoutState {
    let mut state = DocumentLayoutState::default();
    // SAFETY: The document is live.
    unsafe { web_dom_document_layout_state(document, &mut state) };
    state
}

fn pending_work(document: NodeRef) -> DocumentPendingWork {
    let mut work = DocumentPendingWork::default();
    // SAFETY: The document is live.
    unsafe { web_dom_document_pending_work(document, &mut work) };
    work
}

/// Can allocate. Runs no script.
fn layout_step(_: &mut MainThread<'_>, document: NodeRef, step: DocumentLayoutStep) -> bool {
    // SAFETY: The document is live, and the call is made on the main thread.
    unsafe { web_dom_document_layout_step(document, step) }
}

/// The read of the render state of `document` that a layout read holds, and the host it reads.
fn begin_layout_read(document: NodeRef) -> (&'static DocumentHost, &'static BegunRead) {
    let host = host_of(document);
    (host, host.begun_read_of_script_call(forced_read()))
}

/// Whether `document` is the active document of its navigable.
/// https://html.spec.whatwg.org/multipage/document-sequences.html#active-document
pub(crate) fn is_active(document: NodeRef) -> bool {
    node_navigable(document).and_then(LocalNavigableRef::active_document) == Some(document)
}

pub(crate) fn layout_is_up_to_date(document: NodeRef) -> bool {
    layout_is_up_to_date_in(document, &layout_state(document))
}

fn layout_is_up_to_date_in(document: NodeRef, state: &DocumentLayoutState) -> bool {
    if !is_active(document) || state.reads_layout_as_it_flew {
        return true;
    }
    // Style that flew is pending until a read of the document drains it: a read of a document it embeds asks here, and
    // lays the document out to drain it. Without an arena there is no layout root either, so there is a tree to build.
    if state.has_flown_style_update || !state.has_layout_node_arena || state.has_pending_top_layer_changes {
        return false;
    }
    layout_of_host_is_up_to_date(host_of(document))
}

/// What keeps the layout of a document from being up to date, as far as the host knows without reading the render state.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KnownLayoutStaleness {
    NoneKnown,
    /// A style update computed off the main thread isn't applied yet.
    FlownStyleUpdate,
    /// The document has no layout node arena, so no layout tree either.
    NoLayoutNodeArena,
    /// A frame is still being rendered off the main thread, or a layout round rendered with it isn't taken in yet.
    FrameInFlight,
    /// The render state's layout is out of date.
    LayoutOutOfDate,
    /// The layout tree's update marks ask for a build.
    LayoutTreeNeedsBuild,
    /// An element joins or leaves the top layer, which rebuilds its box once the rendering update gets to it.
    TopLayerChangePending,
}

pub(crate) fn known_layout_staleness(document: NodeRef) -> KnownLayoutStaleness {
    let state = layout_state(document);
    if !is_active(document) || state.reads_layout_as_it_flew {
        return KnownLayoutStaleness::NoneKnown;
    }
    if state.has_flown_style_update {
        return KnownLayoutStaleness::FlownStyleUpdate;
    }
    if !state.has_layout_node_arena {
        return KnownLayoutStaleness::NoLayoutNodeArena;
    }
    let staleness = known_layout_staleness_of_host(host_of(document));
    // NB: Joining or leaving the top layer rebuilds the element's box. The layout tree gets its marks after
    //     style update, but we already know that the layout will change.
    if staleness != KnownLayoutStaleness::FrameInFlight && state.has_pending_top_layer_changes {
        return KnownLayoutStaleness::TopLayerChangePending;
    }
    staleness
}

/// Whether the layout of `document` is not up to date, as far as the host knows without reading the render state.
pub(crate) fn layout_is_known_stale(document: NodeRef) -> bool {
    known_layout_staleness(document) != KnownLayoutStaleness::NoneKnown
}

/// Whether a layout update of `document` is running.
pub(crate) fn is_running_update_layout(document: NodeRef) -> bool {
    layout_node_arena_host(document, false).is_some_and(|host| document_host_update_layout_is_running(host))
}

/// Each thing that can stand between what script wrote and the committed layout, or that makes it unsafe for a geometry
/// read to leave work pending. geometry_read_concerns() is the one place that collects them, and
/// [`GeometryReadConcern::stopped_paths`] is the one place that says which read may go on in spite of which.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GeometryReadConcern {
    /// The document has not completed its first style update.
    FirstStyleUpdate,
    /// A style update computed off the main thread isn't applied yet.
    FlownStyleUpdate,
    /// The document has no layout node arena, so no layout tree either.
    NoLayoutNodeArena,
    /// A frame is still being rendered off the main thread, or a layout round rendered with it isn't taken in yet.
    FrameInFlight,
    /// The document reads its layout as a frame in flight left it.
    ReadsLayoutAsItFlew,
    /// Layout work is pending in the render state: boxes to lay out, or a layout tree to build.
    LayoutWork,
    /// Elements have style or SVG presentation attributes that are not synchronized yet.
    DirtyStyleAttributes,
    /// The style engine holds style input that no style update has taken in yet.
    StyleTransaction,
    MediaRuleEvaluation,
    AnimatedStyleUpdate,
    /// Size containers have to be evaluated again after the last layout.
    SizeContainerEvaluation,
    TopLayerMembershipChange,
    ScrollContainerResnap,
    /// CSS transitions may observe the style changes that a read leaves pending.
    TransitionsMayObserveStyleChanges,
    /// The root element is a style query container, so pending style may decide other styles.
    RootIsStyleQueryContainer,
    /// Scroll state queries make style depend on the scroll state that layout leaves.
    ScrollStateQueryContainers,
    /// A size container may decide a style, so style moves with the layout of the container.
    StylesDecidedBySizeContainers,
    /// A document up the container chain has a concern of its own that stops a read in a document it embeds.
    EmbeddingDocument,
    /// The viewport snaps, so a layout update may scroll it to where a snap area moved.
    ViewportSnaps,
    /// The next style update builds the rows of a list box again.
    ListBoxUpdate,
}

/// The ways a geometry read can answer without running the pending work.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GeometryReadPath {
    /// Nothing is pending, so the committed layout is up to date.
    TakeUpToDateLayout = 1 << 0,
    /// Layout is up to date, and the pending style input cannot move it. The read leaves the style pending.
    DeferPendingStyle = 1 << 1,
    /// Layout work is pending, and layout proves that it cannot move what the read asks for. The read brings the style
    /// up to date and leaves the layout pending.
    LeavePendingLayout = 1 << 2,
    /// Not a read path of its own: the document embeds, directly or not, the document that is read.
    EmbedReadDocument = 1 << 3,
}

const EVERY_READ_PATH: u8 = GeometryReadPath::TakeUpToDateLayout as u8
    | GeometryReadPath::DeferPendingStyle as u8
    | GeometryReadPath::LeavePendingLayout as u8;
const EVERY_PATH: u8 = EVERY_READ_PATH | GeometryReadPath::EmbedReadDocument as u8;

impl GeometryReadConcern {
    /// The paths on which a geometry read has to stop for the concern and take the usual path, which runs the pending
    /// work.
    // NB: The match has no wildcard on purpose. A new concern does not compile until it has an answer here, and the safe
    //     answer is every path.
    const fn stopped_paths(self) -> u8 {
        match self {
            Self::FirstStyleUpdate
            | Self::FlownStyleUpdate
            | Self::NoLayoutNodeArena
            | Self::FrameInFlight
            | Self::SizeContainerEvaluation
            | Self::TopLayerMembershipChange
            | Self::EmbeddingDocument => EVERY_PATH,
            // NB: The layout as it flew is the up-to-date layout for such a document. No read may go by the marks of
            //     pending layout work while it reads that layout.
            Self::ReadsLayoutAsItFlew => GeometryReadPath::LeavePendingLayout as u8,
            Self::LayoutWork => EVERY_PATH & !(GeometryReadPath::LeavePendingLayout as u8),
            // NB: One path defers the pending style where it cannot move layout, and the other updates the style.
            Self::DirtyStyleAttributes | Self::StyleTransaction => {
                EVERY_PATH & !(GeometryReadPath::DeferPendingStyle as u8 | GeometryReadPath::LeavePendingLayout as u8)
            }
            // NB: The style update that this path runs takes these in.
            Self::MediaRuleEvaluation | Self::AnimatedStyleUpdate | Self::ListBoxUpdate => {
                EVERY_PATH & !(GeometryReadPath::LeavePendingLayout as u8)
            }
            // NB: A re-snap only scrolls the document it is pending in, so it does not stop the reads of embedded
            //     documents.
            Self::ScrollContainerResnap => EVERY_READ_PATH,
            Self::TransitionsMayObserveStyleChanges | Self::RootIsStyleQueryContainer => {
                GeometryReadPath::DeferPendingStyle as u8
            }
            Self::ScrollStateQueryContainers | Self::StylesDecidedBySizeContainers => {
                GeometryReadPath::LeavePendingLayout as u8
            }
            // NB: Each layout update re-snaps the viewport after its commit, and script can see where that leaves the
            //     scroll offset, whatever it reads. Layout proves nothing about the snap areas.
            Self::ViewportSnaps => GeometryReadPath::LeavePendingLayout as u8,
        }
    }
}

/// The concerns of a geometry read, and the paths they stop.
#[derive(Clone, Copy, Debug, Default)]
struct GeometryReadConcerns {
    concerns: u32,
    stopped_paths: u8,
}

impl GeometryReadConcerns {
    fn note(&mut self, holds: bool, concern: GeometryReadConcern) {
        if holds {
            self.concerns |= 1 << concern as u32;
            self.stopped_paths |= concern.stopped_paths();
        }
    }

    fn is_empty(self) -> bool {
        self.concerns == 0
    }

    fn contains(self, concern: GeometryReadConcern) -> bool {
        self.concerns & (1 << concern as u32) != 0
    }

    fn are_only(self, concern: GeometryReadConcern) -> bool {
        self.concerns == 1 << concern as u32
    }

    fn stop_read(self, path: GeometryReadPath) -> bool {
        self.stopped_paths & path as u8 != 0
    }

    fn stop_every_read(self) -> bool {
        self.stopped_paths & EVERY_READ_PATH == EVERY_READ_PATH
    }
}

/// Whether style input of `document` is pending that no style update has taken in yet.
fn has_pending_style_transaction(
    state: &DocumentLayoutState,
    work: &DocumentPendingWork,
    host: &DocumentHost,
    read: &BegunRead,
) -> bool {
    work.has_recorded_style_input || state.has_flown_style_update || style_engine_has_pending_transaction(host, read)
}

/// The work `document` has pending, without that of the documents that embed it.
fn pending_work_concerns(document: NodeRef, work: &DocumentPendingWork) -> GeometryReadConcerns {
    use GeometryReadConcern as Concern;
    let (host, read) = begin_layout_read(document);
    let state = layout_state(document);
    let mut concerns = GeometryReadConcerns::default();
    concerns.note(!work.has_completed_style_update, Concern::FirstStyleUpdate);
    concerns.note(state.reads_layout_as_it_flew, Concern::ReadsLayoutAsItFlew);
    // OPTIMIZATION: Once layout is stale, only the cases the host knows about need distinct concerns.
    //               All other reasons the render state could give us count as layout work.
    if state.has_flown_style_update {
        concerns.note(true, Concern::FlownStyleUpdate);
    } else if !layout_is_up_to_date_in(document, &state) {
        concerns.note(
            true,
            if !state.has_layout_node_arena {
                Concern::NoLayoutNodeArena
            } else if host.layout_waits_for_no_frame().is_none() {
                Concern::FrameInFlight
            } else {
                Concern::LayoutWork
            },
        );
    }
    concerns.note(work.has_dirty_style_attributes, Concern::DirtyStyleAttributes);
    concerns.note(
        has_pending_style_transaction(&state, work, host, read),
        Concern::StyleTransaction,
    );
    concerns.note(work.needs_media_rule_evaluation, Concern::MediaRuleEvaluation);
    concerns.note(work.needs_animated_style_update, Concern::AnimatedStyleUpdate);
    concerns.note(has_pending_list_box_updates(host), Concern::ListBoxUpdate);
    concerns.note(
        has_size_containers_needing_evaluation_after_layout(host, read),
        Concern::SizeContainerEvaluation,
    );
    concerns.note(state.has_pending_top_layer_changes, Concern::TopLayerMembershipChange);
    // NB: A re-snap is scheduled after every layout change, but only one with snap areas to re-snap can move a scroll
    //     offset.
    concerns.note(
        work.needs_scroll_container_resnap && work.may_have_scroll_snap_areas,
        Concern::ScrollContainerResnap,
    );
    concerns
}

/// Everything that may stop a geometry read of `document` from answering without the pending work.
fn geometry_read_concerns(main_thread: &MainThread<'_>, document: NodeRef) -> GeometryReadConcerns {
    let work = pending_work(document);
    let mut concerns = pending_work_concerns(document, &work);
    // OPTIMIZATION: Where the concerns so far stop every path already, the rest adds nothing.
    if concerns.stop_every_read() {
        return concerns;
    }

    let mut embedded_document = document;
    while let Some(embedding_document) = node_navigable(embedded_document)
        .and_then(|navigable| navigable.container())
        .map(NodeRef::document)
        .filter(|&embedding_document| embedding_document != embedded_document)
    {
        if pending_work_concerns(embedding_document, &pending_work(embedding_document))
            .stop_read(GeometryReadPath::EmbedReadDocument)
        {
            concerns.note(true, GeometryReadConcern::EmbeddingDocument);
            break;
        }
        embedded_document = embedding_document;
    }

    // OPTIMIZATION: With nothing pending, every read takes the up-to-date layout. The concerns below only stop a read
    //               that leaves something pending, so a read that is this common does not pay for them.
    if concerns.is_empty() || concerns.stop_every_read() {
        return concerns;
    }

    // The features of the document that make it unsafe to leave work pending.
    let (host, read) = begin_layout_read(document);
    let document_element = document_element(document);
    concerns.note(
        work.css_transitions_may_observe_style_changes,
        GeometryReadConcern::TransitionsMayObserveStyleChanges,
    );
    concerns.note(
        document_element.is_some_and(|element| {
            element
                .element_core()
                .is_some_and(|core| core.style_flags() & ELEMENT_STYLE_IS_STYLE_QUERY_CONTAINER != 0)
        }),
        GeometryReadConcern::RootIsStyleQueryContainer,
    );
    concerns.note(
        document.document_core().has_scroll_state_query_containers(),
        GeometryReadConcern::ScrollStateQueryContainers,
    );
    concerns.note(
        may_have_styles_decided_by_size_containers(host, read),
        GeometryReadConcern::StylesDecidedBySizeContainers,
    );
    // NB: The viewport takes its snap type from the style of the document element.
    let viewport_snaps = work.may_have_scroll_snap_areas
        && document_element
            .and_then(|element| as_element(main_thread, element).installed_style())
            .is_some_and(|style| {
                style.computed_values().misc_interaction().scroll_snap_strictness != scroll_snap_strictness::NONE
            });
    concerns.note(viewport_snaps, GeometryReadConcern::ViewportSnaps);
    concerns
}

/// Whether a geometry read with `concerns` finds layout up to date, with only style input pending that cannot move
/// layout. The read then leaves that input to the next style update.
fn settle_geometry_read_by_deferring_pending_style(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    concerns: GeometryReadConcerns,
) -> bool {
    if concerns.stop_read(GeometryReadPath::DeferPendingStyle) {
        return false;
    }
    layout_step(
        main_thread,
        document,
        DocumentLayoutStep::SynchronizeDirtyStyleAttributes,
    );
    // NB: Asking gives the nodes waiting to arrive their identities, whose layout tree update marks can make the layout
    //     stale that was up to date above. An element that holds a mark no build answers, as a child of a shadow host
    //     outside the flat tree does, did not pass the mark of a new child on when the child connected.
    if layout_step(
        main_thread,
        document,
        DocumentLayoutStep::PendingStyleMayAffectLayoutGeometry,
    ) || !layout_is_up_to_date(document)
    {
        return false;
    }
    // A later inline transition declaration still needs the pending style as its before-change style, even though this
    // geometry read can reuse the current layout.
    let (host, read) = begin_layout_read(document);
    if has_pending_style_transaction(&layout_state(document), &pending_work(document), host, read) {
        layout_step(
            main_thread,
            document,
            DocumentLayoutStep::DeferPendingStyleForGeometryRead,
        );
    }
    true
}

/// How layout stands for a read of the geometry of an element, once layout_for_geometry_read() brought the style up to
/// date where the read needs it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LayoutForGeometryRead {
    /// The committed layout is up to date, or only style is pending that cannot move it.
    UpToDate,
    /// Layout work is pending that the read may leave to the next rendering update, if layout proves that the work
    /// cannot move the answer.
    Pending,
    /// The read has to take the usual path, which runs the pending work.
    NeedsUpdate,
    /// The read updated the style, and has to run the rest of a layout update whatever is pending.
    NeedsUpdateAfterStyleUpdate,
}

/// Has the layout of `document` find the position options that fit where a scroll put their anchors.
fn relayout_position_options_after_scroll(document: NodeRef) {
    if let Some(host) = layout_node_arena_host(document, false) {
        layout_changes::relayout_position_options_after_scroll(host);
    }
}

/// Catches up with the animations whose style a throttled update skipped that `node` and its subtree show.
fn flush_throttled_animation_style_update_for_node(_: &mut MainThread<'_>, document: NodeRef, node: NodeRef) {
    // SAFETY: The document and the node are live.
    unsafe { web_dom_document_flush_throttled_animation_style_update_for_node(document, node) };
}

fn layout_for_geometry_read(main_thread: &mut MainThread<'_>, element: NodeRef) -> LayoutForGeometryRead {
    use DocumentLayoutStep as Step;
    let document = element.document();
    layout_step(main_thread, document, Step::ObserveIntersectionsInLayoutInFlight);
    // NB: The first steps are those of update_layout_if_needed_for_node(), which a read that stops here does not call.
    if !element.is_connected() {
        return LayoutForGeometryRead::UpToDate;
    }
    layout_step(main_thread, document, Step::NoteStyleReadBetweenRenderingUpdates);
    flush_throttled_animation_style_update_for_node(main_thread, document, element);
    relayout_position_options_after_scroll(document);
    let concerns = geometry_read_concerns(main_thread, document);
    if !concerns.stop_read(GeometryReadPath::TakeUpToDateLayout)
        || settle_geometry_read_by_deferring_pending_style(main_thread, document, concerns)
    {
        return LayoutForGeometryRead::UpToDate;
    }
    if concerns.stop_read(GeometryReadPath::LeavePendingLayout) {
        return LayoutForGeometryRead::NeedsUpdate;
    }

    // OPTIMIZATION: A text edit can leave only layout pending. If updating style would do nothing,
    //               we can use the concerns we just collected instead of walking the embedding chain again.
    if concerns.are_only(GeometryReadConcern::LayoutWork)
        && !pending_work(document).has_list_items_pending_renumber
        && layout_step(main_thread, document, Step::CanKeepStyleForGeometryRead)
    {
        return LayoutForGeometryRead::Pending;
    }

    // NB: The pending style may move layout or not. The style update tells which.
    layout_step(main_thread, document, Step::UpdateStyle);
    layout_step(main_thread, document, Step::ProcessPendingListItemRenumbers);
    let concerns = geometry_read_concerns(main_thread, document);
    // NB: A style update that leaves no layout work can still change what a layout update does after it, such as a
    //     transform that changes the scrollable overflow and so the range of the scroll offset. Only pending layout
    //     work that layout proves things about may stay pending.
    if concerns.stop_read(GeometryReadPath::LeavePendingLayout)
        || concerns.contains(GeometryReadConcern::StyleTransaction)
        || !concerns.contains(GeometryReadConcern::LayoutWork)
    {
        return LayoutForGeometryRead::NeedsUpdateAfterStyleUpdate;
    }
    LayoutForGeometryRead::Pending
}

/// The style nodes of two chains of elements, from an element itself up.
#[derive(Default)]
struct ElementsBoxIsLaidOutIn {
    /// The element and those it inherits its style through.
    inherited_from: SmallVec<[u32; 32]>,
    /// Those of them that generate boxes, which the box of the element is laid out in.
    laid_out_in: SmallVec<[u32; 32]>,
}

/// The elements the box of `element` is laid out in, or none where one of them has no style yet or displays nothing.
fn elements_box_is_laid_out_in(main_thread: &MainThread<'_>, element: NodeRef) -> Option<ElementsBoxIsLaidOutIn> {
    let mut elements = ElementsBoxIsLaidOutIn::default();
    let mut chain_node = Some(element);
    while let Some(node) = chain_node {
        chain_node = flat_tree_parent(node);
        if !node.is_element() {
            continue;
        }
        let style_node = node.style_node_id()?.raw();
        let display = as_element(main_thread, node)
            .installed_style()?
            .computed_values()
            .display();
        elements.inherited_from.push(style_node);
        if display.is_none() {
            return None;
        }
        if !display.is_contents() {
            elements.laid_out_in.push(style_node);
        }
    }
    Some(elements)
}

/// Whether layout work is pending that a read of the geometry of `element` may leave to the next rendering update, if
/// the committed layout answers it. Otherwise layout is brought up to date for the read, as
/// update_layout_if_needed_for_node() does for `reason`.
fn geometry_read_may_leave_layout_pending(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    reason: UpdateLayoutReason,
) -> bool {
    let document = element.document();
    match layout_for_geometry_read(main_thread, element) {
        LayoutForGeometryRead::Pending => return true,
        LayoutForGeometryRead::UpToDate => {
            lay_out_skipped_contents_for_read(main_thread, document, [element], reason);
        }
        LayoutForGeometryRead::NeedsUpdateAfterStyleUpdate => {
            // NB: The style is up to date now, so update_layout_if_needed_for_node() may find nothing pending.
            update_layout_sampling(main_thread, document, reason, ThrottledAnimationSamplingScope::Element);
            lay_out_skipped_contents_for_read(main_thread, document, [element], reason);
        }
        LayoutForGeometryRead::NeedsUpdate => update_layout_if_needed_for_node(main_thread, element, reason),
    }
    false
}

/// The slot of the box that the committed layout left for `element`, with the elements it is laid out in, for a read
/// that geometry_read_may_leave_layout_pending() lets leave layout pending. It makes no layout node, so a read leaves
/// the layout nodes as they were.
fn committed_box_of_element(
    main_thread: &MainThread<'_>,
    element: NodeRef,
) -> Option<(NodeSlotId, ElementsBoxIsLaidOutIn)> {
    let document = element.document();
    // NB: The layout is not up to date, so this is the box as the committed layout left it. The proof that the caller
    //     asks for checks that it is still the box of the element.
    let elements = elements_box_is_laid_out_in(main_thread, element)?;
    if pending_tree_build_may_reconcile_stale_list_above(document, &elements.inherited_from) {
        return None;
    }
    let host = layout_node_arena_host(document, false)?;
    let slot = layout_node(main_thread, host, element)?;
    let answers = render_state_has_paintable_row(host, slot)
        // NB: A layout round forgets the changes in skipped contents, which it does not lay out.
        && !crate::layout::awaits_layout_in_skipped_contents(
            host,
            host.begun_read_of_script_call(forced_read()),
            slot,
        );
    answers.then_some((slot, elements))
}

/// Whether a pending layout tree build may mark a list whose item counters are stale, in a way that reaches the boxes of
/// the elements `inherited_from` names, innermost first.
fn pending_tree_build_may_reconcile_stale_list_above(document: NodeRef, inherited_from: &[u32]) -> bool {
    // SAFETY: The document is live, and the style nodes are readable for the call.
    unsafe {
        web_dom_document_pending_tree_build_may_reconcile_stale_list_above(
            document,
            inherited_from.as_ptr(),
            inherited_from.len(),
        )
    }
}

/// The box of an element whose committed size answered a read while layout work was pending.
pub(crate) struct CommittedSizeRead {
    /// The style nodes of the element and of those it inherits its style through.
    inherited_from: SmallVec<[u32; 32]>,
    slot: NodeSlotId,
    /// The sizes of the box that hold whatever the pending layout does.
    sizes: SizeHeld,
    viewport: CssPixelRect,
    /// The host's [`DocumentHost::state_writes`] as of the answer.
    state_writes: u64,
}

/// The box of `element` and those of its sizes that hold whatever the pending layout does, if any.
fn committed_size_of_element(
    main_thread: &MainThread<'_>,
    element: NodeRef,
    viewport: CssPixelRect,
) -> Option<CommittedSizeRead> {
    let (slot, elements) = committed_box_of_element(main_thread, element)?;
    let (host, read) = begin_layout_read(element.document());
    let sizes = committed_box_sizes_that_hold(
        host,
        read,
        slot,
        &elements.laid_out_in,
        &elements.inherited_from,
        viewport,
    );
    (sizes != SizeHeld::NONE).then(|| CommittedSizeRead {
        inherited_from: elements.inherited_from,
        slot,
        sizes,
        viewport,
        state_writes: host.state_writes(),
    })
}

/// The slot of the box of `element`, where the committed layout answers a read of its size for `reason`. Otherwise none,
/// with layout brought up to date for the read.
// OPTIMIZATION: Layout says which sizes of a box follow from its style and its layout input alone, and which boxes have
//               a change pending. Where the size of the box of an element holds whatever the pending layout does, the
//               committed layout answers a read of the size, and the pending layout waits for the next rendering
//               update.
pub(super) fn box_whose_committed_size_answers_read(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    reason: UpdateLayoutReason,
) -> Option<NodeSlotId> {
    let size_read = match reason {
        UpdateLayoutReason::ElementClientHeight | UpdateLayoutReason::HTMLElementOffsetHeight => {
            SizeHeld::INLINE.with(SizeHeld::BLOCK)
        }
        UpdateLayoutReason::ElementClientWidth | UpdateLayoutReason::HTMLElementOffsetWidth => SizeHeld::INLINE,
        _ => unreachable!("only a read of a size asks for the box whose size answers it"),
    };
    if !geometry_read_may_leave_layout_pending(main_thread, element, reason) {
        return None;
    }
    let document = element.document();
    let viewport = viewport_rect(document);
    let host = host_of(document);
    let mut last_read = host.committed_size_read().borrow_mut();
    // OPTIMIZATION: Script tends to read the width and the height of an element one after the other. The last answer
    //               stands until something it follows from is written. No style input is pending here, so whatever
    //               changed in the DOM has reached the render state, and counts as a write of it. The lists with stale
    //               item counters are the document's own, so they are checked again.
    let last_answer_stands = last_read.as_ref().is_some_and(|last| {
        last.state_writes == host.state_writes()
            && last.viewport == viewport
            && element.style_node_id().map(|node| node.raw()) == last.inherited_from.first().copied()
            && !pending_tree_build_may_reconcile_stale_list_above(document, &last.inherited_from)
    });
    if !last_answer_stands {
        *last_read = committed_size_of_element(main_thread, element, viewport);
    } else if cfg!(debug_assertions) {
        let proven = committed_size_of_element(main_thread, element, viewport);
        assert!(
            proven
                .zip(last_read.as_ref())
                .is_some_and(|(proven, last)| proven.slot == last.slot && proven.sizes == last.sizes),
            "a write that the host did not count changed the committed size of a box"
        );
    }
    let slot = last_read
        .as_ref()
        .filter(|last| last.sizes.holds(size_read))
        .map(|last| last.slot);
    drop(last_read);
    if slot.is_none() {
        update_layout_if_needed_for_node(main_thread, element, reason);
    }
    slot
}

/// The slot of the box of `element`, where the committed layout answers a read of its client rects, and the scroll offset
/// of the viewport that its committed rect is to be moved back by. Otherwise none, with layout brought up to date for the
/// read.
// OPTIMIZATION: Layout also says which boxes keep their place whatever changes after them or inside them. The committed
//               layout answers a read of the client rects of an element where its border box holds with its place, the
//               viewport keeps its scroll offset, and no other box transforms or scrolls it.
pub(super) fn box_whose_committed_rect_answers_read(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
) -> Option<(NodeSlotId, CssPixelPoint)> {
    let reason = UpdateLayoutReason::ElementGetClientRects;
    if !geometry_read_may_leave_layout_pending(main_thread, element, reason) {
        return None;
    }
    let Some((slot, elements)) = committed_box_of_element(main_thread, element) else {
        update_layout_if_needed_for_node(main_thread, element, reason);
        return None;
    };
    let document = element.document();
    let (host, read) = begin_layout_read(document);
    let viewport = viewport_rect(document);
    let viewport_scroll_offset = CssPixelPoint::new(viewport.x, viewport.y);
    match committed_box_rect_holds(
        host,
        read,
        slot,
        &elements.laid_out_in,
        &elements.inherited_from,
        viewport,
    ) {
        CommittedRect::HoldsInViewport => return Some((slot, CssPixelPoint::default())),
        CommittedRect::HoldsInScrolledDocument => {
            // NB: The committed rect is the place of the box in the document. A scrolled viewport shows it moved by the
            //     offset, which the usual mapping snaps to device pixels. So the offset has to be a whole number of
            //     those.
            let device_pixels_per_css_pixel = viewport_and_page_facts(document).device_pixels_per_css_pixel;
            let offset_in_device_pixels = viewport_scroll_offset.y.to_double() * device_pixels_per_css_pixel;
            if offset_in_device_pixels == offset_in_device_pixels.floor() {
                return Some((slot, viewport_scroll_offset));
            }
        }
        CommittedRect::DoesNotHold => {}
    }
    update_layout_if_needed_for_node(main_thread, element, reason);
    None
}

/// Updates the layout of the document of `node`, where `node` is connected and the read for `reason` needs it, and
/// catches up with the animations whose style a throttled update skipped that `node` and its subtree show.
///
/// Can allocate and run layout. Runs no script, and leaves the tree as it is.
pub(crate) fn update_layout_if_needed_for_node(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    reason: UpdateLayoutReason,
) {
    if !node.is_connected() {
        return;
    }
    bring_layout_up_to_date_for_node(main_thread, node, reason);
    if reason.reads_layout_of_skipped_contents() {
        lay_out_skipped_contents_for_read(main_thread, node.document(), [node], reason);
    }
}

fn bring_layout_up_to_date_for_node(main_thread: &mut MainThread<'_>, node: NodeRef, reason: UpdateLayoutReason) {
    use DocumentLayoutStep as Step;
    let document = node.document();
    layout_step(main_thread, document, Step::ObserveIntersectionsInLayoutInFlight);

    // NB: Whether the read finds style or layout pending is asked behind the style update that flew, which lands
    //     for the read.
    layout_step(main_thread, document, Step::DrainFlownStyleUpdate);

    if reason != UpdateLayoutReason::HTMLEventLoopRenderingUpdate {
        layout_step(main_thread, document, Step::NoteStyleReadBetweenRenderingUpdates);
        flush_throttled_animation_style_update_for_node(main_thread, document, node);
    }

    // Nothing is waiting anywhere, so committed layout already answers the read and the pipeline
    // would find no work to do. A geometry read also seals the before-change style that a later CSS
    // transition starts from, but with no style input pending there is nothing left to seal, so a
    // document that declares transitions does not have to give up its clean reads over it either.
    if reason.reads_layout_geometry() {
        relayout_position_options_after_scroll(document);
        let concerns = geometry_read_concerns(main_thread, document);
        if !concerns.stop_read(GeometryReadPath::TakeUpToDateLayout)
            || settle_geometry_read_by_deferring_pending_style(main_thread, document, concerns)
        {
            return;
        }
    }

    update_layout_sampling(main_thread, document, reason, ThrottledAnimationSamplingScope::Element);
}

/// https://drafts.csswg.org/css-contain-2/#skips-its-contents
/// Lays out the contents around the boxes of `nodes`, nodes of `document`, that an element skips, where those boxes
/// have no layout that is up to date because of that, so that the read for `reason` finds their layout. Layout is up to
/// date otherwise.
pub(crate) fn lay_out_skipped_contents_for_read(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    nodes: impl IntoIterator<Item = NodeRef>,
    reason: UpdateLayoutReason,
) {
    let Some(host) = layout_node_arena_host(document, false) else {
        return;
    };
    if host.known_arena_facts().is_some_and(|facts| !facts.may_skip_contents) {
        return;
    }
    let slots: Vec<NodeSlotId> = {
        let (host, read) = begin_layout_read(document);
        nodes
            .into_iter()
            .filter_map(|node| {
                // NB: The contents of a display: contents element are laid out with those of the box it is in.
                core::iter::successors(Some(node), |&node| {
                    (!node.is_element()
                        || as_element(main_thread, node)
                            .installed_style()
                            .is_some_and(|style| style.computed_values().display().is_contents()))
                    .then(|| flat_tree_parent_element(node))
                    .flatten()
                })
                .find_map(|node| layout_node(main_thread, host, node))
            })
            .filter(|&slot| crate::layout::awaits_layout_in_skipped_contents(host, read, slot))
            .collect()
    };
    if slots.is_empty() {
        return;
    }
    for slot in slots {
        crate::layout::layout_changes::lay_out_skipped_contents_around(host, slot);
    }
    update_layout_sampling(main_thread, document, reason, ThrottledAnimationSamplingScope::Element);
    crate::layout::layout_changes::stop_laying_out_skipped_contents(host);
}

/// https://drafts.csswg.org/css-contain-2/#skips-its-contents
/// Has the next layout of `document` discard what scripts had laid out in skipped contents, which must not show.
fn discard_layout_of_skipped_contents(document: NodeRef) {
    if let Some(host) = layout_node_arena_host(document, false) {
        crate::layout::layout_changes::discard_layout_of_skipped_contents(host);
    }
}

/// See [`discard_layout_of_skipped_contents`], for a rendering update that does not begin with [`update_layout`].
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_discard_layout_of_skipped_contents(document: EntryNode<'_>) {
    let (_, document) = document.enter();
    discard_layout_of_skipped_contents(document);
}

/// Whether a layout update samples the throttled animations of the whole document, or its caller has sampled those that
/// the element it reads shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ThrottledAnimationSamplingScope {
    Document,
    Element,
}

/// Brings the whole layout of `document` up to date.
///
/// Can allocate. Runs no script, and leaves the tree as it is.
pub(crate) fn update_layout(main_thread: &mut MainThread<'_>, document: NodeRef, reason: UpdateLayoutReason) {
    update_layout_sampling(main_thread, document, reason, ThrottledAnimationSamplingScope::Document);
}

fn update_layout_sampling(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    reason: UpdateLayoutReason,
    animation_sampling_scope: ThrottledAnimationSamplingScope,
) {
    // NB: While the document reads as the layout that flew left it, its layout is up to date as of that frame, and the
    //     writes made since are set aside behind the ones made meanwhile. A style update now would submit the style
    //     inputs recorded since ahead of the writes they go with, such as an inline style's declarations, and settle
    //     the elements over what those writes replace. What was written since is the next layout update's.
    if layout_state(document).reads_layout_as_it_flew {
        return;
    }

    if reason.shows_layout() {
        discard_layout_of_skipped_contents(document);
    }

    layout_step(
        main_thread,
        document,
        DocumentLayoutStep::ObserveIntersectionsInLayoutInFlight,
    );
    layout_step(main_thread, document, DocumentLayoutStep::DrainFlownStyleUpdate);

    // An image box that owns its image's provider is handed it once the layout update that built the box is over, and
    // the update lays it out without an image. If the image was already there, the box lays out again with it before
    // the read goes on. Likewise, a web face a layout reached is requested once the update is over, and the update
    // runs again in case the face is already there. Only an update that builds another such box or reaches a face no
    // update reached before can leave one behind again, so this settles.
    let update_style_and_layout = |main_thread: &mut MainThread<'_>| {
        update_style_and_layout_once(main_thread, document, reason, animation_sampling_scope);
        while layout_step(main_thread, document, DocumentLayoutStep::TakeOwedImageOrFontFace) {
            update_style_and_layout_once(main_thread, document, reason, animation_sampling_scope);
        }
    };

    update_style_and_layout(main_thread);

    // AD-HOC: A scroll-state() query against a container that has not been snapshotted yet reads no state. Like other
    //         engines, take such a container's first snapshot as soon as its layout is known, so that the style it
    //         decides is right before the next rendering update. Later changes of its state wait for that update. A
    //         document no such query asked about has nothing to snapshot, which is known without asking for layout.
    while document.document_core().has_scroll_state_query_containers()
        && layout_is_up_to_date(document)
        && snapshot_post_layout_state(main_thread, document, begin_layout_read(document).1, true)
    {
        update_style_and_layout(main_thread);
    }
}

fn update_style_and_layout_once(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    reason: UpdateLayoutReason,
    animation_sampling_scope: ThrottledAnimationSamplingScope,
) {
    use DocumentLayoutStep as Step;
    if !is_active(document) {
        return;
    }

    // Internal layout dependencies do not observe compositor animation values.
    if reason != UpdateLayoutReason::HTMLEventLoopRenderingUpdate
        && reason != UpdateLayoutReason::ChildDocumentStyleUpdate
        && animation_sampling_scope == ThrottledAnimationSamplingScope::Document
    {
        layout_step(main_thread, document, Step::FlushThrottledAnimationStyleUpdate);
    }

    // The stabilization epoch defers microtask checkpoints. It ends after the re-snap below, so that a checkpoint that
    // a re-snap's scroll reaches doesn't run script while the update is still going, which could leave its caller
    // reading layout that the script made stale.
    layout_step(main_thread, document, Step::BeginStyleStabilizationEpoch);

    let host = layout_node_arena_host(document, true).expect("the document makes its layout arena");

    // Keep shared style records alive across both style and layout, so temporary views
    // during layout tree construction and layout do not need individual record pins.
    style_engine_begin_style_record_view_epoch(host);

    run_layout_update(
        &main_thread.with_host(host),
        host,
        begin_layout_read(document).1,
        &FfiLayoutUpdateInputs {
            reason_is_inspect_devtools_layout_data: reason == UpdateLayoutReason::InspectDevToolsLayoutData,
            is_template_contents_document: document.document_core().created_for_appropriate_template_contents(),
        },
    );
    // A pass that reached a web face still waiting on its load cannot start the fetch itself: the fetch, the
    // font-display timer and the load-event delayer are all document state. It leaves the face's number behind instead,
    // and the request happens here, once the pass has ended and in the same rendering update. A face that resolves as it
    // is requested, as a local() one does, changes the fonts the pass picked.
    layout_step(main_thread, document, Step::RequestWantedFontFaces);

    layout_step(main_thread, document, Step::HandSvgRootNaturalSizeToContainer);

    style_engine_end_style_record_view_epoch(host);
    if pending_work(document).needs_scroll_container_resnap && is_active(document) {
        layout_step(main_thread, document, Step::ReSnapScrollContainers);
    }
    layout_step(main_thread, document, Step::FlushPendingDomMutations);
    layout_step(main_thread, document, Step::EndStyleStabilizationEpoch);
}

/// Brings the layout of `document` up to date for a read of its font face set, unless a layout update that is running
/// is to be left to it where `skip_if_running`.
pub fn update_layout_for_fonts(cx: impl OnMainThread, document: &NodeCell, skip_if_running: bool) {
    let (mut main_thread, document) = main_thread_and_node(cx, document);
    if !skip_if_running || !is_running_update_layout(document) {
        update_layout(&mut main_thread, document, UpdateLayoutReason::FontFaceSetReady);
    }
}

/// Lays out the containers of the navigable of `document`, which give its viewport its size.
pub fn update_layout_that_sizes_viewport(cx: impl OnMainThread, document: &NodeCell) {
    let (mut main_thread, document) = main_thread_and_node(cx, document);
    update_layout_that_sizes_viewport_of(&mut main_thread, document);
}

pub(crate) fn update_layout_that_sizes_viewport_of(main_thread: &mut MainThread<'_>, document: NodeRef) {
    with_rooted_nodes(main_thread, |main_thread, containers| {
        let mut navigable = node_navigable(document);
        while let Some(container) = navigable.and_then(|navigable| navigable.container()) {
            containers.push(container);
            navigable = node_navigable(container);
        }
        for index in (0..containers.len()).rev() {
            let container = containers.get(index);
            // NB: A layout update that is running sizes the viewport itself before it is over.
            if !is_running_update_layout(container.document()) {
                update_layout_if_needed_for_node(main_thread, container, UpdateLayoutReason::ViewportSize);
            }
        }
    });
}

/// Lays out what a read of the scroll offset of the viewport of `document` depends on.
pub fn update_layout_for_viewport_scroll_offset(cx: impl OnMainThread, document: &NodeCell) {
    let (mut main_thread, document) = main_thread_and_node(cx, document);
    update_layout_for_viewport_scroll_offset_of(&mut main_thread, document);
}

pub(crate) fn update_layout_for_viewport_scroll_offset_of(main_thread: &mut MainThread<'_>, document: NodeRef) {
    // OPTIMIZATION: Layout only ever clamps the offset, so a viewport that is not scrolled stays so.
    let facts = viewport_and_page_facts(document);
    if (facts.viewport_x == 0 && facts.viewport_y == 0) || is_running_update_layout(document) {
        return;
    }
    update_layout_that_sizes_viewport_of(main_thread, document);
    update_layout(main_thread, document, UpdateLayoutReason::ViewportScrollOffset);
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_layout_is_up_to_date(document: EntryNode<'_>) -> bool {
    let (_, document) = document.enter();
    layout_is_up_to_date(document)
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_known_layout_staleness(document: EntryNode<'_>) -> KnownLayoutStaleness {
    let (_, document) = document.enter();
    known_layout_staleness(document)
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_update_layout(document: EntryNode<'_>, reason: UpdateLayoutReason) {
    let (mut main_thread, document) = document.enter();
    update_layout(&mut main_thread, document, reason);
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_update_layout_if_needed_for_node(node: EntryNode<'_>, reason: UpdateLayoutReason) {
    let (mut main_thread, node) = node.enter();
    update_layout_if_needed_for_node(&mut main_thread, node, reason);
}
