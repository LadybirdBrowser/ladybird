/*
 * Copyright (c) 2022-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023-2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2025, Luke Wilde <luke@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;
use core::hash::BuildHasherDefault;
use core::ptr::NonNull;
use libweb_rust::dom::bindings::ScriptHook;
use std::rc::Rc;

use ak::{FastHasher, Utf16FlyString, Utf16String};
use indexmap::IndexMap;
use libcompositing_rust::css_pixels::FfiCssPixelRect;
use libgc_api::ForeignCellRoot;
use libgfx_rust::IntSize;
use libjs_rust::api::{MarkedVec, Trace, Vm};
use liburl_rust::origin::Origin;
use liburl_rust::url::percent_decode_bytes;
use liburl_rust::{FfiOrigin, RustUrl, Url};
use libweb_rust::dom::bindings::{self as dom_bindings, OnMainThreadByContract};
use libweb_rust::dom::node_class::node_classes;
use libweb_rust::html::browsing_context::BrowsingContextRef;
use libweb_rust::html::directive_state::DirectiveState;
use libweb_rust::html::document_state::DocumentState;
use libweb_rust::html::navigable::{
    CspNavigationType, LocalNavigableRef, NavigableRef, NavigateParams, NavigationHistoryBehavior, OngoingNavigation,
    SourceSnapshotParams, UserNavigationInvolvement, WindowType, allowed_by_sandboxing_to_navigate,
    urls_equal_excluding_fragments,
};
use libweb_rust::html::navigation_hooks::NavigationHooks;
use libweb_rust::html::session_history_entry::SessionHistoryEntry;
use libweb_rust::html::web_view_hints::WebViewHints;
use libwebcommon_rust::html::cross_process_id::CrossProcessId;
use libwebcommon_rust::html::navigation_population_request::{
    FRAGMENT_DIRECTIVE_DELIMITER, remove_the_fragment_directive,
};
use libwebcommon_rust::html::sandboxing_flag_set::SandboxingFlagSet;
use libwebcommon_rust::html::serialization_records::storage_serialization_record_for_undefined;
use libwebcommon_rust::referrer_policy::ReferrerPolicy;

use crate::bindings::Exception;
use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::dom_node::DomNode;
use crate::bindings::global_object::CppWindow;
use crate::bindings::interface::{cell_from_abi, with_temporary_execution_context};
use crate::bindings::promise::{TaskSource, queue_a_global_task};
use crate::bindings::world::{StoredValue, on_main_thread};
use crate::dom::document::{CppDocument, document_from, document_of};
use crate::fetch::infrastructure::http::requests::CppRequest;
use crate::html::browsing_context::create_the_browsing_context_and_document_of_a_container;
use crate::html::fetching::utf8_decode;
use crate::html::history::HistoryHandlingBehavior;
use crate::html::history_step_application::{
    restore_the_history_object_state, update_document_for_history_step_application,
};
use crate::html::navigation::{
    TrackerRef, navigation_of_node, set_focus_changed_during_ongoing_navigation_of_node, tracker_from_abi,
};
use crate::html::navigation_type::NavigationType;
use crate::html::running_scripts::run_a_classic_script;
use crate::html::script_fetch_options::ScriptFetchOptions;
use crate::html::scripts::create_a_classic_script;
use crate::webdriver::bidi::navigation_event;
use crate::xhr::form_data::FormData;

unsafe extern "C" {
    #[expect(improper_ctypes, reason = "C++ reads the entries through its own declaration")]
    fn web_html_local_navigable_finalize_a_same_document_navigation(
        navigable: *mut c_void,
        target_entry: *const SessionHistoryEntry,
        entry_to_replace: *const SessionHistoryEntry,
        history_handling: HistoryHandlingBehavior,
        user_involvement: UserNavigationInvolvement,
        previous_entry: *const SessionHistoryEntry,
        kind: SameDocumentNavigationKind,
    );
    #[expect(improper_ctypes, reason = "C++ reads the entry through its own declaration")]
    fn web_html_local_navigable_apply_the_reload_history_step(
        navigable: *mut c_void,
        reloading_entry: *const SessionHistoryEntry,
        navigation_api_state: Option<&ak::Span<'_, u8>>,
        user_involvement: UserNavigationInvolvement,
    );
    fn web_html_navigable_is_of_an_svg_page(navigable: *mut c_void) -> bool;
    fn web_html_snapshot_target_snapshot_params(
        navigable: *mut c_void,
        target_snapshot_params: &mut FfiTargetSnapshotParams,
    );
    fn web_html_is_fetch_scheme(scheme: ak::Span<'_, u8>) -> bool;
    fn web_html_prepared_navigation_create_form_data(prepared_navigation: *const c_void) -> *mut c_void;
    /// `start` is none for a javascript: URL.
    fn web_html_local_navigable_request_navigation_start(
        navigable: *mut c_void,
        url: &RustUrl,
        raw_navigation_id: usize,
        start: Option<&FfiNavigationStart>,
    );
    fn web_html_local_navigable_navigation_population_failed(navigable: *mut c_void, raw_navigation_id: usize);
    /// The caller takes the reference to the request.
    fn web_html_create_a_javascript_url_request(url: &RustUrl, source_snapshot_params: *mut c_void) -> *mut c_void;
    fn web_html_navigation_request_is_blocked_by_content_security_policy(
        request: *mut c_void,
        navigation_type: CspNavigationType,
        navigable: *mut c_void,
    ) -> bool;
    /// Steps 10 to 16 of evaluating a javascript: URL, given the result of the script, which return an
    /// HTML::PendingDocument whose origin is the new document origin.
    fn web_html_load_the_result_of_a_javascript_url(
        navigable: *mut c_void,
        result: usize,
        new_document_origin: &FfiOrigin,
        target_snapshot_params: &FfiTargetSnapshotParams,
        raw_navigation_id: usize,
    ) -> NonNull<c_void>;
    #[expect(improper_ctypes, reason = "C++ reads the entries through its own declaration")]
    fn web_html_finalize_a_javascript_url_navigation(
        navigable: *mut c_void,
        user_involvement: UserNavigationInvolvement,
        history_entry: *const SessionHistoryEntry,
        pending_document: *mut c_void,
        raw_navigation_id: usize,
        initiator_origin: &FfiOrigin,
        entry_to_replace: *const SessionHistoryEntry,
    );
    fn web_html_navigable_container_name_is(navigable: *mut c_void, name: usize) -> bool;
    fn web_html_remote_navigable_request_set_opener(navigable: *mut c_void, opener: *mut c_void);
    fn web_html_navigable_set_target_name(navigable: *mut c_void, name: usize);
    fn web_html_navigable_is_closing(navigable: *mut c_void) -> bool;
    fn web_html_navigable_set_closing(navigable: *mut c_void, is_closing: bool);
    fn web_html_navigable_active_document_is_completely_loaded(navigable: *mut c_void) -> bool;
    /// Asks the Hub process to close `navigable`, a top-level traversable, for a script of `incumbent_document`.
    fn web_html_remote_navigable_request_close(navigable: *mut c_void, incumbent_document: *mut c_void);
    fn web_html_remote_navigable_request_window_focus(navigable: *mut c_void);
    /// Calls the callback with each child navigable whose container is in a document tree, in their order.
    fn web_html_remote_navigable_document_tree_child_navigables(
        navigable: *mut c_void,
        navigables: *mut c_void,
        on_navigable: unsafe extern "C" fn(*mut c_void, *mut c_void),
    );
    fn web_html_navigable_is_script_closable(navigable: *mut c_void) -> bool;
    fn web_html_navigable_definitely_close(navigable: *mut c_void);
    fn web_html_navigable_close_without_prompt(navigable: *mut c_void);
    fn web_html_local_navigable_open_picture_in_picture_window(
        navigable: *mut c_void,
        video_size: &IntSize,
    ) -> *mut c_void;
    fn web_html_navigable_stop_loading(navigable: *mut c_void);
    fn web_html_navigable_report_opener_browsing_context(navigable: *mut c_void);
    fn web_html_navigable_viewport_rect(navigable: *mut c_void, viewport_rect: &mut FfiCssPixelRect);
}

/// https://html.spec.whatwg.org/multipage/document-sequences.html#navigable
#[derive(Clone, Trace)]
pub(crate) struct CppNavigable(CppCell);

/// Target names, each with the navigable that it is the target name of.
pub(crate) type NavigablesByTargetName<'a> = IndexMap<Utf16FlyString, &'a CppNavigable, BuildHasherDefault<FastHasher>>;

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#document-tree-child-navigable-target-name-property-set
pub(crate) fn document_tree_child_navigable_target_name_property_set<'a>(
    children: &'a [CppNavigable],
    origin: &Origin,
) -> NavigablesByTargetName<'a> {
    // The document-tree child navigable target name property set of a Window object window is the return value of running these steps:

    // 1. Let children be the document-tree child navigables of window's associated Document.
    // NB: The caller passes these, and the origin of window's relevant settings object.

    // 2. Let firstNamedChildren be an empty ordered set.
    let mut first_named_children = NavigablesByTargetName::with_capacity_and_hasher(children.len(), Default::default());

    // 3. For each navigable of children:
    for navigable in children {
        // 1. Let name be navigable's target name.
        let name = navigable.target_name();

        // 2. If name is the empty string, then continue.
        if name.is_empty() {
            continue;
        }

        // 3. If firstNamedChildren contains a navigable whose target name is name, then continue.
        // 4. Append navigable to firstNamedChildren.
        first_named_children
            .entry(Utf16FlyString::from_utf16_string(&name))
            .or_insert(navigable);
    }

    // 4. Let names be an empty ordered set.
    let mut names = NavigablesByTargetName::with_capacity_and_hasher(first_named_children.len(), Default::default());

    // 5. For each navigable of firstNamedChildren:
    for (name, navigable) in first_named_children {
        // 1. Let name be navigable's target name.
        // 2. If navigable's active document's origin is same origin with window's relevant settings object's origin, then append name to names.
        // NB: Browsers also expose cross-origin children whose target name matches their
        //     container's name content attribute. This keeps <iframe name=...> accessible
        //     through parent.frames.name while still excluding names introduced only by a
        //     cross-origin child changing window.name.
        let is_same_origin = navigable
            .active_document_origin()
            .is_some_and(|active_document_origin| active_document_origin.is_same_origin(origin));
        if is_same_origin || navigable.container_name_is(&name) {
            names.insert(name, navigable);
        }
    }

    // 6. Return names.
    names
}

pub(crate) fn marked_navigables<'vm>(vm: &'vm Vm, roots: &[ForeignCellRoot]) -> MarkedVec<'vm, CppNavigable> {
    let navigables = MarkedVec::new(vm);
    for root in roots {
        // SAFETY: The root was made from a live navigable.
        navigables.push(unsafe { CppNavigable::from_raw(root.cell().as_ptr()) });
    }
    navigables
}

/// Appends the navigable to `navigables`.
///
/// # Safety
///
/// `navigables` must be a `MarkedVec<CppNavigable>`, and `navigable` a live Navigable.
pub(crate) unsafe extern "C" fn append_navigable(navigables: *mut c_void, navigable: *mut c_void) {
    // SAFETY: Guaranteed by the caller.
    unsafe { (*navigables.cast::<MarkedVec<'_, CppNavigable>>()).push(CppNavigable::from_raw(navigable)) };
}

/// What the bindings do for the navigables of libweb_rust.
pub(crate) const HOOKS: NavigationHooks = NavigationHooks {
    create_a_new_browsing_context_and_document: ScriptHook::new(
        create_the_browsing_context_and_document_of_a_container,
    ),
    inform_the_navigation_api_about_aborting_navigation: ScriptHook::new(|navigable| {
        CppNavigable::from(navigable).inform_the_navigation_api_about_aborting_navigation(Vm::of_this_thread());
    }),
    perform_url_and_history_update_steps_of_creation: ScriptHook::new(|document, url| {
        let vm = Vm::of_this_thread();
        perform_url_and_history_update_steps(
            vm,
            &document_of(vm, document),
            url.clone(),
            None,
            HistoryHandlingBehavior::Replace,
            SameDocumentNavigationKind::UrlAndHistoryUpdateOfCreation,
        );
    }),
    fire_a_traverse_navigate_event: ScriptHook::new(|document, target_entry, user_involvement, check_id| {
        let vm = Vm::of_this_thread();
        let window = (document_of(vm, document).window()).expect("the active document of a navigable has a window");
        window.state().navigation(vm).fire_a_traverse_navigate_event(
            vm,
            target_entry,
            user_involvement,
            Some((check_id.namespace_id, check_id.local_id)),
        )
    }),
    fire_a_download_request_navigate_event: ScriptHook::new(
        |source_element, destination_url, user_involvement, filename| {
            let vm = Vm::of_this_thread();
            navigation_of_node(vm, source_element).fire_a_download_request_navigate_event(
                vm,
                destination_url.clone(),
                user_involvement,
                // SAFETY: The element is live.
                Some(unsafe { CppCell::from_raw(NonNull::from(source_element).as_ptr().cast()) }),
                filename,
            )
        },
    ),
    set_focus_changed_during_ongoing_navigation: |node, value| {
        set_focus_changed_during_ongoing_navigation_of_node(node, value);
    },
    reload: ScriptHook::new(|navigable| {
        CppNavigable::from(navigable).reload(Vm::of_this_thread(), None, UserNavigationInvolvement::None, None);
    }),
};

impl From<NavigableRef> for CppNavigable {
    fn from(navigable: NavigableRef) -> Self {
        // SAFETY: The reference is to a live navigable.
        unsafe { Self::from_raw(navigable.as_ptr()) }
    }
}

impl From<LocalNavigableRef> for CppNavigable {
    fn from(navigable: LocalNavigableRef) -> Self {
        // SAFETY: The reference is to a live navigable.
        unsafe { Self::from_raw(navigable.as_ptr()) }
    }
}

impl CppNavigable {
    /// # Safety
    ///
    /// `navigable` must be a live Navigable.
    pub(crate) unsafe fn from_raw(navigable: *mut c_void) -> Self {
        // SAFETY: The caller passes a live Navigable.
        Self(unsafe { CppCell::from_raw(navigable) })
    }

    pub(crate) fn from_lent(navigable: &LentCppCell<cpp_class::LocalNavigable>) -> Self {
        Self(CppCell::from_lent(navigable))
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    pub(crate) fn as_cell(&self) -> &CppCell {
        &self.0
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-id
    pub(crate) fn id(&self) -> CrossProcessId {
        self.as_navigable_ref().id()
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-bc, unless the navigable has been destroyed.
    pub(crate) fn active_browsing_context(&self) -> Option<CppBrowsingContext> {
        let navigable = self.as_navigable_ref();
        if navigable.has_been_destroyed() {
            return None;
        }
        let browsing_context = navigable.as_local()?.active_browsing_context()?;
        // SAFETY: The active document of the navigable keeps the browsing context alive.
        Some(unsafe { CppBrowsingContext::from_raw(browsing_context.as_non_null().as_ptr()) })
    }

    /// Whether this process hosts the active document of the navigable.
    pub(crate) fn is_local(&self) -> bool {
        self.as_navigable_ref().as_local().is_some()
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-window
    // NB: The navigable must be local.
    pub(crate) fn active_window(&self) -> Option<CppWindow> {
        let window = self.as_local_navigable_ref().active_window()?;
        // SAFETY: The active document of the navigable keeps its WindowProxy alive, which keeps its [[Window]] alive.
        Some(unsafe { CppWindow::from_raw(window.as_ptr()) })
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-container-document
    pub(crate) fn container_document(&self) -> Option<CppDocument> {
        self.as_navigable_ref().container_document().map(document_from)
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#top-level-traversable
    pub(crate) fn is_top_level_traversable(&self) -> bool {
        self.as_navigable_ref().is_top_level_traversable()
    }

    pub(crate) fn as_navigable_ref(&self) -> NavigableRef {
        // SAFETY: The cell keeps the navigable alive.
        unsafe { NavigableRef::from_cell(self.0.non_null()) }
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-active-history-entry
    // NB: The navigable must be local.
    pub(crate) fn active_session_history_entry(&self) -> Option<Rc<SessionHistoryEntry>> {
        self.as_local_navigable_ref().active_session_history_entry()
    }

    // NB: The navigable must be local.
    pub(crate) fn as_local_navigable_ref(&self) -> LocalNavigableRef {
        self.as_navigable_ref().as_local().expect("the navigable is local")
    }

    /// The outermost navigable around this one whose document this process hosts.
    // NB: The navigable must be local.
    pub(crate) fn local_root(&self) -> CppNavigable {
        // SAFETY: The local root is a live navigable.
        unsafe { Self::from_raw(self.as_local_navigable_ref().local_root().as_ptr()) }
    }

    pub(crate) fn has_been_destroyed(&self) -> bool {
        self.as_navigable_ref().has_been_destroyed()
    }

    pub(crate) fn is_in_a_destroyed_subtree(&self) -> bool {
        self.as_navigable_ref().is_in_a_destroyed_subtree()
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-parent
    pub(crate) fn parent(&self) -> Option<CppNavigable> {
        // SAFETY: The parent is a live navigable.
        self.as_navigable_ref()
            .parent()
            .map(|parent| unsafe { Self::from_raw(parent.as_ptr()) })
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-container
    pub(crate) fn container(&self) -> Option<DomNode> {
        self.as_navigable_ref().container().map(DomNode::from)
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-top
    pub(crate) fn top_level_traversable(&self) -> CppNavigable {
        // SAFETY: The top-level traversable is a live navigable.
        unsafe { Self::from_raw(self.as_navigable_ref().top_level_traversable().as_ptr()) }
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-wp
    // NB: An HTML::WindowProxy, or null.
    pub(crate) fn active_window_proxy(&self) -> *mut c_void {
        self.as_navigable_ref().active_window_proxy()
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#allowed-to-navigate
    pub(crate) fn is_allowed_by_sandboxing_to_navigate(
        &self,
        target: &CppNavigable,
        source_snapshot_params: &SourceSnapshotParams,
    ) -> bool {
        allowed_by_sandboxing_to_navigate(
            self.as_navigable_ref(),
            target.as_navigable_ref(),
            source_snapshot_params,
        )
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-target
    pub(crate) fn target_name(&self) -> Utf16String {
        self.as_navigable_ref().target_name()
    }

    pub(crate) fn target_name_is(&self, name: &Utf16FlyString) -> bool {
        Utf16FlyString::from_utf16_string(&self.target_name()) == *name
    }

    /// Whether the container has a name content attribute whose value is the name.
    pub(crate) fn container_name_is(&self, name: &Utf16FlyString) -> bool {
        // SAFETY: The navigable is live, and the name is lent for the call.
        unsafe { web_html_navigable_container_name_is(self.0.as_ptr(), name.raw_identity()) }
    }

    pub(crate) fn active_document_origin(&self) -> Option<Origin> {
        self.as_navigable_ref().active_document_origin()
    }

    pub(crate) fn active_window_has_sticky_activation(&self) -> bool {
        if !self.is_local() {
            return self.as_navigable_ref().remote_active_window_has_sticky_activation();
        }
        self.active_document()
            .and_then(|document| document.window())
            .is_some_and(|window| window.has_sticky_activation())
    }

    /// Whether the has cross-site ancestor of the relevant settings object of the active document is true.
    pub(crate) fn active_document_has_cross_site_ancestor(&self) -> bool {
        self.as_navigable_ref().active_document_has_cross_site_ancestor()
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#the-rules-for-choosing-a-navigable
    // NB: The navigable must be local. The hints are for the window of a new top-level traversable.
    pub(crate) fn choose_a_navigable(
        &self,
        name: &Utf16String,
        no_opener: bool,
        hints: &WebViewHints,
    ) -> (Option<CppNavigable>, WindowType) {
        // SAFETY: A navigable is used on the main thread.
        let main_thread = unsafe { OnMainThreadByContract::new() };
        let (chosen, window_type) =
            dom_bindings::choose_a_navigable(main_thread, self.as_local_navigable_ref(), name, no_opener, hints);
        // SAFETY: The chosen navigable is live.
        (
            chosen.map(|chosen| unsafe { Self::from_raw(chosen.as_ptr()) }),
            window_type,
        )
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigate
    pub(crate) fn navigate(
        &self,
        url: &Url,
        source_document: &CppDocument,
        params: &NavigateParams,
    ) -> WebIdlResult<()> {
        // SAFETY: A navigable is used on the main thread.
        let main_thread = unsafe { OnMainThreadByContract::new() };
        dom_bindings::navigate(
            main_thread,
            self.as_navigable_ref(),
            url,
            source_document.cell(),
            params,
        )
        .map_err(|_| {
            Exception::dom(
                "SecurityError",
                "Source document's node navigable is not allowed to navigate",
            )
        })
    }

    /// Asks the Hub process to make the active browsing context of `opener` the opener browsing context of that of this
    /// navigable.
    // NB: The navigable must be remote.
    pub(crate) fn request_set_opener(&self, opener: &CppNavigable) {
        // SAFETY: Both navigables are live.
        unsafe { web_html_remote_navigable_request_set_opener(self.0.as_ptr(), opener.0.as_ptr()) };
    }

    /// Sets the navigable target name of the document state of the active session history entry.
    // NB: The navigable must be local.
    pub(crate) fn set_target_name(&self, name: &Utf16String) {
        // SAFETY: The navigable is live, and the name is lent for the call.
        unsafe { web_html_navigable_set_target_name(self.0.as_ptr(), name.raw_identity()) };
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#is-closing
    pub(crate) fn is_closing(&self) -> bool {
        // SAFETY: The navigable is live.
        unsafe { web_html_navigable_is_closing(self.0.as_ptr()) }
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#is-closing
    pub(crate) fn set_closing(&self, is_closing: bool) {
        // SAFETY: The navigable is live.
        unsafe { web_html_navigable_set_closing(self.0.as_ptr(), is_closing) };
    }

    pub(crate) fn active_document_is_completely_loaded(&self) -> bool {
        // SAFETY: The navigable is live.
        unsafe { web_html_navigable_active_document_is_completely_loaded(self.0.as_ptr()) }
    }

    // NB: The navigable must be remote.
    pub(crate) fn request_close(&self, incumbent_document: &CppDocument) {
        // SAFETY: The navigable and the Document are live.
        unsafe { web_html_remote_navigable_request_close(self.0.as_ptr(), incumbent_document.as_ptr()) };
    }

    // NB: The navigable must be remote.
    pub(crate) fn request_window_focus(&self) {
        // SAFETY: The navigable is live.
        unsafe { web_html_remote_navigable_request_window_focus(self.0.as_ptr()) };
    }

    /// The document-tree child navigables of the active document.
    /// https://html.spec.whatwg.org/multipage/document-sequences.html#document-tree-child-navigables
    // NB: The navigable must be remote.
    pub(crate) fn remote_document_tree_child_navigables<'vm>(&self, vm: &'vm Vm) -> MarkedVec<'vm, CppNavigable> {
        let children = MarkedVec::<CppNavigable>::new(vm);

        // 1. If document's node navigable is null, then return the empty list.
        // AD-HOC: A document in a destroyed navigable's subtree is no longer in the navigable tree, although it keeps
        //         its navigable until the destruction completes.
        if self.is_in_a_destroyed_subtree() {
            return children;
        }

        // 2-5.
        // NB: The document's navigable containers are in the process hosting it, which replicates their content
        //     navigables to the navigable here.
        let list = (&raw const children).cast_mut().cast();
        // SAFETY: The navigable is live, and the list outlives the call.
        unsafe {
            web_html_remote_navigable_document_tree_child_navigables(self.0.as_ptr(), list, append_navigable);
        }
        children
    }

    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#script-closable
    pub(crate) fn is_script_closable(&self) -> bool {
        // SAFETY: The navigable is live.
        unsafe { web_html_navigable_is_script_closable(self.0.as_ptr()) }
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#familiar-with
    // NB: The navigable must be local.
    pub(crate) fn is_familiar_with(&self, other: &CppNavigable) -> bool {
        self.as_navigable_ref().is_familiar_with(other.as_navigable_ref())
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#definitely-close-a-top-level-traversable
    // NB: The navigable must be a local top-level traversable.
    pub(crate) fn definitely_close(&self) {
        // SAFETY: The navigable is live.
        unsafe { web_html_navigable_definitely_close(self.0.as_ptr()) };
    }

    /// Has the UI process open a Picture-in-Picture window for a video of the size in the active document. Answers the
    /// traversable of the page that the window shows, if it opens one.
    // NB: The navigable must be local.
    pub(crate) fn open_picture_in_picture_window(&self, video_size: IntSize) -> Option<Self> {
        // SAFETY: The navigable is live, and so is the traversable that this answers, if any.
        unsafe {
            let traversable = web_html_local_navigable_open_picture_in_picture_window(self.0.as_ptr(), &video_size);
            (!traversable.is_null()).then(|| Self::from_raw(traversable))
        }
    }

    /// Closes the traversable without asking the user whether to unload its documents.
    // NB: The navigable must be a local top-level traversable.
    pub(crate) fn close_without_prompt(&self) {
        // SAFETY: The navigable is live.
        unsafe { web_html_navigable_close_without_prompt(self.0.as_ptr()) };
    }

    /// Steps 1 to 9 of evaluating a javascript: URL: the String that its script results in, if the navigable is still
    /// to load a document of it.
    // https://html.spec.whatwg.org/multipage/browsing-the-web.html#evaluate-a-javascript:-url
    fn result_of_a_javascript_url(
        &self,
        vm: &Vm,
        url: &Url,
        earlier_navigation_id: Option<&Utf16String>,
    ) -> Option<Utf16String> {
        // 1. Let encodedScriptSource be the result of running the URL serializer on url with exclude scheme set to
        //    true.
        // NB: LibURL has no exclude scheme option, so this removes the leading "javascript:" from the serialization.
        let encoded_script_source = &url.as_str()["javascript:".len()..];

        // 2. Let scriptSource be the UTF-8 decoding of the percent-decoding of encodedScriptSource.
        let script_source = utf8_decode(&percent_decode_bytes(encoded_script_source.as_bytes()));

        // 3. Let settings be targetNavigable's active document's relevant settings object.
        let document = self.active_document().expect("the navigable has an active document");
        let settings = document.relevant_settings_object();

        // 4. Let baseURL be settings's API base URL.
        let base_url = settings.api_base_url();

        // 5. Let script be the result of creating a classic script given scriptSource, settings, baseURL, and the
        //    default script fetch options.
        let script = create_a_classic_script(
            vm,
            Utf16String::from_ascii(b"(javascript url)"),
            script_source,
            &settings,
            base_url,
            ScriptFetchOptions::default(),
            false,
            1,
            false,
            None,
        );

        // 6. Let evaluationStatus be the result of running the classic script script.
        let evaluation_status = run_a_classic_script(vm, script.non_null(), false, None);

        // 7. Let result be null.
        // 8. If evaluationStatus is a normal completion, and evaluationStatus.[[Value]] is a String, then set result to
        //    evaluationStatus.[[Value]].
        // 9. Otherwise, return null.
        let result = evaluation_status.ok().filter(|value| value.is_string())?;

        // AD-HOC: The result's document replaces the one that an earlier navigation is to create.
        let navigable = self.as_local_navigable_ref();
        if let Some(earlier_navigation_id) = earlier_navigation_id
            && navigable.is_ongoing_navigation(earlier_navigation_id)
            && !navigable.has_queued_javascript_url_navigations()
        {
            dom_bindings::replace_ongoing_navigation(on_main_thread(vm), navigable, earlier_navigation_id);
        }

        // AD-HOC: A later navigation can be ongoing here, which the script itself can have begun. It is what the
        //         navigable ends on, so the script's result makes no document.
        let is_still_to_load = !self.has_been_destroyed()
            && self
                .active_document()
                .is_some_and(|active_document| active_document.as_ptr() == document.as_ptr())
            && navigable.ongoing_navigation().is_none();
        is_still_to_load.then(|| result.as_string().utf16_string())
    }

    /// https://html.spec.whatwg.org/multipage/document-lifecycle.html#nav-stop
    // NB: The navigable must be local.
    pub(crate) fn stop_loading(&self) {
        // SAFETY: The navigable is live.
        unsafe { web_html_navigable_stop_loading(self.0.as_ptr()) };
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#ongoing-navigation
    // NB: The navigable must be local.
    pub(crate) fn has_ongoing_navigation_with_id(&self) -> bool {
        matches!(
            self.as_local_navigable_ref().ongoing_navigation(),
            Some(OngoingNavigation::NavigationId(_))
        )
    }

    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#inform-the-navigation-api-about-aborting-navigation
    // NB: The navigable must be local.
    pub(crate) fn inform_the_navigation_api_about_aborting_navigation(&self, vm: &Vm) {
        // 1. If this algorithm is running on navigable's active window's relevant agent's event loop, then continue on to
        //    the following steps. Otherwise, queue a global task on the navigation and traversal task source given
        //    navigable's active window to run the following steps.
        // NB: WebContent uses a single main-thread event loop, so the active window's relevant agent is always running on
        //     the current event loop and we run the steps inline. Queuing here would defer the abort past the creation of
        //     a new ongoing navigate event by a subsequent fire_a_push_replace_reload_navigate_event, causing the
        //     deferred abort to cancel that newer event.

        // AD-HOC: Not in the spec but subsequent steps will fail if the navigable doesn't have an active window.
        let Some(active_window) = self.active_window() else {
            return;
        };

        // 2. Let navigation be navigable's active window's navigation API.
        let navigation = active_window.state().navigation(vm);

        // NB: The end of the execution context below performs a microtask checkpoint if no script runs. Without a
        //     navigate event to abort, these steps run no script, so they must not perform one either.
        if !navigation.has_ongoing_navigate_event() {
            return;
        }

        with_temporary_execution_context(active_window.realm(), || {
            // 3. While navigation's ongoing navigate event is not null:
            // NOTE: This is a loop, since abort the ongoing navigation can run JavaScript (e.g., via the navigateerror
            //       event), which might start a new navigation. Since such a newly-started navigation will be superseded
            //       by the completion of this navigation, it gets signaled to the navigation API as aborted.
            while navigation.has_ongoing_navigate_event() {
                // 1. Abort the ongoing navigation given navigation.
                navigation.abort_the_ongoing_navigation(vm, None);
            }
        });
    }

    /// Reports the opener browsing context of the active browsing context to the Hub process.
    // NB: The navigable must be local.
    pub(crate) fn report_opener_browsing_context(&self) {
        // SAFETY: The navigable is live.
        unsafe { web_html_navigable_report_opener_browsing_context(self.0.as_ptr()) };
    }

    /// The viewport, positioned at its scroll offset.
    // NB: The navigable must be local.
    pub(crate) fn viewport_rect(&self) -> FfiCssPixelRect {
        let mut viewport_rect = FfiCssPixelRect::default();
        // SAFETY: The navigable is live.
        unsafe { web_html_navigable_viewport_rect(self.0.as_ptr(), &mut viewport_rect) };
        viewport_rect
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-document
    // NB: The navigable must be local.
    pub(crate) fn active_document(&self) -> Option<CppDocument> {
        self.as_local_navigable_ref().active_document().map(document_from)
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#save-persisted-state
    // NB: The navigable must be local.
    fn save_persisted_state(&self) {
        self.as_local_navigable_ref().save_persisted_state();
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#finalize-a-same-document-navigation
    // NB: The navigable must be local. The Hub process runs the steps.
    fn finalize_a_same_document_navigation(
        &self,
        target_entry: &Rc<SessionHistoryEntry>,
        entry_to_replace: Option<&Rc<SessionHistoryEntry>>,
        history_handling: HistoryHandlingBehavior,
        user_involvement: UserNavigationInvolvement,
        previous_entry: &Rc<SessionHistoryEntry>,
        kind: SameDocumentNavigationKind,
    ) {
        // SAFETY: The navigable and the entries are live.
        unsafe {
            web_html_local_navigable_finalize_a_same_document_navigation(
                self.0.as_ptr(),
                Rc::as_ptr(target_entry),
                entry_to_replace.map_or(core::ptr::null(), Rc::as_ptr),
                history_handling,
                user_involvement,
                Rc::as_ptr(previous_entry),
                kind,
            );
        }
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigate
    ///
    /// # Safety
    ///
    /// What `prepared_navigation` points at must be live.
    // NB: The navigable must be local. These are the steps after step 9.
    unsafe fn begin_navigation(&self, vm: &Vm, prepared_navigation: &FfiPreparedNavigation<'_>) {
        // AD-HOC: Not in the spec but we should not navigate a navigable that has been destroyed.
        //         This can happen when a session history traversal step for creating a child navigable
        //         runs after the navigable has been destroyed (e.g. an iframe is removed before its
        //         post-connection steps finish processing). Without this check, we would call
        //         set_delaying_load_events(true) below, creating a DocumentLoadEventDelayer on the
        //         parent document that is never cleared.
        if self.as_navigable_ref().has_been_destroyed() {
            return;
        }

        // AD-HOC: Not in the spec but subsequent steps will fail if the navigable doesn't have an active window.
        if self.active_window().is_none() {
            return;
        }

        // AD-HOC: An SVG image's page has no Hub process to navigate in, so its navigables keep their initial documents.
        // SAFETY: The navigable is live.
        if unsafe { web_html_navigable_is_of_an_svg_page(self.0.as_ptr()) } {
            return;
        }

        // NB: A provisional navigable's document stands in for one another page hosts, which the navigation navigates.
        let navigable = self.as_local_navigable_ref();
        assert!(!navigable.is_provisional());

        let cx = on_main_thread(vm);
        let active_document = self
            .active_document()
            .expect("a navigable with an active window has an active document");
        let user_involvement = prepared_navigation.user_involvement;
        let source_element = prepared_navigation.source_element.map(CppCell::from_lent);
        let navigation_api_state = prepared_navigation
            .navigation_api_state
            .map(|state| state.as_slice().to_vec());
        // SAFETY: Guaranteed by the caller.
        let (url, navigation_id, api_method_tracker, source_snapshot_params, initiator_origin_snapshot) = unsafe {
            (
                &prepared_navigation.url.to_url(),
                &Utf16String::from_raw_borrowed(prepared_navigation.raw_navigation_id),
                tracker_from_abi(prepared_navigation.api_method_tracker),
                CppCell::from_raw(prepared_navigation.source_snapshot_params),
                &prepared_navigation.initiator_origin_snapshot.to_origin(),
            )
        };

        // 10. If navigable's active document's unload counter is greater than 0,
        //     then invoke WebDriver BiDi navigation failed with navigable and a WebDriver BiDi navigation status whose id
        //     is navigationId, status is "canceled", and url is url, and return.
        if active_document.unload_counter() > 0 {
            navigation_event(self, "browsingContext.navigationFailed", Some(navigation_id), url);
            return;
        }

        // 11. Let container be navigable's container.
        let container = self.container();

        // 12. If container is an iframe element and will lazy load element steps given container returns true,
        //     then stop intersection-observing a lazy loading element container and set container's lazy load resumption
        //     steps to null.
        if let Some(container) = container
            && let Some(iframe) = container.downcast::<node_classes::HTMLIFrameElement>()
            && dom_bindings::will_lazy_load_element(cx, iframe.cell())
        {
            dom_bindings::stop_lazy_loading(cx, iframe.cell());
        }

        // FIXME: 13. If navigable's allowed to perform a navigation or history update returns blocked, then invoke
        //            WebDriver BiDi navigation failed with navigable and a WebDriver BiDi navigation status whose
        //            id is navigationId, status is "canceled", and url is url, and return.

        let mut history_handling = match prepared_navigation.history_handling {
            // 14. If historyHandling is "auto":
            NavigationHistoryBehavior::Auto => {
                // 1. If url equals navigable's active document's URL, and either userInvolvement is "browser UI" or
                //    initiatorOriginSnapshot is same origin with navigable's active document's origin, then set
                //    historyHandling to "replace".
                // INTEROP: Other engines push a form submission that sends a body, so that each submission has an entry.
                if url.as_str() == active_document.shared_url().as_str()
                    && prepared_navigation.document_resource != DocumentResourceKind::Post
                    && (user_involvement == UserNavigationInvolvement::BrowserUI
                        || initiator_origin_snapshot.is_same_origin(&active_document.origin()))
                {
                    HistoryHandlingBehavior::Replace
                }
                // 2. Otherwise, set historyHandling to "push".
                else {
                    HistoryHandlingBehavior::Push
                }
            }
            NavigationHistoryBehavior::Push => HistoryHandlingBehavior::Push,
            NavigationHistoryBehavior::Replace => HistoryHandlingBehavior::Replace,
        };

        // 15. If the navigation must be a replace given url and navigable's active document, then set historyHandling to
        //     "replace".
        if navigation_must_be_a_replace(url, &active_document) {
            history_handling = HistoryHandlingBehavior::Replace;
        }

        // 16. If all of the following are true:
        //     - documentResource is null;
        //     - response is null;
        //     - url equals navigable's active session history entry's URL with exclude fragments set to true; and
        //     - url's fragment is non-null,
        //     then:
        if prepared_navigation.document_resource == DocumentResourceKind::Null
            && !prepared_navigation.has_response
            && urls_equal_excluding_fragments(
                url,
                &self
                    .active_session_history_entry()
                    .expect("the navigable has an active session history entry")
                    .url(),
            )
            && url.fragment().is_some()
        {
            // 1. Navigate to a fragment given navigable, url, historyHandling, userInvolvement, sourceElement,
            //    navigationAPIState, and navigationId.
            // AD-HOC: Pass the prepared navigation's API method tracker to the navigate event so the promises of
            //         navigation.navigate() to a fragment settle.
            self.navigate_to_a_fragment(
                vm,
                url,
                history_handling,
                user_involvement,
                source_element,
                navigation_api_state,
                navigation_id,
                api_method_tracker,
                Some(initiator_origin_snapshot),
            );

            // 2. Return.
            return;
        }

        // 17. If navigable's parent is non-null, then set navigable's is delaying load events to true.
        if self.parent().is_some() {
            navigable.set_delaying_load_events(true);
        }

        // 18. Let targetSnapshotParams be the result of snapshotting target snapshot params given navigable.
        let mut target_snapshot_params = FfiTargetSnapshotParams {
            sandboxing_flags: SandboxingFlagSet::default(),
            iframe_element_referrer_policy: ReferrerPolicy::EmptyString,
        };
        // SAFETY: The navigable is live.
        unsafe { web_html_snapshot_target_snapshot_params(self.0.as_ptr(), &mut target_snapshot_params) };

        // 19. Invoke WebDriver BiDi navigation started with navigable and a new WebDriver BiDi navigation status whose id is
        //     navigationId, status is "pending", and url is url.
        navigation_event(self, "browsingContext.navigationStarted", Some(navigation_id), url);

        // 20. If navigable's ongoing navigation is "traversal":
        if navigable.ongoing_navigation() == Some(OngoingNavigation::Traversal) {
            // 1. Invoke WebDriver BiDi navigation failed with navigable and a new WebDriver BiDi navigation status whose id
            //    is navigationId, status is "canceled", and url is url.
            navigation_event(self, "browsingContext.navigationFailed", Some(navigation_id), url);

            // 2. Return.
            return;
        }

        // NB: Tell the Hub before step 21 can dispatch navigateerror and change the target's sandbox.
        let is_javascript_url = url.scheme() == "javascript";
        if is_javascript_url {
            // SAFETY: The navigable is live, and the URL and the ID live for the call.
            unsafe {
                web_html_local_navigable_request_navigation_start(
                    self.0.as_ptr(),
                    &RustUrl::from_url(url),
                    navigation_id.raw_identity(),
                    None,
                );
            }
        }

        // 21. Set the ongoing navigation for navigable to navigationId.
        // AD-HOC: A javascript: URL often creates no document, so an earlier navigation goes on until it does. Pages
        //         navigate in the click handler of a link to javascript:void(0).
        let earlier_navigation_id = if is_javascript_url {
            navigable.ongoing_navigation_to_another_document()
        } else {
            None
        };
        if earlier_navigation_id.is_none() {
            dom_bindings::set_the_ongoing_navigation(
                cx,
                navigable,
                Some(OngoingNavigation::NavigationId(navigation_id.clone())),
            );
        }

        // 22. If url's scheme is "javascript":
        if is_javascript_url {
            // AD-HOC: A navigateerror handler in step 21 can remove the target.
            if navigable.has_been_destroyed() || !active_document.is_fully_active() {
                navigable.stop_delaying_load_events_for_navigation(navigation_id);
                // SAFETY: The navigable and the ID live for the call.
                unsafe {
                    web_html_local_navigable_navigation_population_failed(self.as_ptr(), navigation_id.raw_identity());
                }
                return;
            }

            // 1. Let request be a new request, with
            //    URL: url
            //    client: sourceSnapshotParams's fetch client
            //    policy container: sourceSnapshotParams's source policy container
            // NB: This is a synthetic request, needed because the Content Security Policy check in navigate to a javascript:
            //     URL operates on a request. It will never hit the network.
            let request = create_a_javascript_url_request(url, &source_snapshot_params);

            // 2. Queue a global task on the navigation and traversal task source given navigable's active window to navigate
            //    to a javascript: URL given navigable, request, historyHandling, initiatorOriginSnapshot, userInvolvement,
            //    cspNavigationType, initialInsertion, and navigationId.
            JavaScriptUrlNavigation {
                target_navigable: self.clone(),
                request,
                source_snapshot_params,
                source_sandboxing_flags: prepared_navigation.source_sandboxing_flags,
                target_snapshot_params,
                history_handling,
                initiator_origin: initiator_origin_snapshot.clone(),
                user_involvement,
                csp_navigation_type: prepared_navigation.csp_navigation_type,
                initial_insertion: prepared_navigation.initial_insertion,
                navigation_id: navigation_id.clone(),
                earlier_navigation_id,
            }
            .queue(vm);

            // 3. Return.
            return;
        }

        // 23. If all of the following are true:
        //     - userInvolvement is not "browser UI";
        //     - navigable's active document's origin is same origin-domain with sourceDocument's origin;
        //     - navigable's active document's is initial about:blank is false; and
        //     - url's scheme is a fetch scheme,
        //     then:
        // SAFETY: The scheme lives for the call.
        if user_involvement != UserNavigationInvolvement::BrowserUI
            && active_document
                .origin()
                .is_same_origin_domain(initiator_origin_snapshot)
            && !dom_bindings::document_is_initial_about_blank(cx, active_document.cell())
            && unsafe { web_html_is_fetch_scheme(ak::Span::new(url.scheme().as_bytes())) }
        {
            // 1. Let navigation be navigable's active window's navigation API.
            let navigation = self
                .active_window()
                .expect("the navigable has an active window")
                .state()
                .navigation(vm);

            // 2. Let entryListForFiring be formDataEntryList if documentResource is a POST resource; otherwise, null.
            // NB: This is a new FormData associated to the list, which the navigate event is initialized with.
            let entry_list_for_firing =
                (prepared_navigation.document_resource == DocumentResourceKind::Post).then(|| {
                    // SAFETY: The prepared navigation is live, and LibWeb returns the cell of a FormData.
                    unsafe {
                        cell_from_abi::<FormData>(web_html_prepared_navigation_create_form_data(
                            prepared_navigation.prepared_navigation,
                        ))
                    }
                });

            // 3. Let navigationAPIStateForFiring be navigationAPIState if navigationAPIState is not null; otherwise,
            //    StructuredSerializeForStorage(undefined).
            // NB: StructuredSerializeForStorage(undefined) is the record of undefined, which needs no VM.
            let navigation_api_state_for_firing =
                navigation_api_state.unwrap_or_else(storage_serialization_record_for_undefined);

            // 4. Let continue be the result of firing a push/replace/reload navigate event at navigation with navigationType
            //    set to historyHandling, isSameDocument set to false, userInvolvement set to userInvolvement, sourceElement
            //    set to sourceElement, formDataEntryList set to entryListForFiring, destinationURL set to url,
            //    navigationAPIState set to navigationAPIStateForFiring, and apiMethodTracker set to apiMethodTracker.
            let continue_ = navigation.fire_a_push_replace_reload_navigate_event(
                vm,
                history_handling.into(),
                url.clone(),
                false,
                user_involvement,
                source_element,
                entry_list_for_firing,
                Some(navigation_api_state_for_firing),
                None,
                api_method_tracker,
            );

            // 5. If continue is false, then return.
            if !continue_ {
                // AD-HOC: This navigation is over: the navigate event either canceled it, or intercepted it and already
                //         committed it as a same-document navigation. In the spec, an intercepted navigation's queued
                //         same-document finalize sets the navigable's ongoing navigation to null moments later; our
                //         synchronous same-document commit replaces that queued step but deliberately preserves foreign
                //         navigation IDs, so clear our own ID here. Leaving it stamped makes later same-document
                //         traversals treat themselves as superseded and lets WebDriver wait forever for this navigation
                //         to finish. Preserve the Navigation API state: an intercepted navigate event stays ongoing
                //         until its handlers settle.
                if navigable.is_ongoing_navigation(navigation_id) {
                    navigable.set_the_ongoing_navigation_without_informing_the_navigation_api(None);
                }
                return;
            }
        }

        // FIXME: 24. If sourceDocument is navigable's container document, then reserve deferred fetch quota for navigable's
        //            container given url's origin.

        // 25. In parallel, run these steps:
        // 25.1. Let unloadPromptCanceled be the result of checking if unloading is canceled for navigable's active
        //       document's inclusive descendant navigables.
        let checked_if_unloading_is_canceled =
            dom_bindings::check_if_unloading_is_canceled_without_a_prompt(cx, navigable);
        if checked_if_unloading_is_canceled {
            // 25.2. If unloadPromptCanceled is not "continue", or navigable's ongoing navigation is no longer navigationId:
            // NB: A beforeunload handler may also have removed navigable's container.
            if navigable.has_been_destroyed()
                || self
                    .active_document()
                    .is_none_or(|document| document.as_ptr() != active_document.as_ptr())
                || self.active_window().is_none()
                || !navigable.is_ongoing_navigation(navigation_id)
            {
                // 1. Invoke WebDriver BiDi navigation failed with navigable and a new WebDriver BiDi navigation status whose
                //    id is navigationId, status is "canceled", and url is url.
                navigation_event(self, "browsingContext.navigationFailed", Some(navigation_id), url);

                // 2. Abort these steps.
                navigable.stop_delaying_load_events_for_navigation(navigation_id);
                return;
            }

            // NB: Step 25.3 runs once the Hub process takes the navigation on, as it may still refuse it.
        }

        navigable.park_navigation_for_population(
            navigation_id.clone(),
            checked_if_unloading_is_canceled
                .then(|| dom_bindings::document_cross_process_id(cx, active_document.cell())),
        );

        // SAFETY: The navigable and the prepared navigation are live, as is the document, and the rest lives for the call.
        unsafe {
            web_html_local_navigable_request_navigation_start(
                self.0.as_ptr(),
                &RustUrl::from_url(url),
                navigation_id.raw_identity(),
                Some(&FfiNavigationStart {
                    prepared_navigation: prepared_navigation.prepared_navigation,
                    active_document: active_document.as_ptr(),
                    target_snapshot_params,
                    history_handling,
                    checked_if_unloading_is_canceled,
                }),
            );
        }
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigate
    // NB: The navigable must be local. The Hub process ran the steps of a navigation from the browser's UI to a
    //     javascript: URL before step 21.
    #[allow(clippy::too_many_arguments, reason = "the parameters of the algorithm")]
    fn navigate_to_a_javascript_url_from_hub_process(
        &self,
        vm: &Vm,
        url: &Url,
        history_handling: HistoryHandlingBehavior,
        initiator_origin_snapshot: Origin,
        source_snapshot_params: CppCell,
        source_sandboxing_flags: SandboxingFlagSet,
        target_snapshot_params: FfiTargetSnapshotParams,
        user_involvement: UserNavigationInvolvement,
        csp_navigation_type: CspNavigationType,
        navigation_id: Utf16String,
    ) {
        let navigable = self.as_local_navigable_ref();
        let active_document = self
            .active_document()
            .expect("a navigable with an active window has an active document");

        // 21. Set the ongoing navigation for navigable to navigationId.
        // AD-HOC: An earlier navigation goes on until the javascript: URL creates a document, see navigate().
        let earlier_navigation_id = navigable.ongoing_navigation_to_another_document();
        if earlier_navigation_id.is_none() {
            dom_bindings::set_the_ongoing_navigation(
                on_main_thread(vm),
                navigable,
                Some(OngoingNavigation::NavigationId(navigation_id.clone())),
            );
        }

        // AD-HOC: A navigateerror handler in step 21 can remove the target.
        if navigable.has_been_destroyed() || !active_document.is_fully_active() {
            // SAFETY: The navigable and the ID live for the call.
            unsafe {
                web_html_local_navigable_navigation_population_failed(self.as_ptr(), navigation_id.raw_identity());
            }
            return;
        }

        // 22. If url's scheme is "javascript":
        //     1. Let request be a new request, with
        //        URL: url
        //        client: sourceSnapshotParams's fetch client
        //        policy container: sourceSnapshotParams's source policy container
        let request = create_a_javascript_url_request(url, &source_snapshot_params);

        //     2. Queue a global task on the navigation and traversal task source given navigable's active window to
        //        navigate to a javascript: URL given navigable, request, historyHandling, initiatorOriginSnapshot,
        //        userInvolvement, cspNavigationType, initialInsertion, and navigationId.
        // NB: initialInsertion is false for a navigation the Hub process runs: it never inserts a container.
        JavaScriptUrlNavigation {
            target_navigable: self.clone(),
            request,
            source_snapshot_params,
            source_sandboxing_flags,
            target_snapshot_params,
            history_handling,
            initiator_origin: initiator_origin_snapshot,
            user_involvement,
            csp_navigation_type,
            initial_insertion: false,
            navigation_id,
            earlier_navigation_id,
        }
        .queue(vm);
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigate-fragid
    // NB: The navigable must be local.
    #[allow(clippy::too_many_arguments, reason = "the parameters of the algorithm")]
    fn navigate_to_a_fragment(
        &self,
        vm: &Vm,
        url: &Url,
        history_handling: HistoryHandlingBehavior,
        user_involvement: UserNavigationInvolvement,
        source_element: Option<CppCell>,
        navigation_api_state: Option<Vec<u8>>,
        navigation_id: &Utf16String,
        api_method_tracker: Option<TrackerRef>,
        initiator_origin: Option<&Origin>,
    ) {
        let cx = on_main_thread(vm);
        let active_session_history_entry = || {
            self.active_session_history_entry()
                .expect("the navigable has an active session history entry")
        };
        let active_document = || self.active_document().expect("the navigable has an active document");

        // https://wicg.github.io/scroll-to-text-fragment/#extracting-the-fragment-directive
        let mut directive_state = active_session_history_entry().directive_state();
        let mut stripped_url = url.clone();
        let fragment_directive = remove_the_fragment_directive(&mut stripped_url);
        let has_fragment_directive = fragment_directive.is_some();
        if let Some(fragment_directive) = fragment_directive {
            directive_state = DirectiveState::create(None, Some(fragment_directive.into_bytes()));
        }

        // 1. Let navigation be navigable's active window's navigation API.
        let navigation = self
            .active_window()
            .expect("the navigable has an active window")
            .state()
            .navigation(vm);

        // 2. Let destinationNavigationAPIState be navigable's active session history entry's navigation API state.
        // 3. If navigationAPIState is not null, then set destinationNavigationAPIState to navigationAPIState.
        let destination_navigation_api_state =
            navigation_api_state.unwrap_or_else(|| active_session_history_entry().navigation_api_state().to_vec());

        // 4. Let continue be the result of firing a push/replace/reload navigate event at navigation with navigationType
        //    set to historyHandling, isSameDocument set to true, userInvolvement set to userInvolvement, sourceElement set
        //    to sourceElement, destinationURL set to url, and navigationAPIState set to destinationNavigationAPIState.
        // AD-HOC: Also pass apiMethodTracker, see the caller.
        let has_source_element = source_element.is_some();
        let continue_ = navigation.fire_a_push_replace_reload_navigate_event(
            vm,
            history_handling.into(),
            stripped_url.clone(),
            true,
            user_involvement,
            source_element,
            None,
            Some(destination_navigation_api_state.clone()),
            None,
            api_method_tracker,
        );

        // 5. If continue is false, then return.
        if !continue_ {
            return;
        }

        if !has_fragment_directive && has_source_element {
            // AD-HOC: A trusted in-page link dismisses the current indication without changing the
            //         directive state's identity in session history.
            dom_bindings::dismiss_text_fragment_indication(cx, active_document().cell());
        }

        let active_entry = active_session_history_entry();
        self.save_persisted_state();

        // 6. Let historyEntry be a new session history entry, with
        //      URL: url
        //      document state: navigable's active session history entry's document state
        //      navigation API state: destinationNavigationAPIState
        //      scroll restoration mode: navigable's active session history entry's scroll restoration mode
        let history_entry = SessionHistoryEntry::create(directive_state);
        history_entry.set_url(stripped_url.clone());
        history_entry.set_document_state(active_entry.document_state());
        history_entry.set_navigation_api_state(destination_navigation_api_state);
        history_entry.set_scroll_restoration_mode(active_entry.scroll_restoration_mode());
        history_entry.set_viewport_scroll_position(active_entry.viewport_scroll_position());

        // 7. Let entryToReplace be navigable's active session history entry if historyHandling is "replace", otherwise null.
        let entry_to_replace = (history_handling == HistoryHandlingBehavior::Replace).then_some(&active_entry);

        // 8. If entryToReplace is non-null, then set historyEntry's navigation API key to entryToReplace's navigation API key.
        if let Some(entry_to_replace) = entry_to_replace {
            history_entry.set_navigation_api_key(entry_to_replace.navigation_api_key());
        }

        // 9. Let history be navigable's active document's history object.
        let history = active_document().history();

        // 10. Let scriptHistoryIndex be history's index.
        let mut script_history_index = history.index();

        // 11. Let scriptHistoryLength be history's length.
        let mut script_history_length = history.length_as_u64();

        // 12. If historyHandling is "push":
        if history_handling == HistoryHandlingBehavior::Push {
            // 1. Set history's state to null.
            history.set_state(StoredValue::NULL);

            // 2. Increment scriptHistoryIndex.
            script_history_index += 1;

            // 3. Set scriptHistoryLength to scriptHistoryIndex + 1.
            script_history_length = script_history_index + 1;
        }

        // 13. Set navigable's active document's URL to url.
        dom_bindings::set_the_url(cx, active_document().cell(), stripped_url);

        // 14. Set navigable's active session history entry to historyEntry.
        self.as_local_navigable_ref()
            .set_active_session_history_entry(history_entry.clone());

        // AD-HOC: The spec sets a document's latest entry only in "update document for history step application" and in the
        //         URL and history update steps, and an initial about:blank gets one only once something runs the latter on
        //         it — as the window open steps and the shared attribute processing steps for iframe and frame elements do
        //         when they're given about:blank. Thus, the initial about:blank of a fresh top-level traversable, or of a
        //         popup or iframe whose first navigation is still loading, reaches this step with no latest entry. The
        //         update below would then take it for a new document ("Let documentIsNew be true if document's latest entry
        //         is null"), and fail "Assert: entriesForNavigationAPI is given".
        //         https://github.com/whatwg/html/issues/13041
        //         So instead, we set its latest entry to the entry it's displayed by — as the URL and history update steps
        //         would have. The update then runs as a same-document navigation — which fires popstate and hashchange.
        if dom_bindings::document_latest_entry(cx, active_document().cell()).is_none() {
            assert!(dom_bindings::document_is_initial_about_blank(
                cx,
                active_document().cell()
            ));
            dom_bindings::set_document_latest_entry(cx, active_document().cell(), active_entry.clone());
        }

        // 15. Update document for history step application given navigable's active document, historyEntry, true,
        //     scriptHistoryLength, scriptHistoryIndex, and historyHandling.
        update_document_for_history_step_application(
            vm,
            &active_document(),
            history_entry.clone(),
            true,
            script_history_length,
            script_history_index,
            Some(history_handling.into()),
            None,
            None,
            false,
            None,
            None,
        );

        // https://wicg.github.io/scroll-to-text-fragment/#restricting-the-text-fragment
        // 18. Let allow text directive scroll be the result of checking if a text directive can be scrolled, given
        //     navigable's active document, initiator origin, and user involvement.
        let allow_text_directive_scroll = dom_bindings::check_if_a_text_directive_can_be_scrolled(
            cx,
            active_document().cell(),
            initiator_origin,
            Some(user_involvement),
        );

        // 19. Scroll to the fragment given navigable's active document, and allow text directive scroll.
        // SAFETY: The parser is not used once something else can be associated with the document.
        let is_parsing = unsafe { dom_bindings::document_parser(cx, active_document().cell()) }
            .is_some_and(|parser| !parser.is_stopped());
        if is_parsing {
            // AD-HOC: A same-document navigation can run from a parser-inserted script before the
            //         directive's target has been parsed. In that case, use the parser-aware retry lifecycle
            //         also used for a newly-created Document.
            dom_bindings::try_to_scroll_to_the_fragment(cx, active_document().cell(), allow_text_directive_scroll);
        } else {
            dom_bindings::scroll_to_the_fragment(cx, active_document().cell(), allow_text_directive_scroll);

            // https://wicg.github.io/scroll-to-text-fragment/#invoking-text-directives
            // 20. Set navigable's active document's pending text directives to null.
            let text_fragment_was_found = dom_bindings::has_text_fragment_ranges(cx, active_document().cell());
            dom_bindings::clear_pending_text_directives(cx, active_document().cell());

            // https://wicg.github.io/scroll-to-text-fragment/#scroll-on-navigation
            // If a UA chooses not to scroll automatically, it must scroll a fallback element-id into
            // view, if provided, regardless of whether a text fragment was matched.
            if !text_fragment_was_found || !allow_text_directive_scroll {
                dom_bindings::scroll_to_the_fragment(cx, active_document().cell(), false);
            }
        }

        // https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigate-fragid
        // 17. Let traversable be navigable's traversable navigable.
        // 18. Append the following session history synchronous navigation steps involving navigable to traversable:
        //     1. Finalize a same-document navigation given traversable, navigable, historyEntry, entryToReplace,
        //        historyHandling, and userInvolvement.
        self.finalize_a_same_document_navigation(
            &history_entry,
            entry_to_replace,
            history_handling,
            user_involvement,
            &active_entry,
            SameDocumentNavigationKind::Fragment,
        );

        //     2. Invoke WebDriver BiDi fragment navigated with navigable and a new WebDriver BiDi navigation status whose
        //        id is navigationId, url is url, and status is "complete".
        navigation_event(self, "browsingContext.fragmentNavigated", Some(navigation_id), url);
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#reload
    // NB: The navigable must be local.
    pub(crate) fn reload(
        &self,
        vm: &Vm,
        navigation_api_state: Option<Vec<u8>>,
        user_involvement: UserNavigationInvolvement,
        api_method_tracker: Option<TrackerRef>,
    ) {
        // NB: A provisional navigable's document stands in for one another page hosts, which the reload reloads.
        assert!(!self.as_local_navigable_ref().is_provisional());

        let active_session_history_entry = || {
            self.active_session_history_entry()
                .expect("the navigable has an active session history entry")
        };

        // 1. If userInvolvement is not "browser UI":
        if user_involvement != UserNavigationInvolvement::BrowserUI {
            // 1. Let navigation be navigable's active window's navigation API.
            let navigation = self
                .active_window()
                .expect("the navigable has an active window")
                .state()
                .navigation(vm);

            // 2. Let destinationNavigationAPIState be navigable's active session history entry's navigation API state.
            let mut destination_navigation_api_state = active_session_history_entry().navigation_api_state().to_vec();

            // 3. If navigationAPIState is not null, then set destinationNavigationAPIState to navigationAPIState.
            if let Some(navigation_api_state) = &navigation_api_state {
                destination_navigation_api_state.clone_from(navigation_api_state);
            }

            // 4. Let continue be the result of firing a push/replace/reload navigate event at navigation with
            //    navigationType set to "reload", isSameDocument set to false, userInvolvement set to userInvolvement,
            //    destinationURL set to navigable's active session history entry's URL, navigationAPIState set to
            //    destinationNavigationAPIState, and apiMethodTracker set to apiMethodTracker.
            let continue_ = navigation.fire_a_push_replace_reload_navigate_event(
                vm,
                NavigationType::Reload,
                Url::clone(&active_session_history_entry().url()),
                false,
                user_involvement,
                None,
                None,
                Some(destination_navigation_api_state),
                None,
                api_method_tracker,
            );

            // 5. If continue is false, then return.
            if !continue_ {
                return;
            }
        }

        // AD-HOC: The spec does not set the entry's navigation API state to navigationAPIState.
        let reloading_entry = active_session_history_entry();
        if let Some(navigation_api_state) = &navigation_api_state {
            reloading_entry.set_navigation_api_state(navigation_api_state.clone());
        }

        // 2. Set navigable's active session history entry's document state's reload pending to true.
        // NB: The Hub process sets both for its copy of the entry as it receives the reload.
        reloading_entry
            .document_state()
            .expect("the entry has a document state")
            .set_reload_pending(true);

        // 3. Let traversable be navigable's traversable navigable.
        // 4. Append the following session history traversal steps to traversable:
        //    1. Apply the reload history step to traversable given userInvolvement.
        // SAFETY: The navigable and the entry are live, and the state is lent for the call.
        unsafe {
            web_html_local_navigable_apply_the_reload_history_step(
                self.0.as_ptr(),
                Rc::as_ptr(&reloading_entry),
                navigation_api_state.as_deref().map(ak::Span::new).as_ref(),
                user_involvement,
            );
        }
    }
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#document-state-resource
#[expect(dead_code, reason = "C++ makes the kinds")]
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum DocumentResourceKind {
    Null,
    Srcdoc,
    Post,
}

#[repr(C)]
struct FfiPreparedNavigation<'a> {
    prepared_navigation: *const c_void,
    url: &'a RustUrl,
    document_resource: DocumentResourceKind,
    has_response: bool,
    history_handling: NavigationHistoryBehavior,
    user_involvement: UserNavigationInvolvement,
    csp_navigation_type: CspNavigationType,
    initial_insertion: bool,
    navigation_api_state: Option<&'a ak::Span<'a, u8>>,
    raw_navigation_id: usize,
    source_element: Option<&'a LentCppCell<cpp_class::Element>>,
    api_method_tracker: *mut c_void,
    source_snapshot_params: *mut c_void,
    source_sandboxing_flags: SandboxingFlagSet,
    initiator_origin_snapshot: &'a FfiOrigin,
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#target-snapshot-params
#[repr(C)]
#[derive(Clone, Copy)]
struct FfiTargetSnapshotParams {
    sandboxing_flags: SandboxingFlagSet,
    iframe_element_referrer_policy: ReferrerPolicy,
}

#[repr(C)]
struct FfiNavigationStart {
    prepared_navigation: *const c_void,
    active_document: *mut c_void,
    target_snapshot_params: FfiTargetSnapshotParams,
    history_handling: HistoryHandlingBehavior,
    checked_if_unloading_is_canceled: bool,
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#the-navigation-must-be-a-replace
pub(crate) fn navigation_must_be_a_replace(url: &Url, document: &CppDocument) -> bool {
    // SAFETY: A document is used on the main thread.
    url.scheme() == "javascript"
        || dom_bindings::document_is_initial_about_blank(unsafe { OnMainThreadByContract::new() }, document.cell())
}

fn create_a_javascript_url_request(url: &Url, source_snapshot_params: &CppCell) -> CppRequest {
    // SAFETY: The URL lives for the call, the snapshot params are live, and LibWeb hands over a reference.
    unsafe {
        CppRequest::adopt(web_html_create_a_javascript_url_request(
            &RustUrl::from_url(url),
            source_snapshot_params.as_ptr(),
        ))
    }
}

#[derive(Clone, Trace)]
struct JavaScriptUrlNavigation {
    target_navigable: CppNavigable,
    #[gc(untraced)]
    request: CppRequest,
    /// The HTML::SourceSnapshotParams, which holds request's client.
    source_snapshot_params: CppCell,
    #[gc(untraced)]
    source_sandboxing_flags: SandboxingFlagSet,
    #[gc(untraced)]
    target_snapshot_params: FfiTargetSnapshotParams,
    #[gc(untraced)]
    history_handling: HistoryHandlingBehavior,
    #[gc(untraced)]
    initiator_origin: Origin,
    #[gc(untraced)]
    user_involvement: UserNavigationInvolvement,
    #[gc(untraced)]
    csp_navigation_type: CspNavigationType,
    initial_insertion: bool,
    #[gc(untraced)]
    navigation_id: Utf16String,
    /// The navigation that goes on unless this one creates a document.
    #[gc(untraced)]
    earlier_navigation_id: Option<Utf16String>,
}

impl JavaScriptUrlNavigation {
    fn queue(self, vm: &Vm) {
        let active_window = self
            .target_navigable
            .active_window()
            .expect("the navigable has an active window");
        self.target_navigable
            .as_local_navigable_ref()
            .append_queued_javascript_url_navigation(self.navigation_id.clone());
        queue_a_global_task(
            vm,
            active_window.realm().global_object(),
            TaskSource::NavigationAndTraversal,
            self,
            |vm, navigation| navigation.navigate_to_a_javascript_url(vm),
        );
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigate-to-a-javascript:-url
    fn navigate_to_a_javascript_url(self, vm: &Vm) {
        let cx = on_main_thread(vm);
        let Self {
            target_navigable,
            request,
            source_snapshot_params: _source_snapshot_params,
            source_sandboxing_flags,
            target_snapshot_params,
            history_handling,
            initiator_origin,
            user_involvement,
            csp_navigation_type,
            initial_insertion,
            navigation_id,
            earlier_navigation_id,
        } = self;
        let local_navigable = target_navigable.as_local_navigable_ref();
        let active_document = || {
            target_navigable
                .active_document()
                .expect("the navigable has an active document")
        };

        // AD-HOC: These return paths do not run finalize_a_cross_document_navigation(). Clear a child navigable's
        //         load-event delay and tell the Hub process that the admitted navigation produced no document.
        let finish_loading_without_navigation = || {
            local_navigable.stop_delaying_load_events_for_navigation(&navigation_id);
            // SAFETY: The navigable is live, and the ID lives for the call.
            unsafe {
                web_html_local_navigable_navigation_population_failed(
                    target_navigable.as_ptr(),
                    navigation_id.raw_identity(),
                );
            }
        };

        // 1. Assert: historyHandling is "replace".
        assert!(history_handling == HistoryHandlingBehavior::Replace);

        // 2. If targetNavigable's ongoing navigation is no longer navigationId, then return.
        // AD-HOC: Browsers return here only for a navigation that was stopped or that a form submission cancelled, not for
        //         one any other later navigation superseded; see https://github.com/whatwg/html/issues/12120. Stopping
        //         loading and planning a form submission's navigation forget the navigation's queued task.
        if !local_navigable.remove_queued_javascript_url_navigation(&navigation_id) {
            finish_loading_without_navigation();
            return;
        }

        let target_document = active_document();

        // 3. Set the ongoing navigation for targetNavigable to null.
        // AD-HOC: The ongoing navigation can be a later one, as step 2 goes on then, or an earlier one that this one did
        //         not end.
        let is_ongoing_navigation = local_navigable.is_ongoing_navigation(&navigation_id);
        if is_ongoing_navigation {
            dom_bindings::set_the_ongoing_navigation(cx, local_navigable, None);
        }

        // 4. If initiatorOrigin is not same origin-domain with targetNavigable's active document's origin, then return.
        // AD-HOC: Aborting a navigation in step 3 can run a navigateerror handler that removes the iframe.
        if !target_document.is_fully_active() || !initiator_origin.is_same_origin_domain(&target_document.origin()) {
            finish_loading_without_navigation();
            return;
        }

        // AD-HOC: The new document would inherit initiatorOrigin even though the target requires an opaque origin.
        if target_snapshot_params
            .sandboxing_flags
            .contains(SandboxingFlagSet::SANDBOXED_ORIGIN)
        {
            finish_loading_without_navigation();
            return;
        }

        // 5. If the result of should navigation request of type be blocked by Content Security Policy? given request and
        //    cspNavigationType is "Blocked", then return.
        // NB: This can change request's URL, as the require-trusted-types-for pre-navigation check passes the script source
        //     through the default policy.
        // SAFETY: The request and the navigable are live.
        let is_blocked = unsafe {
            web_html_navigation_request_is_blocked_by_content_security_policy(
                request.as_ptr(),
                csp_navigation_type,
                target_navigable.as_ptr(),
            )
        };
        // AD-HOC: The Trusted Types default policy can remove the iframe during the CSP check.
        if is_blocked || !target_document.is_fully_active() {
            finish_loading_without_navigation();
            return;
        }

        // 6. Let newDocument be the result of evaluating a javascript: URL given targetNavigable, request's URL,
        //    initiatorOrigin, userInvolvement, and navigationId.
        // AD-HOC: The script would run in targetNavigable's active document, which can allow scripts even if the Document that
        //         initiated the navigation does not. See https://github.com/whatwg/html/pull/13479
        let result = if source_sandboxing_flags.contains(SandboxingFlagSet::SANDBOXED_SCRIPTS) {
            None
        } else {
            target_navigable.result_of_a_javascript_url(vm, &request.parsed_url(), earlier_navigation_id.as_ref())
        };

        // 7. If newDocument is null:
        let Some(result) = result else {
            // 1. Let container be targetNavigable's container.
            // 2. If initialInsertion is true, container is non-null, and targetNavigable's active document's is initial
            //    about:blank is true:
            // NOTE: container can be null if author code, such as the Trusted Types default policy or
            //       javascript:frameElement.remove(), removed it.
            // AD-HOC: If another navigation was the ongoing navigation, that one is still to replace the document, so
            //         nothing has loaded yet.
            if is_ongoing_navigation
                && initial_insertion
                && let Some(container) = target_navigable.container()
                && dom_bindings::document_is_initial_about_blank(cx, active_document().cell())
            {
                // 1. If container is an iframe element, then run the iframe load event steps given container.
                if let Some(iframe) = container.downcast::<node_classes::HTMLIFrameElement>() {
                    dom_bindings::run_iframe_load_event_steps(cx, iframe.cell());
                }
                // 2. Otherwise, fire an event named load at container.
                else {
                    dom_bindings::fire_an_event(cx, container.cell(), &Utf16FlyString::from_utf8("load"), 0);
                }
            }

            finish_loading_without_navigation();

            // 3. Return.
            // NOTE: In this case, some JavaScript code was executed, but no new Document was created, so we will not perform a navigation.
            return;
        };

        // 8. Assert: initiatorOrigin is newDocument's origin.
        let new_document = FfiOrigin::with_origin(&initiator_origin, |new_document_origin| {
            // SAFETY: The navigable is live, the string, origin and ID live for the call, and LibWeb returns a live
            //         cell.
            unsafe {
                let new_document = web_html_load_the_result_of_a_javascript_url(
                    target_navigable.as_ptr(),
                    result.raw_identity(),
                    new_document_origin,
                    &target_snapshot_params,
                    navigation_id.raw_identity(),
                );
                CppCell::from_raw(new_document.as_ptr())
            }
        });

        // 9. Let entryToReplace be targetNavigable's active session history entry.
        let entry_to_replace = target_navigable
            .active_session_history_entry()
            .expect("the navigable has an active session history entry");

        // 10. Let oldDocState be entryToReplace's document state.
        let old_doc_state = entry_to_replace
            .document_state()
            .expect("the entry has a document state");

        // 11. Let documentState be a new document state with
        //     document: newDocument
        //     history policy container: a clone of the oldDocState's history policy container if it is non-null; null otherwise
        //     request referrer: oldDocState's request referrer
        //     request referrer policy: oldDocState's request referrer policy
        //     initiator origin: initiatorOrigin
        //     origin: initiatorOrigin
        //     about base URL: oldDocState's about base URL
        //     resource: null
        //     ever populated: true
        //     navigable target name: oldDocState's navigable target name
        let page_client = active_document().page().client();
        let document_state = DocumentState::create(page_client.allocate_cross_process_id());
        document_state.set_history_policy_container_to_a_clone_of_that_of(&old_doc_state);
        document_state.set_request_referrer(old_doc_state.request_referrer());
        document_state.set_request_referrer_policy(old_doc_state.request_referrer_policy());
        document_state.set_initiator_origin(Some(Rc::new(initiator_origin.clone())));
        document_state.set_origin(Some(Rc::new(initiator_origin.clone())));
        document_state.set_about_base_url(old_doc_state.about_base_url());
        document_state.set_ever_populated(true);
        document_state.set_navigable_target_name(old_doc_state.navigable_target_name());
        // NB: Not one of the spec's document state fields. The entry keeps its URL, so it keeps what its fetch recorded.
        document_state.set_user_agent_initiated(old_doc_state.user_agent_initiated());
        document_state.set_navigation_same_site_status(old_doc_state.navigation_same_site_status());
        // AD-HOC: newDocument is created once the active document is unloaded, and sets documentState's document when it
        //         is made active.

        // 12. Let historyEntry be a new session history entry, with
        //     URL: entryToReplace's URL
        //     document state: documentState
        let history_entry = SessionHistoryEntry::create(DirectiveState::create(
            Some(page_client.allocate_cross_process_id()),
            None,
        ));
        history_entry.set_url(Url::clone(&entry_to_replace.url()));
        history_entry.set_document_state(Some(document_state));

        // 13. Append session history traversal steps to targetNavigable's traversable navigable to finalize a
        //     cross-document navigation with targetNavigable, historyHandling, userInvolvement, and historyEntry.
        // NB: The navigation ID lets the Hub match this to the navigation it admitted. It is not compared with the
        //     ongoing navigation, which step 3 set to null.
        FfiOrigin::with_origin(&initiator_origin, |initiator_origin| {
            // SAFETY: The navigable, the entries and the document are live, and the rest lives for the call.
            unsafe {
                web_html_finalize_a_javascript_url_navigation(
                    target_navigable.as_ptr(),
                    user_involvement,
                    Rc::as_ptr(&history_entry),
                    new_document.as_ptr(),
                    navigation_id.raw_identity(),
                    initiator_origin,
                    Rc::as_ptr(&entry_to_replace),
                );
            }
        });
    }
}

/// Laid out as HTML::SameDocumentNavigationKind.
#[derive(Clone, Copy)]
#[repr(u8)]
pub(crate) enum SameDocumentNavigationKind {
    Fragment,
    UrlAndHistoryUpdate,
    UrlAndHistoryUpdateOfCreation,
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#url-and-history-update-steps
pub(crate) fn perform_url_and_history_update_steps(
    vm: &Vm,
    document: &CppDocument,
    mut new_url: Url,
    serialized_data: Option<&[u8]>,
    mut history_handling: HistoryHandlingBehavior,
    kind: SameDocumentNavigationKind,
) {
    let cx = on_main_thread(vm);

    // 1. Let navigable be document's node navigable.
    let navigable = document.navigable().expect("the document has a node navigable");

    // 2. Let activeEntry be navigable's active session history entry.
    let active_entry = navigable
        .active_session_history_entry()
        .expect("the navigable has an active session history entry");
    navigable.save_persisted_state();

    // https://wicg.github.io/scroll-to-text-fragment/#the-fragment-directive
    // Keep the directive in session history state while exposing only the stripped URL to the document.
    let mut directive_state = active_entry.directive_state();
    let has_fragment_directive = new_url
        .fragment()
        .is_some_and(|fragment| fragment.contains(FRAGMENT_DIRECTIVE_DELIMITER));
    let directive_state_value = remove_the_fragment_directive(&mut new_url);
    if has_fragment_directive {
        directive_state = DirectiveState::create(None, directive_state_value.map(String::into_bytes));
    }

    // 3. Let newEntry be a new session history entry, with
    //      URL: newURL
    //      serialized state: if serializedData is not null, serializedData; otherwise activeEntry's classic history API state
    //      document state: activeEntry's document state
    //      scroll restoration mode: activeEntry's scroll restoration mode
    // FIXME: persisted user state: activeEntry's persisted user state
    let new_entry = SessionHistoryEntry::create(directive_state);
    new_entry.set_url(new_url.clone());
    new_entry.set_classic_history_api_state(
        serialized_data.map_or_else(|| active_entry.classic_history_api_state().to_vec(), <[u8]>::to_vec),
    );
    new_entry.set_document_state(active_entry.document_state());
    new_entry.set_scroll_restoration_mode(active_entry.scroll_restoration_mode());
    new_entry.set_viewport_scroll_position(active_entry.viewport_scroll_position());

    // 4. If document's is initial about:blank is true, then set historyHandling to "replace".
    if dom_bindings::document_is_initial_about_blank(cx, document.cell()) {
        history_handling = HistoryHandlingBehavior::Replace;
    }

    // 5. Let entryToReplace be activeEntry if historyHandling is "replace", otherwise null.
    let entry_to_replace = (history_handling == HistoryHandlingBehavior::Replace).then_some(&active_entry);

    // 6. If entryToReplace is non-null, then set newEntry's navigation API key to entryToReplace's navigation API key.
    if let Some(entry_to_replace) = entry_to_replace {
        new_entry.set_navigation_api_key(entry_to_replace.navigation_api_key());
    }

    // 7. If historyHandling is "push":
    if history_handling == HistoryHandlingBehavior::Push {
        let history = document.history();

        // 1. Increment document's history object's index.
        history.set_index(history.index() + 1);

        // 2. Set document's history object's length to its index + 1.
        history.set_length(history.index() + 1);
    }

    // 8. If serializedData is not null, then restore the history object state given document and newEntry.
    if serialized_data.is_some() {
        restore_the_history_object_state(vm, document, &new_entry);
    }

    // 9. Set the URL given document to newURL.
    dom_bindings::set_the_url(cx, document.cell(), new_url);

    // 10. Set document's latest entry to newEntry.
    dom_bindings::set_document_latest_entry(cx, document.cell(), new_entry.clone());

    // 11. Set navigable's active session history entry to newEntry.
    navigable
        .as_local_navigable_ref()
        .set_active_session_history_entry(new_entry.clone());

    // 12. Update the navigation API entries for a same-document navigation given document's relevant global object's
    //     navigation API, newEntry, and historyHandling.
    let window = document.window().expect("the document has a Window");
    window
        .state()
        .navigation(vm)
        .update_the_navigation_api_entries_for_a_same_document_navigation(
            vm,
            new_entry.clone(),
            history_handling.into(),
        );

    // 13. Let traversable be navigable's traversable navigable.
    // 14. Append the following session history synchronous navigation steps involving navigable to traversable:
    //     1. Finalize a same-document navigation given traversable, navigable, newEntry, entryToReplace,
    //        historyHandling, and "none".
    navigable.finalize_a_same_document_navigation(
        &new_entry,
        entry_to_replace,
        history_handling,
        UserNavigationInvolvement::None,
        &active_entry,
        kind,
    );

    //     2. Invoke WebDriver BiDi history updated with navigable.
    // NB: The Hub process names the navigable and its URL, which is its active document's URL.
    navigation_event(
        &navigable,
        "browsingContext.historyUpdated",
        None,
        &document.shared_url(),
    );
}

/// For LocalNavigable.cpp.
///
/// # Safety
///
/// `navigation_id` must be the raw word of a live string, and `api_method_tracker` null or a live
/// NavigationAPIMethodTracker.
#[allow(clippy::too_many_arguments, reason = "C++ passes each parameter of the algorithm")]
#[unsafe(no_mangle)]
unsafe extern "C" fn web_html_local_navigable_navigate_to_a_fragment(
    navigable: &LentCppCell<cpp_class::LocalNavigable>,
    url: &RustUrl,
    history_handling: HistoryHandlingBehavior,
    user_involvement: UserNavigationInvolvement,
    source_element: Option<&LentCppCell<cpp_class::Element>>,
    navigation_api_state: Option<&ak::Span<'_, u8>>,
    navigation_id: usize,
    api_method_tracker: *mut c_void,
    initiator_origin: Option<&FfiOrigin>,
) {
    // SAFETY: Guaranteed by the caller, and LibWeb lends the URL and the origin for the call.
    let (url, navigation_id, api_method_tracker, initiator_origin) = unsafe {
        (
            url.to_url(),
            Utf16String::from_raw_borrowed(navigation_id),
            tracker_from_abi(api_method_tracker),
            initiator_origin.map(|initiator_origin| initiator_origin.to_origin()),
        )
    };
    CppNavigable::from_lent(navigable).navigate_to_a_fragment(
        navigable.vm(),
        &url,
        history_handling,
        user_involvement,
        source_element.map(CppCell::from_lent),
        navigation_api_state.map(|state| state.as_slice().to_vec()),
        &navigation_id,
        api_method_tracker,
        initiator_origin.as_ref(),
    );
}

/// For LocalNavigable.cpp.
#[unsafe(no_mangle)]
extern "C" fn web_html_inform_the_navigation_api_about_aborting_navigation(
    navigable: &LentCppCell<cpp_class::LocalNavigable>,
) {
    CppNavigable::from_lent(navigable).inform_the_navigation_api_about_aborting_navigation(Vm::of_this_thread());
}

/// For LocalNavigable.cpp. Runs script.
///
/// # Safety
///
/// What `prepared_navigation` points at must be live.
#[unsafe(no_mangle)]
unsafe extern "C" fn web_html_local_navigable_begin_navigation(
    navigable: &LentCppCell<cpp_class::LocalNavigable>,
    prepared_navigation: &FfiPreparedNavigation<'_>,
) {
    // SAFETY: Guaranteed by the caller.
    unsafe { CppNavigable::from_lent(navigable).begin_navigation(navigable.vm(), prepared_navigation) };
}

/// For LocalNavigable.cpp. Runs script.
///
/// # Safety
///
/// `source_snapshot_params` must be a live HTML::SourceSnapshotParams, `navigation_id` the raw word of a live string, and
/// `navigable` must have an active window.
#[allow(clippy::too_many_arguments, reason = "C++ passes each parameter of the algorithm")]
#[unsafe(no_mangle)]
unsafe extern "C" fn web_html_local_navigable_navigate_to_a_javascript_url_from_hub_process(
    navigable: &LentCppCell<cpp_class::LocalNavigable>,
    url: &RustUrl,
    history_handling: HistoryHandlingBehavior,
    initiator_origin: &FfiOrigin,
    source_snapshot_params: *mut c_void,
    source_sandboxing_flags: SandboxingFlagSet,
    target_snapshot_params: &FfiTargetSnapshotParams,
    user_involvement: UserNavigationInvolvement,
    csp_navigation_type: CspNavigationType,
    navigation_id: usize,
) {
    // SAFETY: Guaranteed by the caller, and LibWeb lends the URL and the origin for the call.
    let (url, initiator_origin, source_snapshot_params, navigation_id) = unsafe {
        (
            url.to_url(),
            initiator_origin.to_origin(),
            CppCell::from_raw(source_snapshot_params),
            Utf16String::from_raw_borrowed(navigation_id),
        )
    };
    CppNavigable::from_lent(navigable).navigate_to_a_javascript_url_from_hub_process(
        navigable.vm(),
        &url,
        history_handling,
        initiator_origin,
        source_snapshot_params,
        source_sandboxing_flags,
        *target_snapshot_params,
        user_involvement,
        csp_navigation_type,
        navigation_id,
    );
}

/// https://html.spec.whatwg.org/multipage/document-sequences.html#browsing-context
#[derive(Clone, Trace)]
pub(crate) struct CppBrowsingContext(CppCell);

impl CppBrowsingContext {
    pub(crate) fn from_lent(browsing_context: &LentCppCell<cpp_class::BrowsingContext>) -> Self {
        Self(CppCell::from_lent(browsing_context))
    }

    /// # Safety
    ///
    /// `browsing_context` must be a live BrowsingContext.
    pub(crate) unsafe fn from_raw(browsing_context: *mut c_void) -> Self {
        // SAFETY: The caller passes a live BrowsingContext.
        Self(unsafe { CppCell::from_raw(browsing_context) })
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    pub(crate) fn as_browsing_context_ref(&self) -> BrowsingContextRef {
        // SAFETY: The browsing context is live, and this keeps it alive.
        unsafe { BrowsingContextRef::from_cell(self.0.non_null()) }
    }

    /// The active document, which stays that of the browsing context once its navigable has been destroyed.
    /// https://html.spec.whatwg.org/multipage/document-sequences.html#active-document
    pub(crate) fn active_document(&self) -> Option<CppDocument> {
        self.as_browsing_context_ref().active_document().map(document_from)
    }

    /// The HTML::WindowProxy of the browsing context, that of the main world.
    pub(crate) fn window_proxy(&self) -> NonNull<c_void> {
        self.as_browsing_context_ref()
            .window_proxy()
            .expect("a browsing context has a WindowProxy once it is set up")
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#is-popup
    pub(crate) fn set_is_popup(&self, is_popup: bool) {
        self.as_browsing_context_ref().set_is_popup(is_popup);
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#opener-browsing-context
    // NB: The HTML::WindowProxy of the opener browsing context, or null if there is none.
    pub(crate) fn opener_browsing_context_window_proxy(&self) -> *mut c_void {
        self.as_browsing_context_ref()
            .opener_browsing_context_window_proxy()
            .map_or(core::ptr::null_mut(), NonNull::as_ptr)
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#opener-browsing-context
    pub(crate) fn set_opener_browsing_context(&self, opener: Option<&CppBrowsingContext>) {
        self.as_browsing_context_ref()
            .set_opener_browsing_context(opener.map(CppBrowsingContext::as_browsing_context_ref));
    }

    /// https://w3c.github.io/webdriver/#dfn-no-longer-open
    pub(crate) fn is_no_longer_open(&self) -> bool {
        // A browsing context is said to be no longer open if its navigable has been destroyed.
        // NB: A navigable that has not been destroyed has an active browsing context.
        let navigable = self.active_document().and_then(|document| document.navigable());
        navigable.is_none_or(|navigable| navigable.active_browsing_context().is_none())
    }
}
