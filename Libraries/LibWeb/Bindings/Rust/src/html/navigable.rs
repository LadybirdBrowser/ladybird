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
use std::rc::Rc;

use ak::{FastHasher, Utf16FlyString, Utf16String};
use indexmap::IndexMap;
use libcompositing_rust::css_pixels::FfiCssPixelRect;
use libgc_api::ForeignCellRoot;
use libjs_rust::api::{MarkedVec, Trace, Vm};
use liburl_rust::origin::Origin;
use liburl_rust::{FfiOrigin, RustUrl, Url};
use libweb_rust::dom::bindings::{self as dom_bindings, OnMainThreadByContract};
use libweb_rust::html::browsing_context::BrowsingContextRef;
use libweb_rust::html::directive_state::DirectiveState;
use libweb_rust::html::navigable::{
    LocalNavigableRef, NavigableRef, NavigateParams, OngoingNavigation, SourceSnapshotParams,
    UserNavigationInvolvement, WindowType, allowed_by_sandboxing_to_navigate,
};
use libweb_rust::html::session_history_entry::SessionHistoryEntry;
use libweb_rust::html::web_view_hints::WebViewHints;
use libwebcommon_rust::html::cross_process_id::CrossProcessId;
use libwebcommon_rust::html::navigation_population_request::{
    FRAGMENT_DIRECTIVE_DELIMITER, remove_the_fragment_directive,
};

use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::dom_node::{DomNode, dom_exception};
use crate::bindings::global_object::CppWindow;
use crate::bindings::interface::with_temporary_execution_context;
use crate::bindings::world::{StoredValue, on_main_thread};
use crate::dom::document::{CppDocument, document_from};
use crate::html::history::HistoryHandlingBehavior;
use crate::html::history_step_application::{
    restore_the_history_object_state, update_document_for_history_step_application,
};
use crate::html::navigation::{TrackerRef, tracker_from_abi};
use crate::html::navigation_type::NavigationType;
use crate::webdriver::bidi::navigation_event;

unsafe extern "C" {
    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#save-persisted-state
    fn web_html_local_navigable_save_persisted_state(navigable: *mut c_void);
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
    fn web_html_local_navigable_is_provisional(navigable: *mut c_void) -> bool;
    fn web_html_navigable_container_name_is(navigable: *mut c_void, name: usize) -> bool;
    fn web_html_remote_navigable_request_set_opener(navigable: *mut c_void, opener: *mut c_void);
    fn web_html_navigable_set_target_name(navigable: *mut c_void, name: usize);
    fn web_html_navigable_set_closing(navigable: *mut c_void, is_closing: bool);
    fn web_html_navigable_is_script_closable(navigable: *mut c_void) -> bool;
    fn web_html_navigable_definitely_close(navigable: *mut c_void);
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
    fn as_local_navigable_ref(&self) -> LocalNavigableRef {
        self.as_navigable_ref().as_local().expect("the navigable is local")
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
            dom_exception(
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
    // NB: The navigable must be local.
    pub(crate) fn is_closing(&self) -> bool {
        self.as_local_navigable_ref().is_closing()
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#is-closing
    // NB: The navigable must be local.
    pub(crate) fn set_closing(&self, is_closing: bool) {
        // SAFETY: The navigable is live.
        unsafe { web_html_navigable_set_closing(self.0.as_ptr(), is_closing) };
    }

    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#script-closable
    // NB: The navigable must be local.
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

        with_temporary_execution_context(active_window.realm(), || {
            // 2. Let navigation be navigable's active window's navigation API.
            let navigation = active_window.state().navigation(vm);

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
        // SAFETY: The navigable is live.
        unsafe { web_html_local_navigable_save_persisted_state(self.0.as_ptr()) };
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
            directive_state = DirectiveState::create(Some(fragment_directive.into_bytes()));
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
        // SAFETY: The navigable is live.
        assert!(!unsafe { web_html_local_navigable_is_provisional(self.0.as_ptr()) });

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
        directive_state = DirectiveState::create(directive_state_value.map(String::into_bytes));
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

/// For Rust/src/html/navigable_container.rs.
#[unsafe(no_mangle)]
extern "C" fn web_html_perform_url_and_history_update_steps_of_creation(
    document: &LentCppCell<cpp_class::Document>,
    url: &RustUrl,
) {
    // SAFETY: LibWeb lends a URL for the call.
    let url = unsafe { url.to_url() };
    perform_url_and_history_update_steps(
        document.vm(),
        &CppDocument::from_lent(document),
        url,
        None,
        HistoryHandlingBehavior::Replace,
        SameDocumentNavigationKind::UrlAndHistoryUpdateOfCreation,
    );
}

/// For Rust/src/html/declarative_refresh.rs.
#[unsafe(no_mangle)]
extern "C" fn web_html_local_navigable_reload(navigable: &LentCppCell<cpp_class::LocalNavigable>) {
    CppNavigable::from_lent(navigable).reload(navigable.vm(), None, UserNavigationInvolvement::None, None);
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

/// For LocalNavigable.cpp and Rust/src/html/navigable.rs.
#[unsafe(no_mangle)]
extern "C" fn web_html_inform_the_navigation_api_about_aborting_navigation(
    navigable: &LentCppCell<cpp_class::LocalNavigable>,
) {
    CppNavigable::from_lent(navigable).inform_the_navigation_api_about_aborting_navigation(Vm::of_this_thread());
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
