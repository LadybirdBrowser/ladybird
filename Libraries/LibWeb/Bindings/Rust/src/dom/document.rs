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

//! The members of Document that are implemented in Rust, https://dom.spec.whatwg.org/#interface-document

use core::ffi::c_void;
use core::ptr::NonNull;
use std::rc::Rc;

use ak::{Utf16FlyString, Utf16String, Utf16StringUnits};
use libfetch_rust::infrastructure::http::response::RedirectTaint;
use libhttp_rust::cache::parse_http_date;
use libhttp_rust::header_list::HeaderListView;
use libjs_rust::api::{
    EmbedderCell, EmbedderValue, Gc, MarkedVec, Trace, Value, Vm, date_from_time, hour_from_time, local_time,
    min_from_time, month_from_time, sec_from_time, year_from_time,
};
use liburl_rust::origin::{Host, Origin};
use liburl_rust::url::ExcludeFragment;
use liburl_rust::{FfiOrigin, FfiUrlHost, RustUrl, Url};
use libweb_rust::dom::bindings::{
    self as dom_bindings, AdoptNodeError, CollectionFilter, CreateCDATASectionError, CreateElementError,
    CreateProcessingInstructionError, DocumentBodyColor, DocumentParser, HookException, ImportNodeError, KeptObject,
    OnMainThreadByContract, SetBodyError,
};
use libweb_rust::dom::cssom_view;
use libweb_rust::dom::document::OriginList;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_class::node_classes;
use libweb_rust::dom::node_core::{
    DOCUMENT_OPEN_IFRAME_LOAD_IN_PROGRESS, DOCUMENT_OPEN_MUTE_IFRAME_LOAD, DocumentCell, DocumentLoadTimingInfo,
    DocumentLoadingFlag, DocumentUnloadTimingInfo,
};
use libweb_rust::dom::node_ref::NodeRef;
use libweb_rust::editing::exec_command::{self, ExecCommandError, QueryCommand};
use libweb_rust::html::browsing_context::BrowsingContextRef;
use libweb_rust::html::custom_element_registry::RawCustomElementRegistry;
use libweb_rust::html::environments::CrossOriginIsolationMode;
use libweb_rust::html::navigable::{SourceSnapshotParams, snapshot_source_snapshot_params};
use libweb_rust::web_animations::TimelineRecordRef;
use libwebcommon_rust::high_resolution_time::clocks::{coarsen_time, unsafe_shared_current_time};
use libwebcommon_rust::html::sandboxing_flag_set::SandboxingFlagSet;

use super::collection::new_collection;
use super::dom_implementation::DOMImplementation;
use super::fragment_directive::FragmentDirective;
use super::node::node_of;
pub(crate) use super::node::{
    append, child_element_count, first_element_child, get_element_by_id, last_element_child, prepend, replace_children,
};
use super::node_iterator::{NodeFilter, NodeIterator};
use super::tree_walker::TreeWalker;
use crate::animations::animation::AnyAnimation;
use crate::animations::animation_timeline::{AnyAnimationTimeline, timeline_object_of_record};
use crate::animations::document_or_shadow_root;
use crate::animations::document_timeline::DocumentTimeline;
use crate::bindings::callback::CallbackInterfaceObject;
use crate::bindings::conversions::{
    CppInterface, UsvString, to_dom_string, to_unsigned_short, window_proxy_in_realm, window_proxy_object,
};
use crate::bindings::cpp_cell::{CppCell, LentCppCell, WeakCppCell, cpp_class, vm_of_cell};
use crate::bindings::dom_node::{
    DomNode, check_validity, dom_exception, hook_exception, kept_collection, kept_object,
    validate_and_extract_exception, validity_exception,
};
use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, relevant_settings_object};
use crate::bindings::event_target::current_high_resolution_time_of_node_document;
use crate::bindings::global_object::{CppWindow, window_from_global_object};
use crate::bindings::interface::{Ref, cell_from_abi, cell_into_abi};
use crate::bindings::lent_string::LentUtf16FlyString;
use crate::bindings::services::web_bindings_relevant_settings_object_of_node_document;
use crate::bindings::world::StoredPromise;
use crate::bindings::world::{BrandedCallContext, on_main_thread};
use crate::bindings::{Exception, WebIdlResult};
use crate::css::font_computer::FontComputerRef;
use crate::css::font_face_set::FontFaceSet;
use crate::dom::custom_event::create_custom_event_for_create_event;
use crate::dom::event::{AnyEvent, Event};
use crate::dom::html_collection::HTMLCollection;
use crate::dom::node_list::NodeList;
use crate::dom::range::Range;
use crate::fetch::infrastructure::fetch_timing_info::CppFetchTimingInfo;
use crate::file_api::file::File;
use crate::html::before_unload_event::create_before_unload_event_for_create_event;
use crate::html::custom_element_registry::CustomElementRegistry;
use crate::html::dom_string_list::DOMStringList;
use crate::html::drag_event::DragEvent;
use crate::html::environments::create_a_new_javascript_realm;
use crate::html::exports::create_storage_event_for_create_event;
use crate::html::hash_change_event::create_hash_change_event_for_create_event;
use crate::html::history::History;
use crate::html::html_all_collection::HTMLAllCollection;
use crate::html::html_insertion::is_in_xml_document;
use crate::html::html_link_element::{LinkHeaderPhase, process_link_headers};
use crate::html::location::Location;
use crate::html::message_event::MessageEvent;
use crate::html::navigable::{CppBrowsingContext, CppNavigable, marked_navigables};
use crate::html::navigation_params::CppNavigationParams;
use crate::html::navigator::maximum_touch_points;
use crate::html::policy_container::CppPolicyContainer;
use crate::html::sanitizer::{ParseHTMLUnsafeOptions, SetHTMLOptions, SetHTMLUnsafeOptions};
use crate::html::sanitizer_configuration::{
    SanitizerConfiguration, SanitizerOptions, get_a_sanitizer_config_from_options,
};
use crate::html::storage::{Storage, StorageType};
use crate::html::visibility_state::VisibilityState;
use crate::html::window::{create_window, set_associated_document, window_open_steps};
use crate::navigation_timing::performance_navigation_timing::{
    NavigationTimingType, PerformanceNavigationTiming, create_the_navigation_timing_entry,
};
use crate::permissions_policy::permissions_policy::PolicyControlledFeature;
use crate::resource_timing::performance_resource_timing::{CacheState, ResponseBodyInfoAbi};
use crate::selection::selection::Selection;
use crate::trusted_types::trusted_html::TrustedHTMLOrDOMString;
use crate::trusted_types::trusted_html_parser_options::{
    SetHTMLUnsafeOptionsOrTrustedHTMLParserOptions, TrustedHTMLParserOptions,
};
use crate::trusted_types::trusted_type_policy::{
    DocumentType, TrustedTypeName, TrustedTypeOrString, get_trusted_type_compliant_input,
    get_trusted_type_compliant_string_for_script,
};
use crate::ui_events::composition_event::CompositionEvent;
use crate::ui_events::focus_event::FocusEvent;
use crate::ui_events::keyboard_event::create_keyboard_event_for_create_event;
use crate::ui_events::mouse_event::MouseEvent;
use crate::ui_events::text_event::TextEvent;
use crate::ui_events::touch_event::create_touch_event_for_create_event;
use crate::ui_events::ui_event::UIEvent;
use crate::x_path::x_path_expression::XPathExpression;
use crate::x_path::x_path_result::XPathResult;
use crate::x_path::{self, XPathNSResolver};

use crate::page::fullscreen;
use crate::page::page::CppPage;

unsafe extern "C" {
    fn web_dom_document_create_for_constructor(window: *mut c_void) -> *mut c_void;
    fn web_dom_document_create_for_parse_html(settings_object: *mut c_void) -> NonNull<NodeCell>;
    #[expect(improper_ctypes, reason = "C++ holds the configuration opaque, by pointer")]
    fn web_dom_document_parse_html_from_a_string(
        document: &NodeCell,
        html: usize,
        configuration: Option<Box<SanitizerConfiguration>>,
    );
    fn web_bindings_is_a_registrable_domain_suffix_of_or_is_equal_to(
        host_suffix_string: usize,
        original_host: *const FfiUrlHost,
    ) -> bool;
    fn web_bindings_document_page(document: *mut c_void) -> *mut c_void;
    fn web_bindings_document_run_the_printing_steps(document: *mut c_void);
    fn web_bindings_document_set_print_when_loaded(document: *mut c_void);
    fn web_html_document_allow_focus(document: *mut c_void) -> bool;
    fn web_bindings_document_window(document: *mut c_void) -> *mut c_void;
    fn web_bindings_document_is_allowed_to_use_feature(document: *mut c_void, feature: u8) -> bool;
    fn web_bindings_document_is_fully_active_descendant_of_a_top_level_traversable_with_user_attention(
        document: *mut c_void,
    ) -> bool;
    fn web_bindings_document_observe_visibility_state(
        document: *mut c_void,
        cell: *mut c_void,
        steps: unsafe extern "C" fn(*mut c_void, bool),
    ) -> *mut c_void;
    fn web_bindings_document_has_been_destroyed(document: *mut c_void) -> bool;
    fn web_bindings_document_policy_container(document: *mut c_void) -> *mut c_void;
    /// A new Document whose relevant global object is `window`.
    fn web_dom_document_create_in_window(window: *mut c_void, is_html_document: bool) -> *mut c_void;
    /// Sets the members of the Document that create_and_initialize() does not set itself.
    fn web_dom_document_initialize_from_navigation_params(document: *mut c_void, navigation_params: *mut c_void);
    fn web_extensions_document_was_created(document: *mut c_void, navigation_params: *mut c_void);
}

/// https://dom.spec.whatwg.org/#document
#[derive(Clone, Trace)]
pub(crate) struct CppDocument(CppCell);

impl From<DomNode<node_classes::Document>> for CppDocument {
    fn from(node: DomNode<node_classes::Document>) -> Self {
        // SAFETY: The node is a Document.
        unsafe { Self::from_raw(node.as_ptr()) }
    }
}

#[derive(Clone, Trace)]
pub(crate) struct WeakCppDocument(WeakCppCell);

impl WeakCppDocument {
    pub(crate) fn get(&self) -> Option<CppDocument> {
        self.0.get().map(CppDocument)
    }
}

fn storage_holder_cell(storage_type: StorageType) -> DocumentCell {
    match storage_type {
        StorageType::Local => DocumentCell::LocalStorageHolder,
        StorageType::Session => DocumentCell::SessionStorageHolder,
    }
}

/// The node document of the node.
pub(crate) fn document_of(vm: &Vm, node: &NodeCell) -> CppDocument {
    document_from(dom_bindings::node_document(on_main_thread(vm), node))
}

/// The document, a node that is one.
pub(crate) fn document_from(document: NodeRef) -> CppDocument {
    // SAFETY: The handle keeps the document alive, as the collector scans the stack.
    unsafe { CppDocument::from_raw(core::ptr::from_ref(document.cell()).cast_mut().cast()) }
}

impl CppDocument {
    pub(crate) fn from_lent(document: &LentCppCell<cpp_class::Document>) -> Self {
        Self(CppCell::from_lent(document))
    }

    /// # Safety
    ///
    /// `document` must be a live Document.
    pub(crate) unsafe fn from_raw(document: *mut c_void) -> Self {
        // SAFETY: The caller passes a live Document.
        Self(unsafe { CppCell::from_raw(document) })
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    pub(crate) fn as_cell(&self) -> &CppCell {
        &self.0
    }

    pub(crate) fn cell(&self) -> &NodeCell {
        // SAFETY: The cell is a live Document, which is a node.
        unsafe { &*self.0.as_ptr().cast::<NodeCell>() }
    }

    pub(crate) fn font_computer(&self) -> FontComputerRef {
        // SAFETY: The Document is live.
        unsafe { font_computer(self.0.as_ptr()) }
    }

    pub(crate) fn node(&self) -> DomNode {
        // SAFETY: The Document is live.
        unsafe { DomNode::from_ptr(self.0.as_ptr()) }.expect("a CppDocument holds a Document")
    }

    pub(crate) fn downgrade(&self, vm: &Vm) -> WeakCppDocument {
        WeakCppDocument(WeakCppCell::new(vm, &self.0))
    }

    /// The Window of the document, if it has one.
    pub(crate) fn window(&self) -> Option<CppWindow> {
        // SAFETY: The document is live, and LibWeb returns its live Window, or null.
        let window = unsafe { web_bindings_document_window(self.0.as_ptr()) };
        // SAFETY: The window is live.
        NonNull::new(window).map(|window| unsafe { CppWindow::from_raw(window.as_ptr()) })
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#fully-active
    pub(crate) fn is_fully_active(&self) -> bool {
        // SAFETY: A Document is only used on the main thread.
        dom_bindings::document_is_fully_active(unsafe { OnMainThreadByContract::new() }, self.cell())
    }

    /// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#allowed-to-use
    pub(crate) fn is_allowed_to_use_feature(&self, feature: PolicyControlledFeature) -> bool {
        // SAFETY: The Document is live.
        unsafe { web_bindings_document_is_allowed_to_use_feature(self.0.as_ptr(), feature as u8) }
    }

    /// https://dom.spec.whatwg.org/#concept-document-origin
    pub(crate) fn origin(&self) -> Origin {
        // SAFETY: A Document is only used on the main thread.
        Origin::clone(&dom_bindings::document_origin(
            unsafe { OnMainThreadByContract::new() },
            self.cell(),
        ))
    }

    /// https://dom.spec.whatwg.org/#concept-document-origin
    pub(crate) fn set_origin(&self, origin: Origin) {
        // SAFETY: A Document is only used on the main thread.
        dom_bindings::set_document_origin(unsafe { OnMainThreadByContract::new() }, self.cell(), Rc::new(origin));
    }

    /// https://dom.spec.whatwg.org/#concept-document-content-type
    pub(crate) fn set_content_type(&self, content_type: &str) {
        // SAFETY: A Document is only used on the main thread.
        dom_bindings::set_document_content_type(
            unsafe { OnMainThreadByContract::new() },
            self.cell(),
            Utf16FlyString::from_utf8(content_type),
        );
    }

    /// https://html.spec.whatwg.org/multipage/interaction.html#visibility-state
    pub(crate) fn visibility_state(&self) -> VisibilityState {
        // SAFETY: A Document is only used on the main thread.
        if dom_bindings::document_is_hidden(unsafe { OnMainThreadByContract::new() }, self.cell()) {
            VisibilityState::Hidden
        } else {
            VisibilityState::Visible
        }
    }

    /// https://html.spec.whatwg.org/multipage/interaction.html#fully-active-descendant-of-a-top-level-traversable-with-user-attention
    pub(crate) fn is_fully_active_descendant_of_a_top_level_traversable_with_user_attention(&self) -> bool {
        // SAFETY: The Document is live.
        unsafe {
            web_bindings_document_is_fully_active_descendant_of_a_top_level_traversable_with_user_attention(
                self.0.as_ptr(),
            )
        }
    }

    /// Calls the steps with the cell and whether the Document is visible whenever its visibility state
    /// changes, for as long as the returned DocumentObserver lives.
    pub(crate) fn observe_visibility_state(
        &self,
        cell: *mut c_void,
        steps: unsafe extern "C" fn(*mut c_void, bool),
    ) -> CppCell {
        // SAFETY: The Document and the cell are live, and LibWeb returns a live DocumentObserver.
        unsafe {
            CppCell::from_raw(web_bindings_document_observe_visibility_state(
                self.0.as_ptr(),
                cell,
                steps,
            ))
        }
    }

    /// https://html.spec.whatwg.org/multipage/interaction.html#has-focus-steps
    pub(crate) fn has_focus(&self) -> bool {
        // SAFETY: A Document is only used on the main thread.
        dom_bindings::document_has_focus(unsafe { OnMainThreadByContract::new() }, self.cell())
    }

    /// https://html.spec.whatwg.org/multipage/document-lifecycle.html#destroy-a-document
    pub(crate) fn has_been_destroyed(&self) -> bool {
        // SAFETY: The Document is live.
        unsafe { web_bindings_document_has_been_destroyed(self.0.as_ptr()) }
    }

    pub(crate) fn page(&self) -> CppPage {
        // SAFETY: The Document is live, and LibWeb returns its live page.
        unsafe { CppPage::from_raw(web_bindings_document_page(self.0.as_ptr())) }
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#concept-document-bc
    pub(crate) fn browsing_context(&self) -> Option<CppBrowsingContext> {
        // SAFETY: A Document is only used on the main thread.
        dom_bindings::document_browsing_context(unsafe { OnMainThreadByContract::new() }, self.cell())
            // SAFETY: The Document keeps its browsing context alive.
            .map(|browsing_context| unsafe { CppBrowsingContext::from_raw(browsing_context.as_non_null().as_ptr()) })
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#node-navigable
    pub(crate) fn navigable(&self) -> Option<CppNavigable> {
        // SAFETY: A Document is only used on the main thread.
        dom_bindings::document_node_navigable(unsafe { OnMainThreadByContract::new() }, self.cell())
            // SAFETY: The navigable is live.
            .map(|navigable| unsafe { CppNavigable::from_raw(navigable.as_ptr()) })
    }

    /// The navigable that the Document will be the active document of, while a navigation is creating it.
    pub(crate) fn navigable_awaiting_activation(&self) -> Option<CppNavigable> {
        // SAFETY: A Document is only used on the main thread.
        dom_bindings::document_navigable_awaiting_activation(unsafe { OnMainThreadByContract::new() }, self.cell())
            // SAFETY: The navigable is live.
            .map(|navigable| unsafe { CppNavigable::from_raw(navigable.as_ptr()) })
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#ancestor-navigables
    pub(crate) fn ancestor_navigables<'vm>(&self, vm: &'vm Vm) -> MarkedVec<'vm, CppNavigable> {
        // SAFETY: The bindings run on the main thread.
        let cx = unsafe { OnMainThreadByContract::new() };
        marked_navigables(vm, &dom_bindings::document_ancestor_navigables(cx, self.cell()))
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#descendant-navigables
    pub(crate) fn descendant_navigables<'vm>(&self, vm: &'vm Vm) -> MarkedVec<'vm, CppNavigable> {
        // SAFETY: The bindings run on the main thread.
        let cx = unsafe { OnMainThreadByContract::new() };
        marked_navigables(vm, &dom_bindings::document_descendant_navigables(cx, self.cell()))
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#document-tree-child-navigables
    pub(crate) fn document_tree_child_navigables<'vm>(&self, vm: &'vm Vm) -> MarkedVec<'vm, CppNavigable> {
        // SAFETY: The bindings run on the main thread.
        let cx = unsafe { OnMainThreadByContract::new() };
        marked_navigables(
            vm,
            &dom_bindings::document_document_tree_child_navigables(cx, self.cell()),
        )
    }

    /// # Safety
    ///
    /// `T` must be the class of the cell that `which` names.
    pub(crate) unsafe fn embedder_cell<T: EmbedderValue>(&self, which: DocumentCell) -> Option<Gc<EmbedderCell<T>>> {
        // SAFETY: A Document is only used on the main thread.
        dom_bindings::document_cell(unsafe { OnMainThreadByContract::new() }, self.cell(), which)
            // SAFETY: Guaranteed by the caller.
            .map(|cell| unsafe { Gc::from_non_null(cell.cast()) })
    }

    /// # Safety
    ///
    /// `T` must be the class of the cell that `which` names.
    pub(crate) unsafe fn set_embedder_cell<T: EmbedderValue>(&self, which: DocumentCell, cell: Gc<EmbedderCell<T>>) {
        // SAFETY: A Document is only used on the main thread, and the rest is guaranteed by the caller.
        unsafe {
            dom_bindings::set_document_cell(
                OnMainThreadByContract::new(),
                self.cell(),
                which,
                cell.as_non_null().cast(),
            );
        }
    }

    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#doc-history
    pub(crate) fn history(&self) -> Ref<History> {
        // SAFETY: A Document is only used on the main thread, and it keeps a live History as this object.
        unsafe {
            let history =
                dom_bindings::kept_object(OnMainThreadByContract::new(), self.cell(), KeptObject::History, || {
                    History::create(vm_of_cell(self.as_ptr()), self.clone())
                        .as_non_null()
                        .cast()
                });
            Gc::from_non_null(history.cast())
        }
    }

    /// https://html.spec.whatwg.org/multipage/webstorage.html#local-storage-holder
    /// https://html.spec.whatwg.org/multipage/webstorage.html#session-storage-holder
    pub(crate) fn storage_holder(&self, storage_type: StorageType) -> Option<Ref<Storage>> {
        // SAFETY: The storage holders are Storage objects.
        unsafe { self.embedder_cell(storage_holder_cell(storage_type)) }
    }

    pub(crate) fn set_storage_holder(&self, storage_type: StorageType, storage: Ref<Storage>) {
        // SAFETY: The storage holders are Storage objects.
        unsafe { self.set_embedder_cell(storage_holder_cell(storage_type), storage) };
    }

    /// https://html.spec.whatwg.org/multipage/document-lifecycle.html#unload-counter
    pub(crate) fn unload_counter(&self) -> u32 {
        // SAFETY: The Document is used on the main thread.
        dom_bindings::document_unload_counter(unsafe { OnMainThreadByContract::new() }, self.cell())
    }

    /// https://html.spec.whatwg.org/multipage/parsing.html#ready-for-post-load-tasks
    pub(crate) fn is_ready_for_post_load_tasks(&self) -> bool {
        // SAFETY: A Document is only used on the main thread.
        dom_bindings::document_is_ready_for_post_load_tasks(unsafe { OnMainThreadByContract::new() }, self.cell())
    }

    /// https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#printing-steps
    pub(crate) fn run_the_printing_steps(&self) {
        // SAFETY: The Document is live.
        unsafe { web_bindings_document_run_the_printing_steps(self.0.as_ptr()) };
    }

    /// https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#print-when-loaded
    pub(crate) fn set_print_when_loaded(&self) {
        // SAFETY: The Document is live.
        unsafe { web_bindings_document_set_print_when_loaded(self.0.as_ptr()) };
    }

    /// https://html.spec.whatwg.org/multipage/interaction.html#allow-focus-steps
    pub(crate) fn allow_focus(&self) -> bool {
        // SAFETY: The Document is live.
        unsafe { web_html_document_allow_focus(self.0.as_ptr()) }
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#snapshotting-source-snapshot-params
    pub(crate) fn snapshot_source_snapshot_params(&self) -> SourceSnapshotParams {
        // SAFETY: The Document is used on the main thread.
        snapshot_source_snapshot_params(unsafe { OnMainThreadByContract::new() }, self.cell())
    }

    /// https://html.spec.whatwg.org/multipage/dom.html#concept-document-ancestor-origins-list
    pub(crate) fn ancestor_origins_list(&self) -> Option<Ref<DOMStringList>> {
        // SAFETY: The cell is that of a DOMStringList.
        unsafe { self.embedder_cell(DocumentCell::AncestorOriginsList) }
    }

    /// A new Document whose relevant global object is `window`.
    pub(crate) fn create_in_window(window: &CppWindow, is_html_document: bool) -> Self {
        // SAFETY: The window is live, and LibWeb returns a live Document.
        unsafe { Self::from_raw(web_dom_document_create_in_window(window.as_ptr(), is_html_document)) }
    }

    /// https://html.spec.whatwg.org/multipage/dom.html#concept-document-ancestor-origins-list
    pub(crate) fn set_ancestor_origins_list(&self, list: Ref<DOMStringList>) {
        // SAFETY: The cell is that of a DOMStringList.
        unsafe { self.set_embedder_cell(DocumentCell::AncestorOriginsList, list) };
    }

    /// https://dom.spec.whatwg.org/#document-custom-element-registry
    pub(crate) fn set_custom_element_registry(&self, registry: Ref<CustomElementRegistry>) {
        // SAFETY: The registry is live, and a Document is only used on the main thread.
        unsafe {
            dom_bindings::set_custom_element_registry_of_document(
                OnMainThreadByContract::new(),
                self.cell(),
                RawCustomElementRegistry::from_raw(cell_into_abi(registry)),
            );
        }
    }

    /// https://html.spec.whatwg.org/multipage/dom.html#ancestor-origins-list-creation-steps
    pub(crate) fn ancestor_origins_list_creation_steps(&self, vm: &Vm) -> Ref<DOMStringList> {
        // 1. Let ancestorOrigins be document's internal ancestor origin objects list.
        // SAFETY: A Document is only used on the main thread.
        let ancestor_origins = dom_bindings::document_internal_ancestor_origin_objects_list(
            unsafe { OnMainThreadByContract::new() },
            self.cell(),
        );

        // 2. Assert: ancestorOrigins is not null.
        let ancestor_origins = ancestor_origins.expect("the internal ancestor origin objects list is not null");

        // 3. Let output be « ».
        let mut output = Vec::new();

        // 4. For each origin of ancestorOrigins:
        for origin in ancestor_origins.iter() {
            // 1. Append the serialization of origin to output.
            output.push(Utf16String::from_utf8(&origin.serialize()));
        }

        // 5. Return a new DOMStringList object whose associated list is output.
        DOMStringList::create(vm, output)
    }

    /// https://dom.spec.whatwg.org/#concept-document-url
    pub(crate) fn url(&self) -> Url {
        // SAFETY: A Document is only used on the main thread.
        Url::clone(&dom_bindings::document_url(
            unsafe { OnMainThreadByContract::new() },
            self.cell(),
        ))
    }

    /// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#document-base-url
    pub(crate) fn base_url(&self) -> Url {
        // SAFETY: A Document is only used on the main thread.
        dom_bindings::document_base_url(unsafe { OnMainThreadByContract::new() }, self.cell())
    }

    /// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#fallback-base-url
    pub(crate) fn fallback_base_url(&self) -> Url {
        // SAFETY: A Document is only used on the main thread.
        dom_bindings::document_fallback_base_url(unsafe { OnMainThreadByContract::new() }, self.cell())
    }

    /// https://dom.spec.whatwg.org/#concept-document-encoding
    pub(crate) fn character_encoding(&self) -> &'static str {
        // SAFETY: A Document is only used on the main thread.
        dom_bindings::document_character_encoding(unsafe { OnMainThreadByContract::new() }, self.cell())
    }

    /// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#encoding-parsing-a-url
    pub(crate) fn encoding_parse_url(&self, url: &Utf16String) -> Option<Url> {
        // SAFETY: The document is accessed on the main thread.
        dom_bindings::encoding_parse_url(unsafe { OnMainThreadByContract::new() }, self.cell(), url.as_units())
    }

    /// https://html.spec.whatwg.org/multipage/dom.html#dom-document-referrer
    pub(crate) fn referrer(&self) -> Utf16String {
        // SAFETY: A Document is only used on the main thread.
        dom_bindings::document_referrer(unsafe { OnMainThreadByContract::new() }, self.cell())
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#relevant-settings-object
    pub(crate) fn relevant_settings_object(&self) -> CppEnvironmentSettingsObject {
        // SAFETY: The Document is live, and LibWeb returns its live relevant settings object.
        unsafe {
            CppEnvironmentSettingsObject::from_raw(web_bindings_relevant_settings_object_of_node_document(
                self.0.as_ptr(),
            ))
        }
    }

    /// https://html.spec.whatwg.org/multipage/dom.html#concept-document-policy-container
    pub(crate) fn policy_container(&self) -> CppPolicyContainer {
        // SAFETY: The Document is live, and LibWeb hands over a reference to its policy container.
        unsafe { CppPolicyContainer::adopt(web_bindings_document_policy_container(self.0.as_ptr())) }
    }

    pub(crate) fn is_decoded_svg(&self) -> bool {
        // SAFETY: A Document is only used on the main thread.
        dom_bindings::document_is_decoded_svg(unsafe { OnMainThreadByContract::new() }, self.cell())
    }

    /// https://html.spec.whatwg.org/multipage/dom.html#load-timing-info
    pub(crate) fn load_timing_info(&self) -> DocumentLoadTimingInfo {
        // SAFETY: A Document is only used on the main thread.
        dom_bindings::document_load_timing_info(unsafe { OnMainThreadByContract::new() }, self.cell())
    }

    /// https://html.spec.whatwg.org/multipage/dom.html#previous-document-unload-timing
    pub(crate) fn previous_document_unload_timing(&self) -> DocumentUnloadTimingInfo {
        // SAFETY: A Document is only used on the main thread.
        dom_bindings::document_previous_document_unload_timing(unsafe { OnMainThreadByContract::new() }, self.cell())
    }

    /// https://w3c.github.io/navigation-timing/#dfn-navigation-timing-entry
    pub(crate) fn navigation_timing_entry(&self) -> Option<Ref<PerformanceNavigationTiming>> {
        // SAFETY: The cell is that of a PerformanceNavigationTiming.
        unsafe { self.embedder_cell(DocumentCell::NavigationTimingEntry) }
    }

    pub(crate) fn set_navigation_timing_entry(&self, entry: Ref<PerformanceNavigationTiming>) {
        // SAFETY: The cell is that of a PerformanceNavigationTiming.
        unsafe { self.set_embedder_cell(DocumentCell::NavigationTimingEntry, entry) };
    }
}

/// https://html.spec.whatwg.org/multipage/browsers.html#is-a-registrable-domain-suffix-of-or-is-equal-to
pub(crate) fn is_a_registrable_domain_suffix_of_or_is_equal_to(
    host_suffix_string: &Utf16String,
    original_host: &Host,
) -> bool {
    let original_host = FfiUrlHost::new(original_host.kind, &original_host.serialization);
    // SAFETY: The host suffix string and the host are lent for the call.
    unsafe {
        web_bindings_is_a_registrable_domain_suffix_of_or_is_equal_to(
            host_suffix_string.raw_identity(),
            &raw const original_host,
        )
    }
}

/// https://drafts.csswg.org/web-animations-1/#dom-document-timeline
pub(crate) fn timeline(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DocumentTimeline>> {
    // The DocumentTimeline object representing the default document timeline.
    let document = NonNull::from(this.cell()).cast();
    let record = TimelineRecordRef::default_of_document(document);
    let AnyAnimationTimeline::DocumentTimeline(timeline) = timeline_object_of_record(cx.vm(), &record) else {
        unreachable!("the default document timeline is a document timeline");
    };
    Ok(timeline)
}

/// https://drafts.csswg.org/web-animations-1/#dom-documentorshadowroot-getanimations
pub(crate) fn get_animations<'vm>(
    this: &DomNode,
    cx: &BrandedCallContext<'vm>,
) -> WebIdlResult<MarkedVec<'vm, AnyAnimation>> {
    document_or_shadow_root::get_animations(this, cx)
}

/// https://dom.spec.whatwg.org/#dom-document-doctype
#[inline(always)]
pub(crate) fn doctype(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    Ok(dom_bindings::doctype(cx, this.cell()).map(node_of))
}

/// https://dom.spec.whatwg.org/#dom-document-documentelement
#[inline(always)]
pub(crate) fn document_element(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    Ok(dom_bindings::document_element(cx, this.cell()).map(node_of))
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-currentscript
pub(crate) fn current_script(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
) -> WebIdlResult<Option<HTMLOrSVGScriptElement>> {
    // The currentScript attribute, on getting, must return the value to which it was most recently set. When the
    // Document is created, the currentScript must be initialized to null.
    // NB: The engine reads the field itself, without calling the getter, when the script has a main world wrapper.
    Ok(
        dom_bindings::document_current_script(cx, this.cell()).map(|(script, is_html_script)| {
            if is_html_script {
                HTMLOrSVGScriptElement::HTMLScriptElement(node_of(script))
            } else {
                HTMLOrSVGScriptElement::SVGScriptElement(node_of(script))
            }
        }),
    )
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-dir
pub(crate) fn dir(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(Utf16String::from_utf8(dom_bindings::document_dir(cx, this.cell())))
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-dir
pub(crate) fn set_dir(this: &DomNode, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    dom_bindings::set_document_dir(cx, this.cell(), value);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/dom.html#document.title
pub(crate) fn title(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(dom_bindings::document_title(cx, this.cell()))
}

/// https://html.spec.whatwg.org/multipage/dom.html#document.title
pub(crate) fn set_title(this: &DomNode, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    check_validity(dom_bindings::set_document_title(cx, this.cell(), &value))
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-body
pub(crate) fn body(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    Ok(dom_bindings::document_body(cx, this.cell()).map(node_of))
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-body
pub(crate) fn set_body(this: &DomNode, cx: &BrandedCallContext<'_>, value: Option<DomNode>) -> WebIdlResult<()> {
    match dom_bindings::set_document_body(cx, this.cell(), value.as_ref().map(DomNode::cell)) {
        Ok(()) => Ok(()),
        Err(SetBodyError::NotABodyOrFrameset) => Err(dom_exception(
            "HierarchyRequestError",
            "Invalid document body element, must be 'body' or 'frameset'",
        )),
        Err(SetBodyError::MissingDocumentElement) => {
            Err(dom_exception("HierarchyRequestError", "Missing document element"))
        }
        Err(SetBodyError::Insertion(validity)) => check_validity(validity),
    }
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-fgcolor
pub(crate) fn fg_color(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(dom_bindings::document_body_color(
        cx,
        this.cell(),
        DocumentBodyColor::Fg,
    ))
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-fgcolor
pub(crate) fn set_fg_color(this: &DomNode, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    dom_bindings::set_document_body_color(cx, this.cell(), DocumentBodyColor::Fg, value);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-linkcolor
pub(crate) fn link_color(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(dom_bindings::document_body_color(
        cx,
        this.cell(),
        DocumentBodyColor::Link,
    ))
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-linkcolor
pub(crate) fn set_link_color(this: &DomNode, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    dom_bindings::set_document_body_color(cx, this.cell(), DocumentBodyColor::Link, value);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-vlinkcolor
pub(crate) fn vlink_color(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(dom_bindings::document_body_color(
        cx,
        this.cell(),
        DocumentBodyColor::Vlink,
    ))
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-vlinkcolor
pub(crate) fn set_vlink_color(this: &DomNode, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    dom_bindings::set_document_body_color(cx, this.cell(), DocumentBodyColor::Vlink, value);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-alinkcolor
pub(crate) fn alink_color(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(dom_bindings::document_body_color(
        cx,
        this.cell(),
        DocumentBodyColor::Alink,
    ))
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-alinkcolor
pub(crate) fn set_alink_color(this: &DomNode, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    dom_bindings::set_document_body_color(cx, this.cell(), DocumentBodyColor::Alink, value);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-bgcolor
pub(crate) fn bg_color(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(dom_bindings::document_body_color(
        cx,
        this.cell(),
        DocumentBodyColor::Bg,
    ))
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-bgcolor
pub(crate) fn set_bg_color(this: &DomNode, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    dom_bindings::set_document_body_color(cx, this.cell(), DocumentBodyColor::Bg, value);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-clear
pub(crate) fn clear(_: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // Do nothing.
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-captureevents
pub(crate) fn capture_events(_: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // Do nothing.
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-releaseevents
pub(crate) fn release_events(_: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // Do nothing.
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-images
pub(crate) fn images(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<HTMLCollection>> {
    // The images attribute must return an HTMLCollection rooted at the Document node, whose filter matches only img
    // elements.
    Ok(kept_collection(this, cx, CollectionFilter::ImageElements))
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-embeds
pub(crate) fn embeds(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<HTMLCollection>> {
    // The embeds attribute must return an HTMLCollection rooted at the Document node, whose filter matches only embed
    // elements.
    Ok(kept_collection(this, cx, CollectionFilter::EmbedElements))
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-plugins
pub(crate) fn plugins(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<HTMLCollection>> {
    // The plugins attribute must return the same object as that returned by the embeds attribute.
    embeds(this, cx)
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-links
pub(crate) fn links(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<HTMLCollection>> {
    // The links attribute must return an HTMLCollection rooted at the Document node, whose filter matches only a
    // elements with href attributes and area elements with href attributes.
    Ok(kept_collection(this, cx, CollectionFilter::LinkElements))
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-forms
pub(crate) fn forms(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<HTMLCollection>> {
    // The forms attribute must return an HTMLCollection rooted at the Document node, whose filter matches only form
    // elements.
    Ok(kept_collection(this, cx, CollectionFilter::FormElements))
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-scripts
pub(crate) fn scripts(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<HTMLCollection>> {
    // The scripts attribute must return an HTMLCollection rooted at the Document node, whose filter matches only script
    // elements.
    Ok(kept_collection(this, cx, CollectionFilter::ScriptElements))
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-anchors
pub(crate) fn anchors(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<HTMLCollection>> {
    // The anchors attribute must return an HTMLCollection rooted at the Document node, whose filter matches only a
    // elements with name attributes.
    Ok(kept_collection(this, cx, CollectionFilter::NamedAnchorElements))
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-applets
pub(crate) fn applets(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<HTMLCollection>> {
    // The applets attribute must return an HTMLCollection rooted at the Document node, whose filter matches nothing.
    Ok(kept_collection(this, cx, CollectionFilter::NoElements))
}

/// https://dom.spec.whatwg.org/#dom-document-createdocumentfragment
#[inline(always)]
pub(crate) fn create_document_fragment(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<DomNode> {
    Ok(node_of(dom_bindings::create_document_fragment(cx, this.cell())))
}

/// https://dom.spec.whatwg.org/#dom-document-createtextnode
#[inline(always)]
pub(crate) fn create_text_node(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    data: Utf16String,
) -> WebIdlResult<DomNode> {
    Ok(node_of(dom_bindings::create_text_node(cx, this.cell(), data)))
}

/// https://dom.spec.whatwg.org/#dom-document-createcdatasection
#[inline(always)]
pub(crate) fn create_cdata_section(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    data: Utf16String,
) -> WebIdlResult<DomNode> {
    match dom_bindings::create_cdata_section(cx, this.cell(), data) {
        Ok(section) => Ok(node_of(section)),
        Err(CreateCDATASectionError::IsAnHTMLDocument) => Err(dom_exception(
            "NotSupportedError",
            "This operation is not supported for HTML documents",
        )),
        Err(CreateCDATASectionError::InvalidData) => {
            Err(dom_exception("InvalidCharacterError", "String may not contain ']]>'"))
        }
    }
}

/// https://dom.spec.whatwg.org/#dom-document-createcomment
#[inline(always)]
pub(crate) fn create_comment(this: &DomNode, cx: &BrandedCallContext<'_>, data: Utf16String) -> WebIdlResult<DomNode> {
    Ok(node_of(dom_bindings::create_comment(cx, this.cell(), data)))
}

/// The callback interface value of the object, with the incumbent realm as its callback context.
// NB: The bindings of a node hand the implementation the object only, so it converts the object and names the conversion
//     of the result to DOMString? itself, as the bindings do for other members.
fn x_path_ns_resolver(
    cx: &BrandedCallContext<'_>,
    resolver: Option<CallbackInterfaceObject>,
) -> WebIdlResult<Option<XPathNSResolver>> {
    resolver
        .map(|resolver| {
            XPathNSResolver::from_js(
                cx.vm(),
                Value::from_object(resolver.object()),
                "lookupNamespaceURI",
                |vm, value| {
                    if value.is_nullish() {
                        Ok(None)
                    } else {
                        to_dom_string(vm, value).map(Some)
                    }
                },
            )
        })
        .transpose()
        .map_err(Into::into)
}

/// https://dom.spec.whatwg.org/#dom-xpathevaluatorbase-createexpression
pub(crate) fn create_expression(
    _: &DomNode,
    cx: &BrandedCallContext<'_>,
    expression: Utf16String,
    resolver: Option<CallbackInterfaceObject>,
) -> WebIdlResult<Ref<XPathExpression>> {
    let resolver = x_path_ns_resolver(cx, resolver)?;
    let expression = x_path::compile(cx.vm(), &expression, resolver.as_ref())?;
    Ok(XPathExpression::create(cx.vm(), expression))
}

/// https://dom.spec.whatwg.org/#dom-xpathevaluatorbase-creatensresolver
pub(crate) fn create_ns_resolver(
    _: &DomNode,
    _: &BrandedCallContext<'_>,
    node_resolver: DomNode,
) -> WebIdlResult<DomNode> {
    Ok(node_resolver)
}

/// https://dom.spec.whatwg.org/#dom-xpathevaluatorbase-evaluate
pub(crate) fn evaluate(
    _: &DomNode,
    cx: &BrandedCallContext<'_>,
    expression: Utf16String,
    context_node: DomNode,
    resolver: Option<CallbackInterfaceObject>,
    r#type: u16,
    result: Option<Ref<XPathResult>>,
) -> WebIdlResult<Ref<XPathResult>> {
    let resolver = x_path_ns_resolver(cx, resolver)?;
    let expression = x_path::compile(cx.vm(), &expression, resolver.as_ref())?;
    x_path::evaluate(cx, &expression, context_node.cell(), r#type, result)
}

/// The callback interface value of a NodeFilter, with the incumbent realm as its callback context.
// NB: The bindings of a node hand the implementation the object only, so it converts the object and names the conversion
//     of the result to unsigned short itself, as the bindings do for other members.
fn node_filter(
    cx: &BrandedCallContext<'_>,
    filter: Option<CallbackInterfaceObject>,
) -> WebIdlResult<Option<NodeFilter>> {
    filter
        .map(|filter| {
            NodeFilter::from_js(
                cx.vm(),
                Value::from_object(filter.object()),
                "acceptNode",
                to_unsigned_short,
            )
        })
        .transpose()
        .map_err(Into::into)
}

/// https://dom.spec.whatwg.org/#dom-document-createnodeiterator
pub(crate) fn create_node_iterator(
    _: &DomNode,
    cx: &BrandedCallContext<'_>,
    root: DomNode,
    what_to_show: u32,
    filter: Option<CallbackInterfaceObject>,
) -> WebIdlResult<Ref<NodeIterator>> {
    let filter = node_filter(cx, filter)?;
    Ok(NodeIterator::create(cx, root, what_to_show, filter))
}

/// https://dom.spec.whatwg.org/#dom-document-createtreewalker
pub(crate) fn create_tree_walker(
    _: &DomNode,
    cx: &BrandedCallContext<'_>,
    root: DomNode,
    what_to_show: u32,
    filter: Option<CallbackInterfaceObject>,
) -> WebIdlResult<Ref<TreeWalker>> {
    let filter = node_filter(cx, filter)?;
    Ok(TreeWalker::create(cx, root, what_to_show, filter))
}

/// https://dom.spec.whatwg.org/#dom-document-createprocessinginstruction
#[inline(always)]
pub(crate) fn create_processing_instruction(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    target: Utf16String,
    data: Utf16String,
) -> WebIdlResult<DomNode> {
    match dom_bindings::create_processing_instruction(cx, this.cell(), &target, data) {
        Ok(processing_instruction) => Ok(node_of(processing_instruction)),
        Err(CreateProcessingInstructionError::InvalidTarget) => Err(dom_exception(
            "InvalidCharacterError",
            "Invalid character in target name.",
        )),
        Err(CreateProcessingInstructionError::InvalidData) => {
            Err(dom_exception("InvalidCharacterError", "String may not contain '?>'"))
        }
    }
}

/// https://dom.spec.whatwg.org/#dom-document-adoptnode
#[inline(always)]
pub(crate) fn adopt_node(this: &DomNode, cx: &BrandedCallContext<'_>, node: DomNode) -> WebIdlResult<DomNode> {
    match dom_bindings::adopt_node(cx, this.cell(), node.cell()) {
        Ok(()) => Ok(node),
        Err(AdoptNodeError::IsADocument) => Err(dom_exception(
            "NotSupportedError",
            "Cannot adopt a document into a document",
        )),
        Err(AdoptNodeError::IsAShadowRoot) => Err(dom_exception(
            "HierarchyRequestError",
            "Cannot adopt a shadow root into a document",
        )),
    }
}

/// https://dom.spec.whatwg.org/#dom-document-createattribute
#[inline(always)]
pub(crate) fn create_attribute(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    local_name: Utf16String,
) -> WebIdlResult<DomNode> {
    match dom_bindings::create_attribute(cx, this.cell(), &local_name) {
        Some(attr) => Ok(node_of(attr)),
        None => Err(dom_exception(
            "InvalidCharacterError",
            "Invalid character in attribute name.",
        )),
    }
}

/// https://dom.spec.whatwg.org/#dom-document-createattributens
#[inline(always)]
pub(crate) fn create_attribute_ns(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    namespace: Option<Utf16String>,
    qualified_name: Utf16String,
) -> WebIdlResult<DomNode> {
    match dom_bindings::create_attribute_ns(cx, this.cell(), namespace.as_ref(), &qualified_name) {
        Ok(attr) => Ok(node_of(attr)),
        Err(error) => Err(validate_and_extract_exception(error)),
    }
}

/// The objects of a document that web_dom_document_object() reads.
#[derive(Clone, Copy)]
#[repr(u8)]
enum DocumentObject {
    FontComputer = 0,
    Selection = 1,
}

unsafe extern "C" {
    fn web_dom_document_cookie_string(document: *mut c_void) -> usize;
    fn web_dom_document_receive_set_cookie_string(document: *mut c_void, set_cookie_string: usize);
    fn web_dom_document_set_design_mode(exception: *mut HookException, document: *mut c_void, value: usize) -> bool;
    fn web_dom_document_picture_in_picture_enabled(document: *mut c_void) -> bool;
    fn web_dom_document_object(document: *mut c_void, which: DocumentObject) -> *mut c_void;
    fn web_dom_document_default_view(document: *mut c_void) -> *mut c_void;
    fn web_dom_document_entry_document() -> *mut c_void;
    fn web_dom_document_erase_all_event_listeners_and_handlers_of_relevant_global_object_if_associated(
        document: *mut c_void,
    );
    fn web_dom_document_abort_pending_navigation_parser_for_open(document: *mut c_void);
    fn web_dom_document_run_the_url_and_history_update_steps_for_open(
        document: *mut c_void,
        entry_document: *mut c_void,
    );
    fn web_dom_document_set_was_initial_about_blank_opened(document: *mut c_void);
    fn web_dom_document_set_no_quirks_mode(document: *mut c_void);
    fn web_dom_document_reset_load_completion_for_open(document: *mut c_void);
    fn web_dom_document_set_page_showing(document: *mut c_void, value: bool);
    fn web_dom_document_set_navigation_id_for_webdriver_bidi_for_open(document: *mut c_void);
    fn web_html_navigable_inform_the_navigation_api_about_aborting_navigation(navigable: *mut c_void);
    fn web_html_navigable_ongoing_navigation_is_navigation_id(navigable: *mut c_void) -> bool;
    fn web_dom_document_exit_picture_in_picture(document: *mut c_void, promise: *mut c_void);
}

/// https://dom.spec.whatwg.org/#dom-document-url
pub(crate) fn url(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(dom_bindings::serialized_document_url(cx, this.cell()))
}

/// https://dom.spec.whatwg.org/#dom-document-characterset
pub(crate) fn character_set(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(dom_bindings::document_encoding_or_default(cx, this.cell()))
}

/// https://dom.spec.whatwg.org/#dom-document-contenttype
pub(crate) fn content_type(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(dom_bindings::document_content_type(cx, this.cell()).into())
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-referrer
pub(crate) fn referrer(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(dom_bindings::document_referrer(cx, this.cell()))
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-lastmodified
pub(crate) fn last_modified(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // The lastModified attribute, on getting, must return the date and time of the Document's source file's last
    // modification, in the user's local time zone, in the following format:

    // 1. The month component of the date.
    // 2. A U+002F SOLIDUS character (/).
    // 3. The day component of the date.
    // 4. A U+002F SOLIDUS character (/).
    // 5. The year component of the date.
    // 6. A U+0020 SPACE character.
    // 7. The hours component of the time.
    // 8. A U+003A COLON character (:).
    // 9. The minutes component of the time.
    // 10. A U+003A COLON character (:).
    // 11. The seconds component of the time.

    // The Document's source file's last modification date and time must be derived from relevant features of the
    // networking protocols used, e.g. from the value of the HTTP `Last-Modified` header of the document, or from
    // metadata in the file system for local files. If the last modification date and time are not known, the attribute
    // must return the current date and time in the above format.
    let milliseconds_since_epoch =
        dom_bindings::document_last_modified(cx, this.cell()).unwrap_or_else(File::default_last_modified);
    let time = local_time(milliseconds_since_epoch as f64);
    Ok(Utf16String::from_utf8(&format!(
        "{:02}/{:02}/{:04} {:02}:{:02}:{:02}",
        month_from_time(time) + 1,
        date_from_time(time),
        year_from_time(time),
        hour_from_time(time),
        min_from_time(time),
        sec_from_time(time)
    )))
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-document-hidden
pub(crate) fn hidden(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    // The hidden getter steps are to return true if this's visibility state is "hidden", otherwise false.
    Ok(dom_bindings::document_is_hidden(cx, this.cell()))
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-document-hasfocus
pub(crate) fn has_focus(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    // The Document hasFocus() method steps are to return the result of running the has focus steps given this.
    Ok(dom_bindings::document_has_focus(cx, this.cell()))
}

/// https://fullscreen.spec.whatwg.org/#dom-document-fullscreen
pub(crate) fn fullscreen(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    Ok(dom_bindings::document_fullscreen(cx, this.cell()))
}

/// https://fullscreen.spec.whatwg.org/#dom-document-fullscreenenabled
pub(crate) fn fullscreen_enabled(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    // FIXME: Implement check policy check and "is supported" check.
    Ok(document_of(cx.vm(), this.cell()).is_allowed_to_use_feature(PolicyControlledFeature::Fullscreen))
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-head
pub(crate) fn head(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    Ok(dom_bindings::document_head(cx, this.cell()).map(node_of))
}

/// https://drafts.csswg.org/cssom-view/#dom-document-scrollingelement
pub(crate) fn scrolling_element(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    Ok(cssom_view::scrolling_element(cx, this.cell()).map(node_of))
}

/// https://html.spec.whatwg.org/multipage/dom.html#documentreadystate
pub(crate) use libweb_rust::dom::node_core::DocumentReadyState;

/// https://html.spec.whatwg.org/multipage/interaction.html#documentvisibilitystate
pub(crate) use crate::html::visibility_state::VisibilityState as DocumentVisibilityState;

/// https://dom.spec.whatwg.org/#dictdef-elementcreationoptions
pub(crate) struct ElementCreationOptions {
    pub(crate) custom_element_registry: Option<Option<Ref<CustomElementRegistry>>>,
    pub(crate) is: Option<Utf16String>,
}

/// https://html.spec.whatwg.org/multipage/dom.html#htmlorsvgscriptelement
pub(crate) enum HTMLOrSVGScriptElement {
    HTMLScriptElement(DomNode),
    SVGScriptElement(DomNode),
}

/// (DOMString or ElementCreationOptions), the options of createElement() and createElementNS().
pub(crate) enum DOMStringOrElementCreationOptions {
    DOMString(Utf16String),
    ElementCreationOptions(ElementCreationOptions),
}

/// https://dom.spec.whatwg.org/#dictdef-importnodeoptions
pub(crate) struct ImportNodeOptions {
    pub(crate) custom_element_registry: Option<Ref<CustomElementRegistry>>,
    pub(crate) self_only: bool,
}

/// (boolean or ImportNodeOptions), the options of importNode().
pub(crate) enum BooleanOrImportNodeOptions {
    Boolean(bool),
    ImportNodeOptions(ImportNodeOptions),
}

pub(crate) use super::document_or_shadow_root::{
    active_element, adopted_style_sheets, children, custom_element_registry, element_from_point, elements_from_point,
    fullscreen_element, get_elements_by_class_name, get_elements_by_tag_name, get_elements_by_tag_name_ns, move_before,
    picture_in_picture_element, pointer_lock_element, query_selector, query_selector_all, set_adopted_style_sheets,
    style_sheets,
};
pub(crate) use crate::view_transition::document_view_transitions::{active_view_transition, start_view_transition};

/// https://drafts.csswg.org/cssom-view/#dom-document-caretpositionfrompoint
pub(crate) fn caret_position_from_point(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    x: f64,
    y: f64,
    options: crate::css::css::CaretPositionFromPointOptions<'_>,
) -> WebIdlResult<Option<Ref<super::caret_position::CaretPosition>>> {
    let shadow_roots = options.shadow_roots.values();
    // SAFETY: The options keep the shadow roots alive.
    let shadow_roots: Vec<_> = shadow_roots
        .iter()
        .map(|shadow_root| unsafe { shadow_root.cell_ptr().cast::<NodeCell>().as_ref() })
        .collect();
    // SAFETY: The document and the shadow roots are live, and the CaretPosition keeps the offset node before anything
    //         calls into C++.
    let caret_position = unsafe {
        libweb_rust::html::mouse_selection::document_caret_position_from_point(cx, this.cell(), x, y, &shadow_roots)
    };
    Ok(caret_position.map(|(offset_node, offset, client_rect)| {
        super::caret_position::create(cx.vm(), offset_node, offset, client_rect)
    }))
}

fn document_ptr(this: &DomNode) -> *mut c_void {
    this.as_ptr()
}

/// Runs steps of LibWeb on the document that store what they throw in a hook exception slot, and throws what they
/// stored in the current realm.
#[inline(always)]
fn run_document_steps(this: &DomNode, steps: impl FnOnce(*mut HookException) -> bool) -> WebIdlResult<()> {
    let mut exception = HookException::new();
    if steps(&raw mut exception) {
        return Ok(());
    }
    // SAFETY: The node is a live document.
    let vm = unsafe { vm_of_cell(document_ptr(this)) };
    Err(hook_exception(vm, &mut exception))
}

pub(super) fn registry_pointer(registry: Option<Ref<CustomElementRegistry>>) -> *mut c_void {
    registry.map_or(core::ptr::null_mut(), cell_into_abi)
}

/// https://dom.spec.whatwg.org/#dom-document-implementation
pub(crate) fn implementation(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMImplementation>> {
    Ok(kept_object(this, cx, KeptObject::Implementation, |vm| {
        // SAFETY: The node is a live document.
        DOMImplementation::create(vm, unsafe { CppDocument::from_raw(document_ptr(this)) })
    }))
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-document-location
pub(crate) fn location(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<Location>>> {
    // The Document object's location getter steps are to return this's relevant global object's Location object, if this
    // is fully active, and null otherwise.
    // SAFETY: The node is a live document.
    let document = unsafe { CppDocument::from_raw(document_ptr(this)) };
    if !document.is_fully_active() {
        return Ok(None);
    }
    let window = document.window().expect("a fully active document has a Window");
    Ok(Some(Location::of_window(cx.vm(), window)))
}

/// https://dom.spec.whatwg.org/#dom-document-compatmode
pub(crate) fn compat_mode(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16FlyString> {
    Ok(Utf16FlyString::from_utf8(dom_bindings::document_compat_mode(
        cx,
        this.cell(),
    )))
}

/// https://wicg.github.io/scroll-to-text-fragment/#dom-document-fragmentdirective
pub(crate) fn fragment_directive(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<FragmentDirective>> {
    Ok(kept_object(
        this,
        cx,
        KeptObject::FragmentDirective,
        FragmentDirective::create,
    ))
}

/// https://html.spec.whatwg.org/multipage/browsers.html#dom-document-domain
pub(crate) fn domain(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
    // 1. Let effectiveDomain be this's origin's effective domain.
    // SAFETY: The node is a live document.
    let origin = unsafe { CppDocument::from_raw(document_ptr(this)) }.origin();
    let effective_domain = origin.effective_domain();

    // 2. If effectiveDomain is null, then return the empty string.
    let Some(effective_domain) = effective_domain else {
        return Ok(UsvString::from_ascii_string(Utf16String::default()));
    };

    // 3. Return effectiveDomain, serialized.
    // NB: The serialization of a host is ASCII.
    Ok(UsvString::from_ascii_string(Utf16String::from_utf8(
        &effective_domain.serialization,
    )))
}

/// https://html.spec.whatwg.org/multipage/browsers.html#dom-document-domain
pub(crate) fn set_domain(this: &DomNode, cx: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
    // 1. If this's browsing context is null, then throw a "SecurityError" DOMException.
    if !dom_bindings::document_has_browsing_context(cx, this.cell()) {
        return Err(Exception::security_error(
            "Document.domain setter requires a browsing context",
        ));
    }

    // 2. If this's active sandboxing flag set has its sandboxed document.domain browsing context flag set, then throw a
    //    "SecurityError" DOMException.
    if dom_bindings::document_active_sandboxing_flag_set(cx, this.cell())
        .contains(SandboxingFlagSet::SANDBOXED_DOCUMENT_DOMAIN)
    {
        return Err(Exception::security_error("Document.domain setter is sandboxed"));
    }

    // 3. Let effectiveDomain be this's origin's effective domain.
    // SAFETY: The node is a live document.
    let origin = unsafe { CppDocument::from_raw(document_ptr(this)) }.origin();
    let effective_domain = origin.effective_domain();

    // 4. If effectiveDomain is null, then throw a "SecurityError" DOMException.
    let Some(effective_domain) = effective_domain else {
        return Err(Exception::security_error(
            "Document.domain setter called on a Document with a null effective domain",
        ));
    };

    // 5. If the given value is not a registrable domain suffix of and is not equal to effectiveDomain, then throw a
    //    "SecurityError" DOMException.
    if !is_a_registrable_domain_suffix_of_or_is_equal_to(value.as_utf16_string(), effective_domain) {
        return Err(Exception::security_error(
            "Document.domain setter called for an invalid domain",
        ));
    }

    // FIXME: 6. If the surrounding agent's agent cluster's is origin-keyed is true, then return.

    // FIXME: 7. Set this's origin's domain to the result of parsing the given value.

    ak::dbgln!("(STUBBED) Document::set_domain(domain='{}')", value.to_utf8());
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-cookie
pub(crate) fn cookie(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // On getting, if the document is a cookie-averse Document object, then the user agent must return the empty string.
    if dom_bindings::document_is_cookie_averse(cx, this.cell()) {
        return Ok(Utf16String::default());
    }

    // Otherwise, if the Document's origin is an opaque origin, the user agent must throw a "SecurityError" DOMException.
    // SAFETY: The node is a live document.
    if unsafe { CppDocument::from_raw(document_ptr(this)) }
        .origin()
        .is_opaque()
    {
        return Err(Exception::security_error("Document origin is opaque"));
    }

    // Otherwise, the user agent must return the cookie-string for the document's URL for a "non-HTTP" API, decoded using
    // UTF-8 decode without BOM.
    // SAFETY: The node is a live document, and LibWeb returns an owned string.
    // NB: The cookie string is converted to a JS value as is, as the C++ bindings did.
    Ok(unsafe { Utf16String::from_raw_owned(web_dom_document_cookie_string(document_ptr(this))) })
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-cookie
pub(crate) fn set_cookie(this: &DomNode, cx: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
    // On setting, if the document is a cookie-averse Document object, then the user agent must do nothing.
    if dom_bindings::document_is_cookie_averse(cx, this.cell()) {
        return Ok(());
    }

    // Otherwise, if the Document's origin is an opaque origin, the user agent must throw a "SecurityError" DOMException.
    // SAFETY: The node is a live document.
    if unsafe { CppDocument::from_raw(document_ptr(this)) }
        .origin()
        .is_opaque()
    {
        return Err(Exception::security_error("Document origin is opaque"));
    }

    // Otherwise, the user agent must act as it would when receiving a set-cookie-string for the document's URL via a
    // "non-HTTP" API, consisting of the new value encoded as UTF-8.
    // SAFETY: The node is a live document, and the string is lent for the call.
    unsafe {
        web_dom_document_receive_set_cookie_string(document_ptr(this), value.as_utf16_string().raw_identity());
    };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-readystate
pub(crate) fn ready_state(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<DocumentReadyState> {
    Ok(dom_bindings::document_ready_state(cx, this.cell()))
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-document-defaultview
pub(crate) fn default_view(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
    // NB: The conversion to a JS value finds the object that scripts of the realm of the call see for the WindowProxy.
    let window_proxy = window_proxy_of_document(this);
    // SAFETY: LibWeb returns null or a live WindowProxy.
    Ok(unsafe { window_proxy_object(window_proxy) })
}

/// The WindowProxy of the browsing context of `document`, or null where it has none.
pub(crate) fn window_proxy_of_document(document: &DomNode) -> *mut c_void {
    // SAFETY: The node is a live document.
    unsafe { web_dom_document_default_view(document_ptr(document)) }
}

/// https://html.spec.whatwg.org/multipage/interaction.html#designMode
pub(crate) fn design_mode(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // The designMode getter steps are to return "on" if this's design mode enabled is true; otherwise "off".
    Ok(Utf16String::from_ascii(
        if dom_bindings::document_design_mode_enabled(cx, this.cell()) {
            b"on"
        } else {
            b"off"
        },
    ))
}

/// https://html.spec.whatwg.org/multipage/interaction.html#designMode
pub(crate) fn set_design_mode(this: &DomNode, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live document, and the string is lent for the call.
    run_document_steps(this, |exception| unsafe {
        web_dom_document_set_design_mode(exception, document_ptr(this), value.raw_identity())
    })
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-document-visibilitystate
pub(crate) fn visibility_state(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<DocumentVisibilityState> {
    // The visibilityState getter steps are to return this's visibility state.
    Ok(if dom_bindings::document_is_hidden(cx, this.cell()) {
        DocumentVisibilityState::Hidden
    } else {
        DocumentVisibilityState::Visible
    })
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-all
pub(crate) fn all(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<HTMLAllCollection>> {
    Ok(crate::html::html_all_collection::all(this, cx))
}

/// https://w3c.github.io/picture-in-picture/#dom-document-pictureinpictureenabled
pub(crate) fn picture_in_picture_enabled(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    // SAFETY: The node is a live document.
    Ok(unsafe { web_dom_document_picture_in_picture_enabled(document_ptr(this)) })
}

/// https://svgwg.org/svg2-draft/struct.html#__svg__SVGDocument__rootElement
pub(crate) fn root_element(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    Ok(dom_bindings::document_root_element(cx, this.cell()).map(node_of))
}

/// https://drafts.csswg.org/css-font-loading/#dom-documentorshadowroot-fonts
pub(crate) fn fonts(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<FontFaceSet>> {
    // SAFETY: The node is a live document.
    Ok(unsafe { font_computer(document_ptr(this)) }.fonts())
}

/// # Safety
///
/// `document` must be a live Document.
unsafe fn font_computer(document: *mut c_void) -> FontComputerRef {
    // SAFETY: LibWeb returns the cell of the FontComputer that the live document keeps.
    unsafe {
        let font_computer = web_dom_document_object(document, DocumentObject::FontComputer);
        FontComputerRef::from_non_null(NonNull::new_unchecked(font_computer.cast()))
    }
}

/// `options`, (DOMString or ElementCreationOptions), as the options of createElement() and createElementNS().
fn element_creation_options(options: &DOMStringOrElementCreationOptions) -> dom_bindings::ElementCreationOptions<'_> {
    match options {
        DOMStringOrElementCreationOptions::DOMString(is) => dom_bindings::ElementCreationOptions {
            custom_element_registry: None,
            is: Some(is),
        },
        DOMStringOrElementCreationOptions::ElementCreationOptions(options) => dom_bindings::ElementCreationOptions {
            custom_element_registry: options
                .custom_element_registry
                .map(|registry| RawCustomElementRegistry::from_raw(registry_pointer(registry))),
            is: options.is.as_ref(),
        },
    }
}

/// The element that createElement() or createElementNS() created, or the exception it throws.
#[inline(always)]
fn created_element(result: Result<NonNull<NodeCell>, CreateElementError>) -> WebIdlResult<DomNode> {
    match result {
        // SAFETY: The element that the steps created is live.
        Ok(element) => Ok(unsafe { DomNode::from_ptr(element.as_ptr().cast()) }.expect("the element is not null")),
        Err(error) => Err(create_element_exception(error)),
    }
}

#[cold]
#[inline(never)]
fn create_element_exception(error: CreateElementError) -> Exception {
    match error {
        CreateElementError::InvalidLocalName => {
            dom_exception("InvalidCharacterError", "Invalid character in tag name.")
        }
        CreateElementError::ValidateAndExtract(error) => validate_and_extract_exception(error),
        CreateElementError::IsAndCustomElementRegistry => dom_exception(
            "NotSupportedError",
            "Cannot specify both 'is' and 'customElementRegistry' in ElementCreationOptions.",
        ),
        CreateElementError::UnsuitableCustomElementRegistry => dom_exception(
            "NotSupportedError",
            "'customElementRegistry' in ElementCreationOptions must either be scoped or the document's custom element registry.",
        ),
    }
}

/// https://dom.spec.whatwg.org/#dom-document-createelement
pub(crate) fn create_element(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    local_name: Utf16String,
    options: DOMStringOrElementCreationOptions,
) -> WebIdlResult<DomNode> {
    let options = element_creation_options(&options);
    // SAFETY: The registry is null or live, and the element is wrapped before anything calls into C++.
    created_element(unsafe { dom_bindings::create_element(cx, this.cell(), &local_name, &options) })
}

/// https://dom.spec.whatwg.org/#dom-document-createelementns
pub(crate) fn create_element_ns(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    namespace: Option<Utf16String>,
    qualified_name: Utf16String,
    options: DOMStringOrElementCreationOptions,
) -> WebIdlResult<DomNode> {
    let options = element_creation_options(&options);
    // SAFETY: The registry is null or live, and the element is wrapped before anything calls into C++.
    created_element(unsafe {
        dom_bindings::create_element_ns(cx, this.cell(), namespace.as_ref(), &qualified_name, &options)
    })
}

/// https://dom.spec.whatwg.org/#dom-document-importnode
pub(crate) fn import_node(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    node: DomNode,
    options: BooleanOrImportNodeOptions,
) -> WebIdlResult<DomNode> {
    let (self_only, registry) = match options {
        BooleanOrImportNodeOptions::Boolean(subtree) => (!subtree, None),
        BooleanOrImportNodeOptions::ImportNodeOptions(options) => (options.self_only, options.custom_element_registry),
    };
    let registry = RawCustomElementRegistry::from_raw(registry_pointer(registry));
    let mut exception = HookException::new();
    // SAFETY: The registry is null or live, the slot holds no exception, and the node is wrapped before anything calls
    //         into C++.
    match unsafe { dom_bindings::import_node(cx, this.cell(), node.cell(), registry, self_only, &mut exception) } {
        Ok(copy) => Ok(node_of(copy)),
        Err(ImportNodeError::IsADocumentOrShadowRoot) => Err(dom_exception(
            "NotSupportedError",
            "Cannot import a document or shadow root.",
        )),
        Err(ImportNodeError::UnsuitableCustomElementRegistry) => Err(dom_exception(
            "NotSupportedError",
            "'customElementRegistry' in ImportNodeOptions must either be scoped or the document's custom element registry.",
        )),
        Err(ImportNodeError::Append(validity)) => Err(validity_exception(validity)),
        Err(ImportNodeError::Threw) => Err(hook_exception(cx.vm(), &mut exception)),
    }
}

/// https://dom.spec.whatwg.org/#dom-document-createevent
pub(crate) fn create_event(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    interface: Utf16String,
) -> WebIdlResult<AnyEvent> {
    let vm = cx.vm();
    let time_stamp = current_high_resolution_time_of_node_document(this.cell());

    // NB: This is named event here, since we do step 5 and 6 as soon as possible for each case.
    // 1. Let constructor be null.
    let mut event: Option<AnyEvent> = None;

    // 2. If interface is an ASCII case-insensitive match for any of the strings in the first column in the following
    //    table, then set constructor to the interface in the second column on the same row as the matching string:
    if let Utf16StringUnits::Ascii(interface) = interface.as_units() {
        let is = |name: &str| interface.eq_ignore_ascii_case(name.as_bytes());
        if is("beforeunloadevent") {
            event = Some(create_before_unload_event_for_create_event(vm, time_stamp).into());
        } else if is("compositionevent") {
            event = Some(CompositionEvent::create_for_create_event(vm, time_stamp).into());
        } else if is("customevent") {
            event = Some(create_custom_event_for_create_event(vm, time_stamp).into());
        } else if is("devicemotionevent") {
            // FIXME: Create DeviceMotionEvent
            event = Some(Event::create_for_create_event(vm, time_stamp).into());
        } else if is("deviceorientationevent") {
            // FIXME: Create DeviceOrientationEvent
            event = Some(Event::create_for_create_event(vm, time_stamp).into());
        } else if is("dragevent") {
            event = Some(DragEvent::create_for_create_event(vm, time_stamp).into());
        } else if is("event") || is("events") {
            event = Some(Event::create_for_create_event(vm, time_stamp).into());
        } else if is("focusevent") {
            event = Some(FocusEvent::create_for_create_event(vm, time_stamp).into());
        } else if is("hashchangeevent") {
            event = Some(create_hash_change_event_for_create_event(vm, time_stamp).into());
        } else if is("htmlevents") {
            event = Some(Event::create_for_create_event(vm, time_stamp).into());
        } else if is("keyboardevent") {
            event = Some(create_keyboard_event_for_create_event(vm, time_stamp).into());
        } else if is("messageevent") {
            event = Some(MessageEvent::create_for_create_event(vm, time_stamp).into());
        } else if is("mouseevent") || is("mouseevents") {
            event = Some(MouseEvent::create_for_create_event(vm, time_stamp).into());
        } else if is("storageevent") {
            event = Some(create_storage_event_for_create_event(vm, time_stamp).into());
        } else if is("svgevents") {
            event = Some(Event::create_for_create_event(vm, time_stamp).into());
        } else if is("textevent") {
            event = Some(TextEvent::create_for_create_event(vm, time_stamp).into());
        } else if is("touchevent") {
            // INTEROP: Blink gates this legacy factory on touch feature detection even though its constructor is
            //          exposed.
            if maximum_touch_points() > 0 {
                event = Some(create_touch_event_for_create_event(vm, time_stamp).into());
            }
        } else if is("uievent") || is("uievents") {
            event = Some(UIEvent::create_for_create_event(vm, time_stamp).into());
        }
    }

    // 3. If constructor is null, then throw a "NotSupportedError" DOMException.
    let Some(event) = event else {
        return Err(dom_exception("NotSupportedError", "No constructor for interface found"));
    };

    // FIXME: 4. If the interface indicated by constructor is not exposed on the relevant global object of this, then
    //           throw a "NotSupportedError" DOMException.

    // NOTE: These are done in the if-chain above
    // 5. Let event be the result of creating an event given constructor.
    // 6. Initialize event’s type attribute to the empty string.
    // 7. Initialize event’s timeStamp attribute to the result of calling current high resolution time with this’s
    //    relevant global object.
    // NOTE: This is handled by each constructor.

    // 8. Initialize event’s isTrusted attribute to false.
    event.core().set_is_trusted(false);

    // 9. Unset event’s initialized flag.
    event.core().set_initialized(false);

    // 10. Return event.
    Ok(event)
}

/// https://dom.spec.whatwg.org/#dom-document-createrange
pub(crate) fn create_range(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<Range>> {
    // The createRange() method steps are to return a new Range object with (this, 0) as its start and end.
    Ok(Range::create(cx.vm(), cx, (this.cell(), 0), (this.cell(), 0)))
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-getelementsbyname
pub(crate) fn get_elements_by_name(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    element_name: Utf16String,
) -> WebIdlResult<Ref<NodeList>> {
    let recipe = dom_bindings::elements_by_name_recipe(Utf16FlyString::from_utf16_string(&element_name));
    // SAFETY: The document is live, and the bindings run on the main thread.
    let collection = unsafe { new_collection(this.cell(), recipe) };
    // SAFETY: The cell is that of a new NodeList, which nothing else holds before it is wrapped.
    Ok(unsafe { cell_from_abi(collection.as_ptr()) })
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-document-open
pub(crate) fn open(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    _: Option<Utf16String>,
    _: Option<Utf16String>,
) -> WebIdlResult<DomNode> {
    // The document.open(unused1, unused2) method must return the result of running the document open steps with this.
    document_open_steps(this, cx)
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#document-open-steps
fn document_open_steps(document: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<DomNode> {
    let document_pointer = document_ptr(document);

    // 1. If document is an XML document, then throw an "InvalidStateError" DOMException.
    if is_in_xml_document(document) {
        return Err(dom_exception("InvalidStateError", "open() called on XML document."));
    }

    // 2. If document's throw-on-dynamic-markup-insertion counter is greater than 0, then throw an
    //    "InvalidStateError" DOMException.
    if dom_bindings::document_throw_on_dynamic_markup_insertion_counter(cx, document.cell()) > 0 {
        return Err(dom_exception(
            "InvalidStateError",
            "throw-on-dynamic-markup-insertion-counter greater than zero.",
        ));
    }

    // 3. Let entryDocument be the entry global object's associated Document.
    // SAFETY: The bindings run on the main thread, with an entry settings object, whose Document is live.
    let entry_document = unsafe { CppDocument::from_raw(web_dom_document_entry_document()) };

    // 4. If document's origin is not same origin to entryDocument's origin, then throw a "SecurityError"
    //    DOMException.
    if !dom_bindings::document_origin(cx, document.cell()).is_same_origin(&entry_document.origin()) {
        return Err(dom_exception(
            "SecurityError",
            "Document.origin() not the same as entryDocument's.",
        ));
    }

    // 5. If document has an active parser whose script nesting level is greater than 0, then return document.
    // NOTE: This basically causes document.open() to be ignored when it's called in an inline script found during
    //       parsing, while still letting it have an effect when called from a non-parser task such as a timer
    //       callback or event handler.
    // NB: LibWeb checks the parser associated with document.
    // SAFETY: The stack keeps the parser.
    let parser = unsafe { dom_bindings::document_parser(cx, document.cell()) };
    if parser.is_some_and(|parser| parser.script_nesting_level() > 0) {
        return Ok(*document);
    }

    // 6. Similarly, if document's unload counter is greater than 0, then return document.
    // NOTE: This basically causes document.open() to be ignored when it's called from a beforeunload, pagehide, or
    //       unload event handler while the Document is being unloaded.
    if dom_bindings::document_unload_counter(cx, document.cell()) > 0 {
        return Ok(*document);
    }

    // 7. If document's active parser was aborted is true, then return document.
    // NOTE: This notably causes document.open() to be ignored if it is called after a navigation has started, but
    //       only during the initial parse. See issue #4723 for more background.
    if dom_bindings::document_active_parser_was_aborted(cx, document.cell()) {
        return Ok(*document);
    }

    // 8. If document's node navigable is non-null and document's node navigable's ongoing navigation is a navigation
    //    ID, then stop loading document's node navigable.
    // AD-HOC: Inform the navigation API about aborting navigation in document's node navigable first, even when its
    //         ongoing navigation is not a navigation ID, so a same-document navigate event is aborted too.
    //         See https://github.com/whatwg/html/pull/13321
    if let Some(navigable) = dom_bindings::document_node_navigable(cx, document.cell()) {
        let navigable = navigable.as_ptr();
        // SAFETY: The navigable is live, and the bindings run on the main thread.
        unsafe {
            web_html_navigable_inform_the_navigation_api_about_aborting_navigation(navigable);
            if web_html_navigable_ongoing_navigation_is_navigation_id(navigable) {
                CppNavigable::from_raw(navigable).stop_loading();
            }
        }
    }

    // 9. For each shadow-including inclusive descendant node of document, erase all event listeners and handlers
    //    given node.
    dom_bindings::erase_all_event_listeners_and_handlers_of_shadow_including_inclusive_descendants(cx, document.cell());

    // 10. If document is the associated Document of document's relevant global object, then erase all event
    //     listeners and handlers given document's relevant global object.
    // SAFETY: The node is a live document, and the bindings run on the main thread.
    unsafe {
        web_dom_document_erase_all_event_listeners_and_handlers_of_relevant_global_object_if_associated(
            document_pointer,
        );
    }

    // 11. If document has an active parser, then abort that parser.
    // SAFETY: The stack keeps the parser.
    if let Some(active_parser) = unsafe { dom_bindings::document_active_parser(cx, document.cell()) } {
        active_parser.abort();
    } else {
        // AD-HOC: The parser of a document that a navigation loads is created once there's input for it, rather than
        //         along with the document, so it may not exist yet. Abort it before it exists: Drop its pending start,
        //         and never create it.
        // SAFETY: The node is a live document, and the bindings run on the main thread.
        unsafe { web_dom_document_abort_pending_navigation_parser_for_open(document_pointer) };
    }

    // 12. Replace all with null within document.
    dom_bindings::replace_all(cx, document.cell(), None);

    // https://w3c.github.io/editing/docs/execCommand/#state-override
    // When document.open() is called and a document's singleton objects are all replaced by new instances of those
    // objects, editing state associated with that document (including the CSS styling flag, default single-line
    // container name, and any state overrides or value overrides) must be reset.
    dom_bindings::document_reset_editing_state_for_open(cx, document.cell());

    // 13. If document is fully active, then:
    if dom_bindings::document_is_fully_active(cx, document.cell()) {
        // NB: LibWeb runs these steps, see Document::run_the_url_and_history_update_steps_for_open().
        // 1. Let newURL be a copy of entryDocument's URL.
        // 2. If entryDocument is not document, then set newURL's fragment to null.
        // 3. Run the URL and history update steps with document and newURL.
        // SAFETY: The documents are live, and the bindings run on the main thread.
        unsafe {
            web_dom_document_run_the_url_and_history_update_steps_for_open(document_pointer, entry_document.as_ptr());
        };
    }

    // AD-HOC: Record that this document was an initial about:blank before document.open() cleared the flag, so the
    //         Navigation API can keep entries and events disabled.
    if dom_bindings::document_is_initial_about_blank(cx, document.cell()) {
        // SAFETY: The node is a live document, and the bindings run on the main thread.
        unsafe { web_dom_document_set_was_initial_about_blank_opened(document_pointer) };
    }

    // 14. Set document's is initial about:blank to false.
    dom_bindings::document_set_is_initial_about_blank(cx, document.cell(), false);

    // 15. If document's iframe load in progress flag is set, then set document's mute iframe load flag.
    // AD-HOC: Other engines only skip the load of a document opened during its iframe load, so opening it again
    //         later unmutes it. See https://github.com/whatwg/html/issues/4292
    dom_bindings::set_document_open_flag(
        cx,
        document.cell(),
        DOCUMENT_OPEN_MUTE_IFRAME_LOAD,
        dom_bindings::document_has_open_flag(cx, document.cell(), DOCUMENT_OPEN_IFRAME_LOAD_IN_PROGRESS),
    );

    // 16. Set document to no-quirks mode.
    // SAFETY: The node is a live document, and the bindings run on the main thread.
    unsafe { web_dom_document_set_no_quirks_mode(document_pointer) };

    // INTEROP: The HTML Standard says the document open steps do not affect whether a Document is ready for post-load
    //          tasks. Blink and WebKit reset their corresponding frame load-completion state, while Gecko marks the
    //          document loader as opened but not loaded. Reset our load gating flag for the replacement contents too.
    //          Blink only treats document.open() as part of a load when the parent document still has to fire
    //          its load event, so keep the flag when the container's document has already fired its load event:
    //          nothing waits on the replacement contents then, and a later load of an ancestor must not wait on
    //          them either. The replacement contents still fire a load event of their own, so a document that is
    //          reopened in turn below them is part of their load.
    // SAFETY: The node is a live document, and the bindings run on the main thread.
    unsafe { web_dom_document_reset_load_completion_for_open(document_pointer) };

    // INTEROP: The HTML Standard does not reset the page showing flag in the document open steps. Browsers allow a
    //          completed Document to be reopened and complete loading again, so mark the replaced contents as no longer
    //          showing without firing pagehide or otherwise unloading the Document.
    // SAFETY: The node is a live document, and the bindings run on the main thread.
    unsafe { web_dom_document_set_page_showing(document_pointer, false) };

    // INTEROP: Cancel completion of the parser that document.open() is about to replace.
    dom_bindings::document_cancel_parser_completion_for_open(cx, document.cell());

    // INTEROP: The HTML Standard leaves discarding pending scripts unspecified. Blink and WebKit discard their
    //          parser script runner's pending parsing-blocking and deferred scripts when replacing the parser, and
    //          Gecko cancels pending parser script loads when terminating the parser. Stop discarded scripts from
    //          delaying the replacement document's load event before removing them from the parser's queues.
    dom_bindings::document_discard_pending_scripts_for_open(cx, document.cell());

    // 17. Create an HTML parser whose allow declarative shadow roots is document's allow declarative shadow roots, and
    //     associate it with document. This is a script-created parser (meaning that it can be closed by the
    //     document.open() and document.close() methods, and that the tokenizer will wait for an explicit call to
    //     document.close() before emitting an end-of-file token). The encoding confidence is irrelevant.
    // SAFETY: The stack keeps the parser.
    let parser = unsafe { dom_bindings::document_create_script_created_parser(cx, document.cell()) };

    // 18. Set the insertion point to point at just before the end of the input stream (which at this point will be
    //     empty).
    parser.update_insertion_point();

    // 19. Update the current document readiness of document to "loading".
    // NOTE: This causes a readystatechange event to fire, but the event is actually unobservable to author code,
    //       because of the previous step which erased all event listeners and handlers that could observe it.
    dom_bindings::document_update_the_current_document_readiness(cx, document.cell(), DocumentReadyState::Loading);

    // INTEROP: The HTML Standard leaves the during-loading navigation ID for WebDriver BiDi null for the contents that
    //          document.open() loads. Other engines report the load of the contents as a navigation of its own.
    // SAFETY: The node is a live document, and the bindings run on the main thread.
    unsafe { web_dom_document_set_navigation_id_for_webdriver_bidi_for_open(document_pointer) };

    // 20. Return document.
    Ok(*document)
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-document-open-window
pub(crate) fn open_window(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    url: UsvString,
    name: Utf16String,
    features: Utf16String,
) -> WebIdlResult<Option<CppInterface>> {
    // 1. If this is not fully active, then throw an "InvalidAccessError" DOMException.
    if !dom_bindings::document_is_fully_active(cx, this.cell()) {
        return Err(dom_exception(
            "InvalidAccessError",
            "Cannot perform open on a document that isn't fully active.",
        ));
    }

    // 2. Return the result of running the window open steps with url, name, and features.
    let (window_proxy, _) = window_open_steps(cx.vm(), url.as_utf16_string(), &name, &features)?;
    // SAFETY: The WindowProxy is live, or null.
    Ok(unsafe { window_proxy_in_realm(cx, window_proxy) })
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-document-close
pub(crate) fn close(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // 1. If this is an XML document, then throw an "InvalidStateError" DOMException.
    if is_in_xml_document(this) {
        return Err(dom_exception("InvalidStateError", "close() called on XML document."));
    }

    // 2. If this's throw-on-dynamic-markup-insertion counter is greater than zero, then throw an "InvalidStateError"
    //    DOMException.
    if dom_bindings::document_throw_on_dynamic_markup_insertion_counter(cx, this.cell()) > 0 {
        return Err(dom_exception(
            "InvalidStateError",
            "throw-on-dynamic-markup-insertion-counter greater than zero.",
        ));
    }

    // 3. If there is no script-created parser associated with this, then return.
    // NB: LibWeb also returns where the input stream of the parser is closed.
    // SAFETY: The stack keeps the parser.
    let Some(parser) = (unsafe { dom_bindings::document_parser(cx, this.cell()) }) else {
        return Ok(());
    };
    if !parser.is_script_created() || parser.is_input_stream_closed() {
        return Ok(());
    }

    // 4. Insert an explicit "EOF" character at the end of the parser's input stream.
    parser.insert_eof();

    // 5. If this's pending parsing-blocking script is not null, then return.
    // NB: LibWeb runs the end once parsing stops.
    if dom_bindings::document_has_pending_parsing_blocking_script(cx, this.cell()) {
        parser.run_the_end_when_parsing_stops();
        return Ok(());
    }

    // 6. Run the tokenizer, processing resulting tokens as they are emitted, and stopping when the tokenizer reaches
    //    the explicit "EOF" character or spins the event loop.
    parser.run(false);

    // INTEROP: Running the tokenizer can invoke author code which calls document.open(), replacing the parser.
    //          Blink, WebKit, and Gecko detach or terminate the old parser in this case, so do not attach its
    //          completion callback to the replacement parser.
    // SAFETY: The stack keeps the parser.
    if unsafe { dom_bindings::document_parser(cx, this.cell()) } != Some(parser) {
        return Ok(());
    }

    // NB: Running the tokenizer may have paused on a blocking script, from document.write() in an inline script for
    //     example. An SVG script that the parser is executing keeps the parser paused, so it tokenized nothing; the
    //     outermost invocation of the parser reaches the explicit "EOF" character once that script is done.
    if dom_bindings::document_has_pending_parsing_blocking_script(cx, this.cell()) || parser.is_paused() {
        parser.run_the_end_when_parsing_stops();
        return Ok(());
    }

    parser.run_the_end();
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#document-write-steps
fn run_the_document_write_steps(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    text: &MarkedVec<'_, TrustedHTMLOrDOMString>,
    is_writeln: bool,
    sink: &str,
) -> WebIdlResult<()> {
    let values = || (0..text.len()).map(|index| text.get(index).expect("the index is in range"));

    // 1. Let string be the empty string.
    let mut string = Vec::new();

    // 2. Let isTrusted be false if text contains a string; otherwise true.
    let is_trusted = values().all(|value| matches!(value, TrustedHTMLOrDOMString::TrustedHTML(_)));

    // 3. For each value of text:
    for value in values() {
        match value {
            // 1. If value is a TrustedHTML object, then append value's associated data to string.
            TrustedHTMLOrDOMString::TrustedHTML(value) => string.extend_from_slice(&value.data().to_utf16()),
            // 2. Otherwise, append value to string.
            TrustedHTMLOrDOMString::DOMString(value) => string.extend_from_slice(&value.to_utf16()),
        }
    }
    let mut string = Utf16String::from_utf16(&string);

    // 4. If isTrusted is false, set string to the result of invoking the Get Trusted Type compliant string algorithm
    //    with TrustedHTML, this's relevant global object, string, sink, and "script".
    if !is_trusted {
        string = get_trusted_type_compliant_string_for_script(
            this,
            cx,
            TrustedTypeName::TrustedHTML,
            TrustedTypeOrString::String(string),
            sink,
        )?;
    }

    let document = this;

    // 5. If lineFeed is true, append U+000A LINE FEED to string.
    if is_writeln {
        let mut units = string.to_utf16().into_owned();
        units.push(u16::from(b'\n'));
        string = Utf16String::from_utf16(&units);
    }

    // 6. If document is an XML document, then throw an "InvalidStateError" DOMException.
    if is_in_xml_document(document) {
        return Err(dom_exception("InvalidStateError", "write() called on XML document."));
    }

    // 7. If document's throw-on-dynamic-markup-insertion counter is greater than 0, then throw an "InvalidStateError"
    //    DOMException.
    if dom_bindings::document_throw_on_dynamic_markup_insertion_counter(cx, document.cell()) > 0 {
        return Err(dom_exception(
            "InvalidStateError",
            "throw-on-dynamic-markup-insertion-counter greater than zero.",
        ));
    }

    // 8. If document's active parser was aborted is true, then return.
    if dom_bindings::document_active_parser_was_aborted(cx, document.cell()) {
        return Ok(());
    }

    // AD-HOC: The document write steps don't bound recursive parser invocations. Limit nested writes so a script
    //         can't keep writing itself indefinitely, and suppress further writes until the outermost call returns.
    const MAXIMUM_WRITE_DEPTH: u8 = 21;
    let (depth, limit_reached) = dom_bindings::document_write_depth(cx, document.cell());
    if depth >= MAXIMUM_WRITE_DEPTH || limit_reached {
        dom_bindings::set_document_write_depth(cx, document.cell(), depth, true);
        return Ok(());
    }
    dom_bindings::set_document_write_depth(cx, document.cell(), depth + 1, limit_reached);
    let result = run_the_document_write_steps_from_step_9(document, cx, &string);
    let (depth, limit_reached) = dom_bindings::document_write_depth(cx, document.cell());
    let depth = depth - 1;
    dom_bindings::set_document_write_depth(cx, document.cell(), depth, limit_reached && depth != 0);
    result
}

/// Steps 9 to 11 of the document write steps, which LibWeb runs within the limit of nested writes.
fn run_the_document_write_steps_from_step_9(
    document: &DomNode,
    cx: &BrandedCallContext<'_>,
    string: &Utf16String,
) -> WebIdlResult<()> {
    // 9. If the insertion point is undefined, then:
    // SAFETY: The stack keeps the parser.
    let parser = unsafe { dom_bindings::document_parser(cx, document.cell()) };
    if !parser.is_some_and(DocumentParser::is_insertion_point_defined) {
        // 1. If document's unload counter is greater than 0 or document's ignore-destructive-writes counter is greater
        //    than 0, then return.
        if dom_bindings::document_unload_counter(cx, document.cell()) > 0
            || dom_bindings::document_ignore_destructive_writes_counter(cx, document.cell()) > 0
        {
            return Ok(());
        }

        // 2. Run the document open steps with document.
        document_open_steps(document, cx)?;
    }

    // 10. Insert string into the input stream just before the insertion point.
    // SAFETY: The stack keeps the parser.
    let parser = unsafe { dom_bindings::document_parser(cx, document.cell()) }
        .expect("a document with an insertion point has a parser");
    parser.insert_input_at_insertion_point(string);

    // 11. If document's pending parsing-blocking script is null, then have the HTML parser process string, one code
    //     point at a time, processing resulting tokens as they are emitted, and stopping when the tokenizer reaches
    //     the insertion point or when the processing of the tokenizer is aborted by the tree construction stage (this
    //     can happen if a script end tag token is emitted by the tokenizer).
    if !dom_bindings::document_has_pending_parsing_blocking_script(cx, document.cell()) {
        parser.run(true);
    }
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-document-write
pub(crate) fn write(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    text: MarkedVec<'_, TrustedHTMLOrDOMString>,
) -> WebIdlResult<()> {
    // The document.write(...text) method steps are to run the document write steps with this, text, false, and
    // "Document write".
    run_the_document_write_steps(this, cx, &text, false, "Document write")
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-document-writeln
pub(crate) fn writeln(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    text: MarkedVec<'_, TrustedHTMLOrDOMString>,
) -> WebIdlResult<()> {
    // The document.writeln(...text) method steps are to run the document write steps with this, text, true, and
    // "Document writeln".
    run_the_document_write_steps(this, cx, &text, true, "Document writeln")
}

/// https://w3c.github.io/editing/docs/execCommand/#execcommand()
pub(crate) fn exec_command(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    command_id: Utf16String,
    _show_ui: bool,
    value: TrustedHTMLOrDOMString,
) -> WebIdlResult<bool> {
    let compliant_value = |is_insert_html: bool| {
        let value = TrustedTypeOrString::from(value);
        if !is_insert_html {
            return Ok(value.stringified());
        }
        get_trusted_type_compliant_string_for_script(
            this,
            cx,
            TrustedTypeName::TrustedHTML,
            value,
            "Document execCommand",
        )
    };
    match exec_command::exec_command(cx, this.cell(), &command_id, compliant_value) {
        Ok(result) => Ok(result),
        Err(ExecCommandError::NotAnHtmlDocument) => Err(not_an_html_document("execCommand")),
        Err(ExecCommandError::Value(exception)) => Err(exception),
    }
}

/// The "InvalidStateError" DOMException that the method `method` throws on a document that is not an HTML document.
fn not_an_html_document(method: &str) -> Exception {
    dom_exception(
        "InvalidStateError",
        &format!("{method} is only supported on HTML documents"),
    )
}

fn query_command(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    which: QueryCommand,
    command_id: &Utf16String,
    method: &str,
) -> WebIdlResult<bool> {
    exec_command::query_command(cx, this.cell(), which, command_id).map_err(|_| not_an_html_document(method))
}

/// https://w3c.github.io/editing/docs/execCommand/#querycommandenabled()
pub(crate) fn query_command_enabled(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    command_id: Utf16String,
) -> WebIdlResult<bool> {
    query_command(this, cx, QueryCommand::Enabled, &command_id, "queryCommandEnabled")
}

/// https://w3c.github.io/editing/docs/execCommand/#querycommandindeterm()
pub(crate) fn query_command_indeterm(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    command_id: Utf16String,
) -> WebIdlResult<bool> {
    query_command(this, cx, QueryCommand::Indeterm, &command_id, "queryCommandIndeterm")
}

/// https://w3c.github.io/editing/docs/execCommand/#querycommandstate()
pub(crate) fn query_command_state(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    command_id: Utf16String,
) -> WebIdlResult<bool> {
    query_command(this, cx, QueryCommand::State, &command_id, "queryCommandState")
}

/// https://w3c.github.io/editing/docs/execCommand/#querycommandsupported()
pub(crate) fn query_command_supported(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    command_id: Utf16String,
) -> WebIdlResult<bool> {
    query_command(this, cx, QueryCommand::Supported, &command_id, "queryCommandSupported")
}

/// https://w3c.github.io/editing/docs/execCommand/#querycommandvalue()
pub(crate) fn query_command_value(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    command_id: Utf16String,
) -> WebIdlResult<Utf16String> {
    exec_command::query_command_value(cx, this.cell(), &command_id)
        .map_err(|_| not_an_html_document("queryCommandValue"))
}

/// https://w3c.github.io/pointerlock/#dom-document-exitpointerlock
pub(crate) fn exit_pointer_lock(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    crate::pointer_lock::exit_pointer_lock_of_document(cx.vm(), *this);
    Ok(())
}

/// https://fullscreen.spec.whatwg.org/#dom-document-exitfullscreen
pub(crate) fn exit_fullscreen(this: &DomNode, cx: &BrandedCallContext<'_>, promise: StoredPromise) -> WebIdlResult<()> {
    let document = document_of(cx.vm(), this.cell());
    fullscreen::exit_fullscreen(cx.vm(), &document, Some(promise), None);
    Ok(())
}

/// https://fullscreen.spec.whatwg.org/#dom-document-webkitexitfullscreen
pub(crate) fn webkit_exit_fullscreen(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    let document = document_of(cx.vm(), this.cell());
    fullscreen::exit_fullscreen(cx.vm(), &document, None, None);
    Ok(())
}

/// https://w3c.github.io/picture-in-picture/#dom-document-exitpictureinpicture
pub(crate) fn exit_picture_in_picture(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    promise: StoredPromise,
) -> WebIdlResult<()> {
    let promise = promise.raw();
    // SAFETY: The node is a live document, and the promise is live.
    unsafe { web_dom_document_exit_picture_in_picture(document_ptr(this), promise.as_ptr().cast()) };
    Ok(())
}

/// https://w3c.github.io/selection-api/#dom-document-getselection
pub(crate) fn get_selection(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<Selection>>> {
    // SAFETY: The node is a live document.
    let selection = unsafe { web_dom_document_object(document_ptr(this), DocumentObject::Selection) };
    if selection.is_null() {
        return Ok(None);
    }
    // SAFETY: LibWeb returns the cell of a live Selection.
    Ok(Some(unsafe { cell_from_abi(selection) }))
}

/// https://dom.spec.whatwg.org/#dom-document-document
pub(crate) fn construct(cx: &BrandedCallContext<'_>) -> WebIdlResult<DomNode> {
    // NB: C++ creates the document, with the Window of the current realm as its relevant global object.
    let window = window_from_global_object(cx.realm().global_object())
        .expect("Document is exposed only to Window, so the current global object is a Window");
    // SAFETY: The Window is live.
    let document = unsafe { web_dom_document_create_for_constructor(window.as_ptr()) };
    // SAFETY: LibWeb returns a live Document.
    let document = unsafe { DomNode::from_ptr(document) }.expect("LibWeb creates the document");

    // The new Document() constructor steps are to set this’s origin to the origin of current global object’s
    // associated Document.
    let origin = dom_bindings::document_origin(cx, window.associated_document().cell());
    dom_bindings::set_document_origin(cx, document.cell(), origin);
    Ok(document)
}

/// (ParseHTMLUnsafeOptions or TrustedHTMLParserOptions), which the IDL of Document.parseHTMLUnsafe() names without a
/// typedef.
pub(crate) enum ParseHTMLUnsafeOptionsOrTrustedHTMLParserOptions {
    ParseHTMLUnsafeOptions(ParseHTMLUnsafeOptions),
    TrustedHTMLParserOptions(Ref<TrustedHTMLParserOptions>),
}

/// A new Document for parseHTML() and parseHTMLUnsafe(), whose content type is "text/html" and whose allow
/// declarative shadow roots is true.
fn create_document_for_parse_html(settings_object: &CppEnvironmentSettingsObject) -> DomNode {
    // SAFETY: The settings object is live, and the bindings run on the main thread.
    let document = unsafe { web_dom_document_create_for_parse_html(settings_object.as_ptr()) };
    // SAFETY: LibWeb returns a new live Document.
    node_of(unsafe { document.as_ref() })
}

pub(crate) fn set_origin_for_parse_html(cx: &BrandedCallContext<'_>, document: &DomNode) {
    let window =
        window_from_global_object(cx.realm().global_object()).expect("this's relevant global object is a Window");
    let origin = dom_bindings::document_origin(cx, window.associated_document().cell());
    dom_bindings::set_document_origin(cx, document.cell(), origin);
}

// https://html.spec.whatwg.org/multipage/parsing.html#parse-html-from-a-string
fn parse_html_from_a_string(document: &DomNode, html: &Utf16String, sanitizer_config: Option<SanitizerConfiguration>) {
    let configuration = sanitizer_config.map(Box::new);
    // SAFETY: The document is live, and the bindings run on the main thread.
    unsafe { web_dom_document_parse_html_from_a_string(document.cell(), html.raw_identity(), configuration) }
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-parsehtmlunsafe
pub(crate) fn parse_html_unsafe(
    cx: &BrandedCallContext<'_>,
    html: TrustedHTMLOrDOMString,
    options: ParseHTMLUnsafeOptionsOrTrustedHTMLParserOptions,
) -> WebIdlResult<DomNode> {
    // NB: The realm of the call is the current realm, and the global object of its settings object is the current
    //     global object, in the principal realm.
    let settings_object = relevant_settings_object(cx.realm().global_object());
    let global = settings_object.global_object();

    // 1. Let (compliantHTML, compliantOptions) be the result of invoking the get trusted type compliant input algorithm
    //    with the current global object, html, options, and "Document parseHTMLUnsafe".
    // NB: A ParseHTMLUnsafeOptions has no runScripts member, which these algorithms read with default false.
    let options = match options {
        ParseHTMLUnsafeOptionsOrTrustedHTMLParserOptions::ParseHTMLUnsafeOptions(options) => {
            SetHTMLUnsafeOptionsOrTrustedHTMLParserOptions::SetHTMLUnsafeOptions(SetHTMLUnsafeOptions {
                sanitizer: options.sanitizer,
                run_scripts: false,
            })
        }
        ParseHTMLUnsafeOptionsOrTrustedHTMLParserOptions::TrustedHTMLParserOptions(trusted_options) => {
            SetHTMLUnsafeOptionsOrTrustedHTMLParserOptions::TrustedHTMLParserOptions(trusted_options)
        }
    };
    let (compliant_html, compliant_options) = get_trusted_type_compliant_input(
        cx.vm(),
        global,
        html,
        options,
        "Document parseHTMLUnsafe",
        DocumentType::Html,
        true,
    )?;

    // 2. Let document be a new Document, whose content type is "text/html" and origin is this's relevant global
    //    object's associated Document's origin.
    // NOTE: Since document does not have a browsing context, scripting is disabled.
    // 3. Set document's allow declarative shadow roots to true.
    // NB: This sets the origin after parsing, as LibWeb always has.
    let document = create_document_for_parse_html(&settings_object);

    // 4. Let sanitizerConfig be the result of getting a sanitizer config from options given compliantOptions and
    //    false.
    let sanitizer_options = match compliant_options {
        SetHTMLUnsafeOptionsOrTrustedHTMLParserOptions::SetHTMLUnsafeOptions(options) => {
            SanitizerOptions::Dictionary(options.sanitizer)
        }
        SetHTMLUnsafeOptionsOrTrustedHTMLParserOptions::TrustedHTMLParserOptions(trusted_options) => {
            SanitizerOptions::Trusted(trusted_options)
        }
    };
    let sanitizer_config = get_a_sanitizer_config_from_options(&sanitizer_options, false)?;

    // 5. Parse HTML from a string given document, compliantHTML, and sanitizerConfig.
    parse_html_from_a_string(&document, &compliant_html, sanitizer_config);

    set_origin_for_parse_html(cx, &document);

    // 6. Return document.
    Ok(document)
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-parsehtml
pub(crate) fn parse_html(
    cx: &BrandedCallContext<'_>,
    html: Utf16String,
    options: SetHTMLOptions,
) -> WebIdlResult<DomNode> {
    // NB: The global object of the realm of the call is this's relevant global object.
    let settings_object = relevant_settings_object(cx.realm().global_object());

    // 1. Let document be a new Document, whose content type is "text/html" and origin is this's relevant global
    //    object's associated Document's origin.
    // NOTE: Since document does not have a browsing context, scripting is disabled.
    // 2. Set document's allow declarative shadow roots to true.
    let document = create_document_for_parse_html(&settings_object);
    set_origin_for_parse_html(cx, &document);

    // 3. Let sanitizerConfig be the result of getting a sanitizer config from options given options and true.
    let sanitizer_config =
        get_a_sanitizer_config_from_options(&SanitizerOptions::Dictionary(Some(options.sanitizer)), true)?;

    // 4. Assert: sanitizerConfig is non-null.
    // NOTE: The sanitizer member of SetHTMLOptions defaults to "default".
    assert!(
        sanitizer_config.is_some(),
        "a SetHTMLOptions always has a sanitizer config"
    );

    // 5. Parse HTML from a string given document, html, and sanitizerConfig.
    parse_html_from_a_string(&document, &html, sanitizer_config);

    // 6. Return document.
    Ok(document)
}

/// # Safety
///
/// `document` must be a live Document, and the call made on the main thread.
#[unsafe(no_mangle)]
unsafe extern "C" fn web_dom_document_ancestor_origins_list_creation_steps(document: *mut c_void) -> *mut c_void {
    // SAFETY: Guaranteed by the caller.
    let document = unsafe { CppDocument::from_raw(document) };
    cell_into_abi(document.ancestor_origins_list_creation_steps(Vm::of_this_thread()))
}

/// What LibWeb lends create_and_initialize() of the navigation params and their document initialization.
/// NB: Laid out as DocumentInitializationABI in DOM/Document.cpp.
#[repr(C)]
pub struct DocumentInitializationAbi<'a> {
    unsafe_navigation_start_time: Option<&'a f64>,
    creation_url: &'a RustUrl,
    about_base_url: Option<&'a RustUrl>,
    referrer: Option<&'a RustUrl>,
    origin: &'a FfiOrigin,
    /// A list that LibWeb hands over.
    internal_ancestor_origin_objects_list: NonNull<OriginList>,
    /// A reference that LibWeb hands over, or null.
    fetch_timing_info: *mut c_void,
    /// Its content type is a string that LibWeb hands over.
    body_info: ResponseBodyInfoAbi,
    /// Null if the document reuses a window.
    cross_origin_isolation_mode_of_new_window: Option<&'a CrossOriginIsolationMode>,
    sandboxing_flags: SandboxingFlagSet,
    redirect_count: u16,
    navigation_timing_type: u8,
    agent_cluster_is_origin_keyed: bool,
    text_directive_user_activation: bool,
}

/// https://html.spec.whatwg.org/multipage/document-lifecycle.html#initialise-the-document-object
///
/// # Safety
///
/// The members of `initialization` must be as DocumentInitializationAbi says, and valid for the call.
unsafe fn create_and_initialize(
    vm: &Vm,
    is_html_document: bool,
    content_type: Utf16FlyString,
    navigation_params: &CppNavigationParams,
    browsing_context: Option<BrowsingContextRef>,
    window_to_reuse: Option<CppWindow>,
    initialization: DocumentInitializationAbi<'_>,
) -> CppDocument {
    // 1. Let unsafeNavigationStartTime be the unsafe shared current time.
    // AD-HOC: Taken before navigable's active document unloads, as the document is created after that.
    let unsafe_navigation_start_time = initialization
        .unsafe_navigation_start_time
        .copied()
        .unwrap_or_else(unsafe_shared_current_time);

    // 2. Let navigable be navigationParams's navigable.
    let navigable = navigation_params
        .navigable()
        .expect("a document is created for a navigable");

    // 3. Let browsingContext be the result of obtaining a browsing context to use for a navigation response given
    //    navigationParams.
    // NB: The navigation obtained the browsing context during population.

    // 4. Let permissionsPolicy be the result of creating a permissions policy from a response given navigable's
    //    container, navigationParams's origin, and navigationParams's response.
    // 5. Let creationURL be navigationParams's response's URL.
    // 6. If navigationParams's request is non-null, then set creationURL to navigationParams's request's current URL.
    // NB: These steps ran when navigationParams's initialization was prepared.
    // SAFETY: Guaranteed by the caller.
    let creation_url = unsafe { initialization.creation_url.to_url() };

    // 7. Let fetchTimingInfo be null.
    // 8. If navigationParams's fetch controller is not null, then set fetchTimingInfo to the result of extracting the
    //    full timing info from navigationParams's fetch controller.
    // SAFETY: Guaranteed by the caller.
    let fetch_timing_info = (!initialization.fetch_timing_info.is_null())
        .then(|| unsafe { CppFetchTimingInfo::adopt(initialization.fetch_timing_info) });

    // 9. Let window be null.
    // 10. If browsingContext's active document's is initial about:blank is true, and browsingContext's active
    //     document's origin is same origin-domain with navigationParams's origin, then set window to browsingContext's
    //     active window.
    // NB: These steps ran when navigationParams was prepared.
    let window = if let Some(window) = window_to_reuse {
        // AD-HOC: The spec leaves the reused window's environment settings object with the creation URL of the initial
        //         about:blank document, so CookieStore and the Clients API would see about:blank in place of the URL of
        //         the document that replaced it. See https://github.com/whatwg/html/issues/2456
        window
            .relevant_settings_object()
            .core()
            .set_creation_url(creation_url.clone());
        window
    }
    // 11. Otherwise:
    else {
        // 1. Let oacHeader be the result of getting a structured field value given `Origin-Agent-Cluster` and "item"
        //    from navigationParams's response's header list.
        // 2. Let requestsOAC be true if oacHeader is not null and oacHeader[0] is the boolean true; otherwise false.
        // 3. If navigationParams's reserved environment is a non-secure context, then set requestsOAC to false.
        // 4. Let agent be the result of obtaining a similar-origin window agent given navigationParams's origin,
        //    browsingContext's group, and requestsOAC.
        // NB: These steps ran when navigationParams's initialization was prepared.

        // 5. Let realmExecutionContext be the result of creating a new realm given agent and the following
        //    customizations:
        //    - For the global object, create a new Window object.
        //    - For the global this binding, use browsingContext's WindowProxy object.
        let window_proxy = browsing_context
            .and_then(BrowsingContextRef::window_proxy)
            .expect("the navigation obtained a browsing context, which has a WindowProxy");
        let cross_origin_isolation_mode = *initialization
            .cross_origin_isolation_mode_of_new_window
            .expect("the document has a new window");
        // SAFETY: The new Window is live, and the browsing context keeps its WindowProxy alive.
        let realm_execution_context = unsafe {
            create_a_new_javascript_realm(
                vm,
                cross_origin_isolation_mode == CrossOriginIsolationMode::None,
                create_window(),
                Some(window_proxy),
            )
        };

        // 6. Set window to the global object of realmExecutionContext's Realm component.
        let window = window_from_global_object(realm_execution_context.realm().global_object())
            .expect("the global object of the realm is a Window");

        // 7. Let topLevelCreationURL be creationURL.
        // 8. Let topLevelOrigin be navigationParams's origin.
        // 9. If navigable's container is not null:
        //    1. Let parentEnvironment be navigable's container's relevant settings object.
        //    2. Set topLevelCreationURL to parentEnvironment's top-level creation URL.
        //    3. Set topLevelOrigin to parentEnvironment's top-level origin.
        // NB: These steps ran when navigationParams's initialization was prepared.

        // 10. Set up a window environment settings object with creationURL, realmExecutionContext, navigationParams's
        //     reserved environment, topLevelCreationURL, and topLevelOrigin.
        // SAFETY: The realm execution context is that of the new Window.
        unsafe {
            navigation_params.set_up_a_window_environment_settings_object(realm_execution_context.as_non_null().cast());
        };
        window
    };
    let settings = window.relevant_settings_object();

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#set-up-a-window-environment-settings-object
    // 4.1. Set settings object's id to reservedEnvironment's id, target browsing context to reservedEnvironment's
    //      target browsing context, and active service worker to reservedEnvironment's active service worker.
    // 5. Otherwise, set settings object's id to a new unique opaque string, settings object's target browsing context
    //    to null, and settings object's active service worker to null.
    // https://w3c.github.io/ServiceWorker/#control-and-use-window-client
    // NOTE: For an initial replacement navigation, the initial window client that was created when the browsing context
    //       was created is reused, but the active service worker is determined by the same behavior as above.
    // NB: The Hub holds the reserved environment's active service worker, and names it for either window.
    navigation_params.set_active_service_worker(&settings);

    settings
        .core()
        .set_agent_cluster_is_origin_keyed(initialization.agent_cluster_is_origin_keyed);

    // 12. Let loadTimingInfo be a new document load timing info.
    // NB: Steps 15 and 16 run before document is created, as document copies loadTimingInfo.
    let mut load_timing_info = DocumentLoadTimingInfo {
        // 15. If fetchTimingInfo is not null, then set loadTimingInfo's navigation start time to fetchTimingInfo's
        //     start time.
        navigation_start_time: if let Some(fetch_timing_info) = &fetch_timing_info {
            fetch_timing_info.read().start_time
        }
        // 16. Otherwise, set loadTimingInfo's navigation start time to the result of coarsening
        //     unsafeNavigationStartTime given window's relevant settings object's cross-origin isolated capability.
        else {
            coarsen_time(
                unsafe_navigation_start_time,
                settings.cross_origin_isolated_capability(),
            )
        },
        ..DocumentLoadTimingInfo::default()
    };

    let response = navigation_params.response().describe_without_body();
    let header_list = response.header_list.borrow();

    // 13. Let document be a new Document, with
    //     type: type
    //     content type: contentType
    //     origin: navigationParams's origin
    //     browsing context: browsingContext
    //     policy container: navigationParams's policy container
    //     permissions policy: permissionsPolicy
    //     active sandboxing flag set: navigationParams's final sandboxing flag set
    //     opener policy: navigationParams's cross-origin opener policy
    //     load timing info: loadTimingInfo
    //     was created via cross-origin redirects: true if navigationParams's response's redirect taint is not
    //     "same-origin"; otherwise false
    //     during-loading navigation ID for WebDriver BiDi: navigationParams's id
    //     URL: creationURL
    //     current document readiness: "loading"
    //     about base URL: navigationParams's about base URL
    //     allow declarative shadow roots: true
    //     custom element registry: A new CustomElementRegistry object.
    let document = CppDocument::create_in_window(&window, is_html_document);
    let main_thread = on_main_thread(vm);
    dom_bindings::set_document_content_type(main_thread, document.cell(), content_type);
    // SAFETY: Guaranteed by the caller.
    document.set_origin(unsafe { initialization.origin.to_origin() });
    // SAFETY: The navigable of navigation params is an HTML::LocalNavigable.
    let local_navigable = unsafe { navigable.as_navigable_ref().as_local_unchecked() };
    dom_bindings::set_document_navigable_awaiting_activation(main_thread, document.cell(), local_navigable);
    // SAFETY: The document and the navigation params are live.
    unsafe { web_dom_document_initialize_from_navigation_params(document.as_ptr(), navigation_params.as_ptr()) };
    dom_bindings::set_document_active_sandboxing_flag_set(
        main_thread,
        document.cell(),
        initialization.sandboxing_flags,
    );
    dom_bindings::set_document_was_created_via_cross_origin_redirects(
        main_thread,
        document.cell(),
        response.redirect_taint != RedirectTaint::SameOrigin,
    );
    // SAFETY: Guaranteed by the caller.
    let about_base_url = initialization.about_base_url.map(|url| unsafe { url.to_url() });
    dom_bindings::set_document_about_base_url(main_thread, document.cell(), about_base_url);
    dom_bindings::set_the_url(main_thread, document.cell(), creation_url.clone());

    // AD-HOC: Record when the readiness becomes "loading" for PerformanceTiming's domLoading. The window is not yet
    //         associated with document, so relate the time to loadTimingInfo directly.
    load_timing_info.dom_loading_time = coarsen_time(
        unsafe_shared_current_time() - load_timing_info.navigation_start_time,
        settings.cross_origin_isolated_capability(),
    );
    dom_bindings::set_document_load_timing_info(main_thread, document.cell(), load_timing_info);
    dom_bindings::set_document_readiness(main_thread, document.cell(), DocumentReadyState::Loading);
    dom_bindings::document_set_loading_flag(
        main_thread,
        document.cell(),
        DocumentLoadingFlag::AllowDeclarativeShadowRoots,
        true,
    );
    document.set_custom_element_registry(CustomElementRegistry::create(vm, Some(document.clone()), false));

    // AD-HOC: Pull out the Last-Modified header for use in the lastModified property.
    // rfc9110, 8.8.2: The Last-Modified header field must be in GMT time zone.
    if let Some(last_modified) = header_list
        .get(b"Last-Modified")
        .and_then(|value| parse_http_date(&value))
    {
        dom_bindings::set_document_last_modified(
            main_thread,
            document.cell(),
            last_modified.milliseconds_since_epoch(),
        );
    }

    // AD-HOC: Pull out the Content-Language header to determine the document's language.
    if let Some(content_language) = header_list
        .get(b"Content-Language")
        .and_then(|value| String::from_utf8(value).ok())
    {
        dom_bindings::set_document_http_content_language(
            main_thread,
            document.cell(),
            Utf16String::from_utf8(&content_language),
        );
    }

    // 14. Set window's associated Document to document.
    set_associated_document(vm, &window, &document);

    // 17. Set document's internal ancestor origin objects list to the result of running the internal ancestor origin
    //     objects list creation steps given document and navigationParams's iframe element referrer policy.
    // NB: The steps ran where navigationParams's document initialization was prepared.
    // SAFETY: Guaranteed by the caller.
    let internal_ancestor_origin_objects_list =
        unsafe { OriginList::into_origins(initialization.internal_ancestor_origin_objects_list) };
    dom_bindings::set_document_internal_ancestor_origin_objects_list(
        main_thread,
        document.cell(),
        internal_ancestor_origin_objects_list,
    );

    // 18. Set document's ancestor origins list to the result of running the ancestor origins list creation steps given
    //     document.
    document.set_ancestor_origins_list(document.ancestor_origins_list_creation_steps(vm));

    // 19. Run CSP initialization for a Document given document.
    // NB: No directive has an initialization algorithm that does anything for a Document. The sandbox directive sets
    //     its flags as the navigation params are created.

    // AD-HOC: A document of a WebExtension's origin gets the extension's API before any script of it runs, and any
    //         document the content scripts of extensions that the Hub chose for it, which run once it is active.
    // SAFETY: The document and the navigation params are live.
    unsafe { web_extensions_document_was_created(document.as_ptr(), navigation_params.as_ptr()) };

    // 20. If navigationParams's request is non-null:
    //     1. Set document's referrer to the empty string.
    //     2. Let referrer be navigationParams's request's referrer.
    //     3. If referrer is a URL record, then set document's referrer to the serialization of referrer.
    // NB: The initialization holds the referrer only if the request is non-null and its referrer is a URL.
    if let Some(referrer) = initialization.referrer {
        // SAFETY: Guaranteed by the caller.
        let referrer = unsafe { referrer.to_url() };
        dom_bindings::set_document_referrer(
            main_thread,
            document.cell(),
            Utf16String::from_utf8(referrer.serialize(ExcludeFragment::No)),
        );
    }

    if initialization.text_directive_user_activation {
        dom_bindings::set_text_directive_user_activation(main_thread, document.cell());
    }

    let navigation_timing_type = NavigationTimingType::from_abi(initialization.navigation_timing_type);
    let cache_state = response.cache_state.map(CacheState::from);
    // SAFETY: Guaranteed by the caller.
    let body_info = unsafe { initialization.body_info.into_body_info() };

    // 21. If fetchTimingInfo is not null:
    if let Some(fetch_timing_info) = fetch_timing_info {
        // 1. Let redirectCount be 0.
        // 2. If navigationParams's response's redirect taint is "same-origin", or all of the following are true:
        //    - navigationParams's request's client is null, or navigationParams's request's referrer is not
        //      "no-referrer", and
        //    - navigation TAO check given navigationParams's response and navigationParams's origin returns success,
        //    then set redirectCount to navigationParams's request's redirect count.
        // NB: These steps ran when navigationParams's initialization was prepared.

        // 3. Create the navigation timing entry for document, given fetchTimingInfo, redirectCount, navigationParams's
        //    navigation timing type, navigationParams's response's service worker timing info, navigationParams's
        //    response's cache state, 0, and navigationParams's response's body info.
        create_the_navigation_timing_entry(
            vm,
            &document,
            fetch_timing_info,
            initialization.redirect_count,
            navigation_timing_type,
            cache_state,
            body_info,
            response.status,
        );
    }
    // 22. Otherwise:
    else {
        // 1. Let fallbackTimingInfo be a new fetch timing info whose start time is loadTimingInfo's navigation start
        //    time.
        let fallback_timing_info = CppFetchTimingInfo::with_start_time(load_timing_info.navigation_start_time);

        // 2. Create the navigation timing entry for document, given fallbackTimingInfo, 0, navigationParams's
        //    navigation timing type, navigationParams's response's service worker timing info, navigationParams's
        //    response's cache state, 0, and navigationParams's response's body info.
        create_the_navigation_timing_entry(
            vm,
            &document,
            fallback_timing_info,
            0,
            navigation_timing_type,
            cache_state,
            body_info,
            response.status,
        );
    }

    // 23. If navigationParams's response has a `Refresh` header:
    if let Some(refresh) = header_list.get(b"Refresh") {
        // 1. Let value be the isomorphic decoding of the value of the header.
        let value = Utf16String::from_latin1(&refresh);

        // 2. Run the shared declarative refresh steps with document and value.
        dom_bindings::shared_declarative_refresh_steps(main_thread, document.cell(), &value);
    }

    // FIXME: 24. If navigationParams's commit early hints is not null, then call navigationParams's commit early hints
    //        with document.

    // 25. Process link headers given document, navigationParams's response, and "pre-media".
    process_link_headers(vm, &document, &*header_list, &creation_url, LinkHeaderPhase::PreMedia);

    // FIXME: 26. If navigable is a top-level traversable, then process the `Speculation-Rules` header given document
    //        and navigationParams's response.

    // FIXME: 27. Potentially free deferred fetch quota for document.

    // 28. Return document.
    document
}

/// # Safety
///
/// The members of `initialization` must be as DocumentInitializationAbi says, and valid for the call.
#[unsafe(no_mangle)]
unsafe extern "C" fn web_dom_document_create_and_initialize(
    navigation_params: &LentCppCell<cpp_class::NavigationParams>,
    browsing_context: Option<BrowsingContextRef>,
    window_to_reuse: Option<&LentCppCell<cpp_class::Window>>,
    is_html_document: bool,
    content_type: LentUtf16FlyString<'_>,
    initialization: DocumentInitializationAbi<'_>,
) -> *mut c_void {
    // SAFETY: Guaranteed by the caller.
    let document = unsafe {
        create_and_initialize(
            navigation_params.vm(),
            is_html_document,
            content_type.to_utf16_fly_string(),
            &CppNavigationParams::from_lent(navigation_params),
            browsing_context,
            window_to_reuse.map(CppWindow::from_lent),
            initialization,
        )
    };
    document.as_ptr()
}
