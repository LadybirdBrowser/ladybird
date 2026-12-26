/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;
use core::hash::BuildHasherDefault;
use core::ptr::NonNull;

use ak::{FastHasher, Utf16FlyString, Utf16String};
use indexmap::IndexMap;
use libcompositing_rust::css_pixels::FfiCssPixelRect;
use libgc_api::ForeignCellRoot;
use libjs_rust::api::{MarkedVec, Trace, Vm};
use liburl_rust::Url;
use liburl_rust::origin::Origin;
use libweb_rust::dom::bindings::{self as dom_bindings, OnMainThreadByContract};
use libweb_rust::html::browsing_context::BrowsingContextRef;
use libweb_rust::html::navigable::{
    LocalNavigableRef, NavigableRef, NavigateParams, OngoingNavigation, SourceSnapshotParams,
    allowed_by_sandboxing_to_navigate,
};
use libweb_rust::html::web_view_hints::WebViewHints;
use libwebcommon_rust::html::cross_process_id::CrossProcessId;

use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::dom_node::{DomNode, dom_exception};
use crate::bindings::global_object::CppWindow;
use crate::bindings::interface::with_temporary_execution_context;
use crate::dom::document::{CppDocument, document_from};

/// The windowType that the rules for choosing a navigable return, laid out as HTML::WindowType.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub(crate) enum WindowType {
    ExistingOrNone,
    #[allow(dead_code, reason = "C++ makes NewAndUnrestricted")]
    NewAndUnrestricted,
    NewWithNoOpener,
}

unsafe extern "C" {
    fn web_html_local_navigable_reload(navigable: *mut c_void);
    fn web_html_navigable_target_name(navigable: *mut c_void) -> usize;
    fn web_html_navigable_container_name_is(navigable: *mut c_void, name: usize) -> bool;
    /// Returns the chosen navigable, or null.
    fn web_html_navigable_choose_a_navigable(
        navigable: *mut c_void,
        name: usize,
        no_opener: bool,
        popup: bool,
        width: Option<&i32>,
        height: Option<&i32>,
        screen_x: Option<&i32>,
        screen_y: Option<&i32>,
        window_type: &mut WindowType,
    ) -> *mut c_void;
    fn web_html_remote_navigable_request_set_opener(navigable: *mut c_void, opener: *mut c_void);
    fn web_html_navigable_set_target_name(navigable: *mut c_void, name: usize);
    fn web_html_navigable_set_closing(navigable: *mut c_void, is_closing: bool);
    fn web_html_navigable_is_script_closable(navigable: *mut c_void) -> bool;
    fn web_html_navigable_is_familiar_with(navigable: *mut c_void, other: *mut c_void) -> bool;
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
        // SAFETY: The navigable is live, and LibWeb returns an owned string.
        unsafe { Utf16String::from_raw_owned(web_html_navigable_target_name(self.0.as_ptr())) }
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
        let mut window_type = WindowType::ExistingOrNone;
        // SAFETY: The navigable is live, the arguments are lent for the call, and LibWeb returns null or a live navigable.
        unsafe {
            let chosen = web_html_navigable_choose_a_navigable(
                self.0.as_ptr(),
                name.raw_identity(),
                no_opener,
                hints.popup,
                hints.width.as_ref(),
                hints.height.as_ref(),
                hints.screen_x.as_ref(),
                hints.screen_y.as_ref(),
                &mut window_type,
            );
            ((!chosen.is_null()).then(|| Self::from_raw(chosen)), window_type)
        }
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
        // SAFETY: Both navigables are live.
        unsafe { web_html_navigable_is_familiar_with(self.0.as_ptr(), other.0.as_ptr()) }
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

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#reload
    pub(crate) fn reload(&self) {
        // SAFETY: The navigable is live.
        unsafe { web_html_local_navigable_reload(self.0.as_ptr()) };
    }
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
