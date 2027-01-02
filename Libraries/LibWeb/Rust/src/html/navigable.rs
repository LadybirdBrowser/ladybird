/*
 * Copyright (c) 2026-present, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2022-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023-2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2025, Luke Wilde <luke@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Navigables, https://html.spec.whatwg.org/multipage/document-sequences.html#navigable
//!
//! C++ embeds a [`NavigableCore`] in every HTML::Navigable and a [`LocalNavigableCore`] in every HTML::LocalNavigable,
//! and keeps the rest of the state of a navigable.

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;
use std::rc::Rc;

use ak::Utf16String;
use libgc_api::capi::GCVisitor;
use libgc_api::{ForeignCellRoot, Trace, WeakImpl};
use liburl_rust::{
    FfiOrigin, RustUrl, Url,
    origin::{OpaqueOriginKind, Origin},
    url::ExcludeFragment,
};
use libwebcommon_rust::html::cross_process_id::CrossProcessId;
use libwebcommon_rust::html::sandboxing_flag_set::SandboxingFlagSet;
use libwebcommon_rust::html::url_length::is_url_too_long_to_navigate_to;

use super::browsing_context::{BrowsingContextRef, RawNullableBrowsingContextRef};
use super::content_viewport::map_rect_to_page;
use super::document_lifecycle::{
    abort_a_document_and_its_descendants, root_node, rooted_node, steps_to_fire_beforeunload,
};
use super::event_loop::task::{TaskSource, queue_a_global_task};
use super::iframe::stop_lazy_loading;
use super::lazy_loading_element::will_lazy_load_element;
use super::navigable_container::{about_blank, node_navigable, url_matches_about_blank, url_matches_about_srcdoc};
use super::navigation_hooks;
use super::navigation_rate_limit::NavigationRateLimit;
use super::session_history_entry::{SessionHistoryEntry, SessionHistoryEntryField};
use super::web_view_hints::WebViewHints;
use super::window_hooks;
use super::window_proxy::WindowProxyCore;
use crate::crypto::crypto::generate_random_uuid;
use crate::css::css_pixels::{CssPixelPoint, CssPixelRect};
use crate::dom::bindings::may_run_script_and_node as main_thread_and_node_of_call;
use crate::dom::document::{inclusive_ancestor_navigables, inclusive_descendant_navigables, is_fully_active};
use crate::dom::document_load_event_delayer::{DocumentLoadEventDelayer, anything_is_delaying_the_load_event};
use crate::dom::event_target::EventTargetRef;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::{DocumentLifecycleFlag, DocumentLoadingFlag, DocumentMember, NodeMember};
use crate::dom::node_ref::{NodeRef, NullableNodeRef, RawNodeRef, RawNullableNodeRef};
use crate::dom::prefix::OpaqueCxx;
use crate::dom::rendering_pending::{RenderingPendingReason, set_rendering_pending};
use crate::dom::trace::{InterfaceObjectMember, InterfaceObjectRef, WrappableMember};
use crate::html::keyboard_scroll::KeyboardScrollField;
use crate::layout::used_values::FfiCssPixelRect;
use crate::stage::MayRunScript;
use crate::stage::script_calls;
use crate::stage::{MainThread, OnMainThread};

crate::stage::main_thread_ffi_entries!(without_host);

/// Receives a URL::FFI::FfiOrigin or URL::FFI::RustUrl that C++ lends for the call.
pub(crate) type ReceiveLentValue = unsafe extern "C" fn(context: *mut c_void, value: *const c_void);

pub(crate) type ReceiveNavigable = unsafe extern "C" fn(context: *mut c_void, navigable: RawNavigableRef);

unsafe extern "C" {
    // None of these runs script, or updates style or layout.
    /// `navigable` must be an HTML::RemoteNavigable.
    fn web_html_remote_navigable_for_each_child_navigable(
        navigable: RawNavigableRef,
        context: *mut c_void,
        receive: ReceiveNavigable,
    );
    fn web_html_local_navigable_report_state_to_remote_container(navigable: RawLocalNavigableRef);
    /// Tells the Hub process that the navigation of `navigable` with the ID `navigation_id`, the raw word of a string,
    /// stopped.
    fn web_html_local_navigable_report_navigation_stopped(navigable: RawLocalNavigableRef, navigation_id: usize);
    fn web_html_local_navigable_should_block_pop_ups(navigable: RawLocalNavigableRef) -> bool;
    fn web_html_local_navigable_is_provisional(navigable: RawLocalNavigableRef) -> bool;
    fn web_html_document_cross_process_id(document: RawNodeRef, id: &mut CrossProcessId);
    /// Writes `window_type`, and returns a web view to pass to [`web_html_create_a_new_top_level_traversable`] once, or
    /// returns null. `name` is the raw word of a string.
    fn web_html_local_navigable_request_a_new_web_view(
        navigable: RawLocalNavigableRef,
        name: usize,
        no_opener: bool,
        activate_tab: ActivateTab,
        hints: &FfiWebViewHints<'_>,
        window_type: &mut WindowType,
    ) -> *mut c_void;
    /// `navigable` must be an HTML::LocalTraversableNavigable.
    fn web_html_local_navigable_set_is_created_by_web_content(
        navigable: RawLocalNavigableRef,
        is_created_by_web_content: bool,
    );
    /// The target name of `navigable`, a string that the caller owns.
    fn web_html_navigable_target_name(navigable: RawNavigableRef) -> usize;
    /// Calls `receive` with the navigable that each top-level browsing context in the group of that of `navigable`, a
    /// top-level traversable, is active in.
    fn web_html_navigable_for_each_top_level_navigable_in_browsing_context_group(
        navigable: RawNavigableRef,
        context: *mut c_void,
        receive: ReceiveNavigable,
    );
    /// `navigable` must be an HTML::RemoteNavigable.
    fn web_html_remote_navigable_active_browsing_context_is_auxiliary(navigable: RawNavigableRef) -> bool;
    /// The navigable that the opener browsing context of the active browsing context of `navigable`, which must be an
    /// HTML::RemoteNavigable, is active in, or null.
    fn web_html_remote_navigable_active_browsing_context_opener_navigable(
        navigable: RawNavigableRef,
    ) -> RawNullableNavigableRef;
    /// The active HTML::WindowProxy of `navigable`, which must be an HTML::RemoteNavigable.
    fn web_html_remote_navigable_active_window_proxy(navigable: RawNavigableRef) -> *mut c_void;
    /// `navigable` must be an HTML::RemoteNavigable.
    fn web_html_remote_navigable_delays_the_load_event_of_its_container(navigable: RawNavigableRef) -> bool;
    /// Calls `receive` with the URL of the active document of `navigable`, which must be an HTML::RemoteNavigable.
    fn web_html_remote_navigable_active_document_url(
        navigable: RawNavigableRef,
        context: *mut c_void,
        receive: ReceiveLentValue,
    );
    /// Calls `receive` with the origin of the active document of `navigable`, which must be an HTML::RemoteNavigable.
    fn web_html_remote_navigable_active_document_origin(
        navigable: RawNavigableRef,
        context: *mut c_void,
        receive: ReceiveLentValue,
    );
    /// `navigable` must be an HTML::RemoteNavigable.
    fn web_html_remote_navigable_active_document_sandboxing_flag_set(navigable: RawNavigableRef) -> SandboxingFlagSet;
    /// `navigable` must be an HTML::RemoteNavigable.
    fn web_html_remote_navigable_active_document_has_cross_site_ancestor(navigable: RawNavigableRef) -> bool;
    fn web_html_remote_navigable_active_window_has_sticky_activation(navigable: RawNavigableRef) -> bool;
    /// `navigable` must be an HTML::RemoteNavigable.
    fn web_html_remote_navigable_active_document_is_fully_active(navigable: RawNavigableRef) -> bool;
    /// The one permitted sandboxed navigator of the active browsing context of `navigable`, which must be an
    /// HTML::RemoteNavigable, or null.
    fn web_html_remote_navigable_one_permitted_sandboxed_navigator(
        navigable: RawNavigableRef,
    ) -> RawNullableNavigableRef;
    fn web_html_snapshot_source_snapshot_params(source_document: RawNullableNodeRef) -> SourceSnapshotParams;
    /// Asks the browser process to keep the blob URL entry of `url`, a URL::FFI::RustUrl.
    fn web_html_retain_blob_url_entry(source_document: RawNodeRef, navigable: RawNavigableRef, url: *const c_void);
}

script_calls! {
    fn web_html_navigable_set_has_been_destroyed(navigable: RawNavigableRef);
    fn web_html_create_a_new_top_level_traversable(
        web_view: NonNull<c_void>,
        opener: RawNullableBrowsingContextRef,
        popup_sandboxing_flags: SandboxingFlagSet,
    ) -> RawLocalNavigableRef;
    /// Runs the steps of navigate from step 9 on.
    fn web_html_continue_navigation(
        navigable: RawNavigableRef,
        url: *const c_void,
        params: &NavigateParams,
        snapshots: &NavigationSnapshots,
    );
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#user-navigation-involvement
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UserNavigationInvolvement {
    BrowserUI,
    Activation,
    None,
}

/// The windowType that the rules for choosing a navigable return, laid out as HTML::WindowType.
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowType {
    ExistingOrNone,
    NewAndUnrestricted,
    NewWithNoOpener,
}

#[repr(C)]
pub struct FfiWebViewHints<'a> {
    popup: bool,
    width: Option<&'a i32>,
    height: Option<&'a i32>,
    screen_x: Option<&'a i32>,
    screen_y: Option<&'a i32>,
}

struct NewWebView {
    web_view: NonNull<c_void>,
    window_type: WindowType,
}

/// Laid out as HTML::ActivateTab.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivateTab {
    Yes,
    No,
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigationhistorybehavior
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavigationHistoryBehavior {
    Auto,
    Push,
    Replace,
}

/// https://w3c.github.io/webappsec-csp/#navigation-type
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CspNavigationType {
    FormSubmission,
    Other,
}

/// The arguments of navigate besides navigable, url and sourceDocument.
#[repr(C)]
pub struct NavigateParams {
    /// The HTML::NavigateParams with the arguments that only callers in C++ give, or null.
    pub cxx_params: *mut c_void,
    /// The raw word of documentResource where a caller in Rust gives a string, or 0.
    pub srcdoc: usize,
    /// The raw word of the navigationId to use, or 0 to generate one.
    pub navigation_id: usize,
    /// The ReferrerPolicy::ReferrerPolicy.
    pub referrer_policy: usize,
    pub source_element: NullableNodeRef,
    pub history_handling: NavigationHistoryBehavior,
    pub user_involvement: UserNavigationInvolvement,
    pub is_initial_insertion: bool,
    pub exceptions_enabled: bool,
    /// Whether `cxx_params` has a documentResource.
    pub has_cxx_document_resource: bool,
    pub has_response: bool,
    pub has_form_data_entry_list: bool,
}

impl Default for NavigateParams {
    fn default() -> Self {
        Self {
            cxx_params: core::ptr::null_mut(),
            srcdoc: 0,
            navigation_id: 0,
            referrer_policy: 0,
            source_element: None.into(),
            history_handling: NavigationHistoryBehavior::Auto,
            user_involvement: UserNavigationInvolvement::None,
            is_initial_insertion: false,
            exceptions_enabled: false,
            has_cxx_document_resource: false,
            has_response: false,
            has_form_data_entry_list: false,
        }
    }
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#source-snapshot-params
#[repr(C)]
pub struct SourceSnapshotParams {
    /// The HTML::SourceSnapshotParams.
    pub cell: NonNull<c_void>,
    pub has_transient_activation: bool,
    /// The bits of the sandboxing flag set.
    pub sandboxing_flags: u32,
}

/// What the first steps of navigate leave for the rest.
#[repr(C)]
pub struct NavigationSnapshots {
    /// The HTML::SourceSnapshotParams.
    pub source_snapshot_params: NonNull<c_void>,
    /// The URL::FFI::FfiOrigin.
    pub initiator_origin: *const c_void,
    /// The URL::FFI::RustUrl.
    pub initiator_base_url: *const c_void,
    /// The raw word of navigationId.
    pub navigation_id: usize,
    pub csp_navigation_type: CspNavigationType,
}

/// navigate throws a "SecurityError" DOMException.
#[derive(Debug)]
pub struct SecurityError;

/// An HTML::Navigable, held on the stack, which keeps it alive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub struct NavigableRef(NonNull<c_void>);

/// A navigable, as a function that crosses to C++ takes or returns it, see [`crate::dom::node_ref::RawNodeRef`].
pub type RawNavigableRef = NavigableRef;

/// An HTML::LocalNavigable, whose document this process hosts, held on the stack, which keeps it alive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub struct LocalNavigableRef(NavigableRef);

/// A local navigable, as a function that crosses to C++ takes or returns it.
pub type RawLocalNavigableRef = LocalNavigableRef;

/// A navigable or null, as C++ hands one over.
#[derive(Clone, Copy)]
#[repr(transparent)]
pub struct NullableNavigableRef(Option<NavigableRef>);

/// A navigable or null, as a function that crosses to C++ takes or returns it.
pub type RawNullableNavigableRef = NullableNavigableRef;

impl From<Option<NavigableRef>> for NullableNavigableRef {
    fn from(navigable: Option<NavigableRef>) -> Self {
        Self(navigable)
    }
}

impl From<NullableNavigableRef> for Option<NavigableRef> {
    fn from(navigable: NullableNavigableRef) -> Self {
        navigable.0
    }
}

impl core::ops::Deref for LocalNavigableRef {
    type Target = NavigableRef;

    fn deref(&self) -> &NavigableRef {
        &self.0
    }
}

/// A field that holds a navigable or null, laid out as C++'s GC::Member<HTML::Navigable>.
#[derive(Trace)]
#[repr(transparent)]
pub struct NavigableMember(WrappableMember);

impl NavigableMember {
    pub(super) const fn null() -> Self {
        Self(WrappableMember::null())
    }

    pub(super) fn get(&self) -> Option<NavigableRef> {
        self.0.get().map(NavigableRef)
    }

    pub(super) fn set(&self, navigable: Option<NavigableRef>) {
        match navigable {
            Some(navigable) => self.0.set(navigable.0),
            None => self.0.clear(),
        }
    }
}

/// C++ reads the field as a GC::WeakImpl const*.
#[repr(transparent)]
pub struct WeakNavigableMember(Cell<Option<WeakImpl>>);

impl WeakNavigableMember {
    pub(crate) const fn null() -> Self {
        Self(Cell::new(None))
    }

    pub(crate) fn get(&self) -> Option<LocalNavigableRef> {
        // SAFETY: Only this module writes the field, never while it is read, and on the main thread.
        let weak = unsafe { &*self.0.as_ptr() };
        // SAFETY: The cell of a live weak reference is a live local navigable.
        weak.as_ref()?
            .cell()
            .map(|cell| LocalNavigableRef(unsafe { NavigableRef::from_cell(cell) }))
    }

    pub(crate) fn set(&self, _: &MainThread<'_>, navigable: Option<LocalNavigableRef>) {
        // SAFETY: The navigable is a live cell, and the caller is on the main thread, which owns the heap.
        let weak = navigable.map(|navigable| unsafe { WeakImpl::for_cell(navigable.0.0) });
        drop(self.0.replace(weak));
    }
}

/// A Location, laid out as C++'s GC::Member<Bindings::RustInterfaceCell>.
#[derive(Trace)]
#[repr(transparent)]
pub struct LocationMember(InterfaceObjectMember);

/// The state of a navigable that Rust keeps.
#[derive(Trace)]
#[repr(C)]
pub struct NavigableCore {
    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-id
    #[gc(untraced)]
    id: Cell<CrossProcessId>,
    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-parent
    parent: NavigableMember,
    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-container
    container: NodeMember,
    /// The Location of the active window while another process hosts it, once script asked for it.
    remote_location: LocationMember,
    /// https://github.com/whatwg/html/issues/9690
    #[gc(untraced)]
    has_been_destroyed: Cell<bool>,
    #[gc(untraced)]
    is_local: Cell<bool>,
}

/// The start of every HTML::Navigable.
#[repr(C)]
pub struct NavigablePrefix {
    cell: OpaqueCxx<u64, 2>,
    core: NavigableCore,
    page: OpaqueCxx<u64, 1>,
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#ongoing-navigation
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OngoingNavigation {
    NavigationId(Utf16String),
    Traversal,
}

#[repr(transparent)]
pub struct OngoingNavigationField(Cell<Option<Box<OngoingNavigation>>>);

const _: () = assert!(size_of::<OngoingNavigationField>() == size_of::<*const c_void>());

impl OngoingNavigationField {
    fn get(&self) -> Option<OngoingNavigation> {
        let ongoing_navigation = self.0.take();
        let copy = ongoing_navigation.as_deref().cloned();
        self.0.set(ongoing_navigation);
        copy
    }

    fn set(&self, ongoing_navigation: Option<OngoingNavigation>) {
        self.0.set(ongoing_navigation.map(Box::new));
    }
}

/// A navigation the Hub process is to continue: it checks unloading, then creates the navigation params.
struct NavigationParkedForPopulation {
    navigation_id: Utf16String,
    /// The document this process checked if unloading is canceled for, which leaves step 25.3 of navigate to it.
    document_checked_for_unloading: Option<CrossProcessId>,
}

#[derive(Default)]
struct PendingNavigations {
    parked_for_population: Vec<NavigationParkedForPopulation>,
    /// The navigation IDs of javascript: URL navigations whose navigate to a javascript: URL task is queued.
    queued_javascript_urls: Vec<Utf16String>,
}

#[repr(transparent)]
pub struct PendingNavigationsField(Cell<Option<Box<PendingNavigations>>>);

const _: () = assert!(size_of::<PendingNavigationsField>() == size_of::<*const c_void>());

impl PendingNavigationsField {
    /// `access` must not use the field.
    fn with<R>(&self, access: impl FnOnce(&mut PendingNavigations) -> R) -> R {
        let mut pending_navigations = self.0.take().unwrap_or_default();
        let result = access(&mut pending_navigations);
        self.0.set(Some(pending_navigations));
        result
    }
}

#[repr(transparent)]
pub struct LoadEventDelayerField(Cell<Option<Box<DocumentLoadEventDelayer>>>);

const _: () = assert!(size_of::<LoadEventDelayerField>() == size_of::<*const c_void>());

#[derive(Trace)]
#[repr(C)]
pub struct LocalNavigableCore {
    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-document
    // AD-HOC: Held here rather than by the active session history entry.
    active_document: DocumentMember,
    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-active-history-entry
    #[gc(untraced)]
    active_session_history_entry: SessionHistoryEntryField,
    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#ongoing-navigation
    #[gc(untraced)]
    ongoing_navigation: OngoingNavigationField,
    #[gc(untraced)]
    pending_navigations: PendingNavigationsField,
    #[gc(untraced)]
    container_document_load_event_delayer: LoadEventDelayerField,
    /// https://html.spec.whatwg.org/multipage/document-sequences.html#delaying-load-events-mode
    #[gc(untraced)]
    is_delaying_load_events: Cell<bool>,
    /// https://html.spec.whatwg.org/multipage/document-sequences.html#is-closing
    #[gc(untraced)]
    is_closing: Cell<bool>,
    /// Where the viewport is scrolled to, and its size.
    #[gc(untraced)]
    viewport_rect: Cell<FfiCssPixelRect>,
    /// Whether the next frame has to show something else than the last one did.
    #[gc(untraced)]
    needs_repaint: Cell<bool>,
    /// Whether the next frame records the display list of the active document again.
    #[gc(untraced)]
    needs_to_record_display_list: Cell<bool>,
    #[gc(untraced)]
    keyboard_scroll: KeyboardScrollField,
    #[gc(untraced)]
    navigation_rate_limit: NavigationRateLimit,
    /// The effective zoom of the box of the container that shows the navigable, or 1 where another process hosts that.
    #[gc(untraced)]
    container_zoom: Cell<f64>,
}

/// The start of every HTML::LocalNavigable.
#[repr(C)]
pub struct LocalNavigablePrefix {
    navigable: NavigablePrefix,
    core: LocalNavigableCore,
}

impl NavigableRef {
    /// # Safety
    ///
    /// `cell` must be the start of a live HTML::Navigable, which the caller keeps alive for as long as the reference is
    /// held.
    pub unsafe fn from_cell(cell: NonNull<c_void>) -> Self {
        Self(cell)
    }

    pub fn as_ptr(self) -> *mut c_void {
        self.0.as_ptr()
    }

    fn core(&self) -> &NavigableCore {
        // SAFETY: The navigable is live, and every Navigable starts with a NavigablePrefix, which Navigable.cpp asserts.
        unsafe { &self.0.cast::<NavigablePrefix>().as_ref().core }
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-id
    pub fn id(self) -> CrossProcessId {
        self.core().id.get()
    }

    pub fn as_local(self) -> Option<LocalNavigableRef> {
        self.core().is_local.get().then_some(LocalNavigableRef(self))
    }

    /// # Safety
    ///
    /// The navigable must be an HTML::LocalNavigable.
    pub unsafe fn as_local_unchecked(self) -> LocalNavigableRef {
        LocalNavigableRef(self)
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-parent
    pub fn parent(self) -> Option<NavigableRef> {
        self.core().parent.get()
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-container
    pub fn container(self) -> Option<NodeRef> {
        // SAFETY: The navigable keeps its container alive.
        self.core()
            .container
            .get()
            .map(|container| unsafe { NodeRef::from_pointer(container) })
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-container
    pub(super) fn set_container(self, container: Option<NodeRef>) {
        self.core().container.set(container.map(NodeRef::pointer));
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-container-document
    pub fn container_document(self) -> Option<NodeRef> {
        // 1. If navigable's container is null, then return null.
        // 2. Return navigable's container's node document.
        self.container().map(NodeRef::document)
    }

    /// https://github.com/whatwg/html/issues/9690
    pub fn has_been_destroyed(self) -> bool {
        self.core().has_been_destroyed.get()
    }

    /// The Location of the active window, which another process hosts, if script asked for it before.
    pub fn remote_location(self) -> Option<InterfaceObjectRef> {
        self.core().remote_location.0.get()
    }

    pub fn set_remote_location(self, location: InterfaceObjectRef) {
        self.core().remote_location.0.set(location);
    }

    /// https://github.com/whatwg/html/issues/9690
    pub(super) fn set_has_been_destroyed(self, main_thread: &mut MayRunScript<'_>) {
        // SAFETY: The navigable is live.
        unsafe { web_html_navigable_set_has_been_destroyed(main_thread, self) };
    }

    /// The navigable and its ancestors, from the innermost one out.
    pub(crate) fn inclusive_ancestors(self) -> impl Iterator<Item = NavigableRef> {
        core::iter::successors(Some(self), |navigable| navigable.parent())
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#inclusive-descendant-navigables
    pub(crate) fn active_document_inclusive_descendant_navigables(self) -> Vec<ForeignCellRoot> {
        if let Some(navigable) = self.as_local() {
            // AD-HOC: Skip a navigable that doesn't have an active document.
            return navigable
                .active_document()
                .map_or_else(Vec::new, inclusive_descendant_navigables);
        }

        // NB: The Hub process replicates the subtree of a navigable that another process hosts.
        let mut navigables = vec![root_navigable(self)];
        // SAFETY: The navigable is live, and another process hosts it.
        let children = root_navigables(|context, receive| unsafe {
            web_html_remote_navigable_for_each_child_navigable(self, context, receive);
        });
        for child in &children {
            navigables.extend(rooted_navigable(child).active_document_inclusive_descendant_navigables());
        }
        navigables
    }

    pub(crate) fn active_document_is_fully_active(self) -> bool {
        match self.as_local() {
            Some(navigable) => navigable.active_document().is_some_and(is_fully_active),
            // SAFETY: The navigable is live, and another process hosts it.
            None => unsafe { web_html_remote_navigable_active_document_is_fully_active(self) },
        }
    }

    pub(super) fn is_ancestor_of(self, other: NavigableRef) -> bool {
        other.inclusive_ancestors().skip(1).any(|ancestor| ancestor == self)
    }

    // AD-HOC: Destroying a child navigable detaches its subtree from the traversable, although the documents in that
    //         subtree keep their navigable until the destruction's unload steps complete. The spec destroys each of those
    //         documents from a queued task, so the node navigable of a removed iframe's documents stays non-null — leaving
    //         them reporting their child navigables long after the removal. Other engines detach the whole subtree at once.
    pub fn is_in_a_destroyed_subtree(self) -> bool {
        self.inclusive_ancestors().any(NavigableRef::has_been_destroyed)
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-top
    pub fn top_level_traversable(self) -> NavigableRef {
        // 1. Let navigable be inputNavigable.
        let mut navigable = self;

        // 2. While navigable's parent is not null, set navigable to navigable's parent.
        while let Some(parent) = navigable.parent() {
            navigable = parent;
        }

        // 3. Return navigable.
        navigable
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#top-level-traversable
    pub fn is_top_level_traversable(self) -> bool {
        // A top-level traversable is a traversable navigable with a null parent.
        // NB: Every navigable with a null parent is a traversable navigable.
        self.parent().is_none()
    }

    pub(crate) fn active_document_url(self) -> Option<Url> {
        match self.as_local() {
            Some(navigable) => navigable
                .active_document()
                .map(|document| Url::clone(&document.document_core().url.get())),
            // SAFETY: The navigable is live, and another process hosts it.
            None => receive_from(|context| unsafe {
                web_html_remote_navigable_active_document_url(self, context, receive_url);
            }),
        }
    }

    pub fn active_document_origin(self) -> Option<Origin> {
        match self.as_local() {
            Some(navigable) => navigable
                .active_document()
                .map(|document| Origin::clone(&document.document_core().origin.get())),
            // SAFETY: The navigable is live, and another process hosts it.
            None => receive_from(|context| unsafe {
                web_html_remote_navigable_active_document_origin(self, context, receive_origin);
            }),
        }
    }

    pub(crate) fn active_document_sandboxing_flag_set(self) -> SandboxingFlagSet {
        match self.as_local() {
            Some(navigable) => navigable
                .active_document()
                .map_or_else(SandboxingFlagSet::default, |document| {
                    document.document_core().active_sandboxing_flag_set()
                }),
            // SAFETY: The navigable is live, and another process hosts it.
            None => unsafe { web_html_remote_navigable_active_document_sandboxing_flag_set(self) },
        }
    }

    /// Whether the active window of the navigable, which another process hosts, has sticky activation.
    pub fn remote_active_window_has_sticky_activation(self) -> bool {
        // SAFETY: The navigable is live, and another process hosts it.
        unsafe { web_html_remote_navigable_active_window_has_sticky_activation(self) }
    }

    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#script-settings-for-window-objects:concept-settings-object-has-cross-site-ancestor
    // NB: Run with the navigable as window's navigable, which is null while a navigation that reuses the Window of an
    //     initial about:blank populates its next document, and once the navigable is destroyed.
    pub fn active_document_has_cross_site_ancestor(self) -> bool {
        let Some(navigable) = self.as_local() else {
            // SAFETY: The navigable is live, and another process hosts it.
            return unsafe { web_html_remote_navigable_active_document_has_cross_site_ancestor(self) };
        };

        // NB: A navigable whose document was destroyed has no active document, while the navigables of iframes removed as
        //     that document unloaded still have theirs. Conservatively treat it as a third-party context.
        let Some(active_document) = navigable.active_document() else {
            return true;
        };

        // 1. If window's navigable's parent is null, then return false.
        let Some(parent) = navigable.parent() else {
            return false;
        };

        // 2. Let parentDocument be window's navigable's parent's active document.
        // 3. If parentDocument's relevant settings object's has cross-site ancestor is true, then return true.
        if parent.active_document_has_cross_site_ancestor() {
            return true;
        }

        // 4. If parentDocument's origin is not same site with window's associated Document's origin, then return true.
        let parent_document_origin = parent
            .active_document_origin()
            .expect("the parent of a navigable has an active document");
        if !parent_document_origin.is_same_site(&active_document.document_core().origin.get()) {
            return true;
        }

        // 5. Return false.
        false
    }

    /// The active HTML::WindowProxy of the navigable, or null.
    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-wp
    pub fn active_window_proxy(self) -> *mut c_void {
        match self.as_local() {
            // A navigable's active WindowProxy is its active browsing context's associated WindowProxy.
            Some(navigable) => navigable
                .active_browsing_context()
                .and_then(BrowsingContextRef::window_proxy)
                .map_or(core::ptr::null_mut(), NonNull::as_ptr),
            // SAFETY: The navigable is live, and another process hosts it.
            None => unsafe { web_html_remote_navigable_active_window_proxy(self) },
        }
    }

    /// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#potentially-delays-the-load-event
    pub(super) fn delays_the_load_event_of_its_container(self) -> bool {
        let Some(navigable) = self.as_local() else {
            // SAFETY: The navigable is live, and another process hosts it.
            return unsafe { web_html_remote_navigable_delays_the_load_event_of_its_container(self) };
        };

        // AD-HOC: A destroyed document leaves its navigable without an active document until the next one is activated
        //         or the navigable itself goes away, which the specification has no state for. A document that does not
        //         exist is not ready for post-load tasks.
        let Some(document) = navigable.active_document() else {
            return true;
        };

        // - element's content navigable's active document is not ready for post-load tasks;
        // AD-HOC: A document whose parser was aborted never becomes ready for post-load tasks, since only parsing to the
        //         end makes it ready, so it would delay its container's load event forever. It stops delaying it instead.
        if !document.document_core().is_ready_for_post_load_tasks()
            && !document
                .document_core()
                .has_loading_flag(DocumentLoadingFlag::ActiveParserWasAborted)
        {
            return true;
        }

        // - element's content navigable's is delaying load events is true; or
        if navigable.local_core().is_delaying_load_events.get() {
            return true;
        }

        // - anything is delaying the load event of element's content navigable's active document.
        anything_is_delaying_the_load_event(document)
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-target
    pub fn target_name(self) -> Utf16String {
        // SAFETY: The navigable is live, and C++ returns an owned string.
        unsafe { Utf16String::from_raw_owned(web_html_navigable_target_name(self)) }
    }

    fn active_browsing_context_is_auxiliary(self) -> bool {
        match self.as_local() {
            Some(navigable) => navigable
                .active_browsing_context()
                .is_some_and(BrowsingContextRef::is_auxiliary),
            // SAFETY: The navigable is live, and another process hosts it.
            None => unsafe { web_html_remote_navigable_active_browsing_context_is_auxiliary(self) },
        }
    }

    pub fn active_browsing_context_opener_navigable(self) -> Option<NavigableRef> {
        match self.as_local() {
            Some(navigable) => navigable.active_browsing_context()?.opener_navigable(),
            // SAFETY: The navigable is live, and another process hosts it.
            None => unsafe { web_html_remote_navigable_active_browsing_context_opener_navigable(self) }.into(),
        }
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#familiar-with
    // AD-HOC: Stated on the navigables whose active browsing contexts are compared, since the browsing context of a
    //         navigable another process hosts is there, while what the algorithm needs is replicated here.
    pub fn is_familiar_with(self, other: NavigableRef) -> bool {
        // A browsing context A is familiar with a second browsing context B if the following algorithm returns true:
        let a = self;
        let b = other;

        if a.is_directly_familiar_with(b) {
            return true;
        }

        // 3. If B is an auxiliary browsing context and A is familiar with B's opener browsing context, then return true.
        // AD-HOC: Only steps 1, 2 and 4 are run for B's opener browsing context, as openers can form a loop.
        if b.active_browsing_context_is_auxiliary()
            && b.active_browsing_context_opener_navigable()
                .is_some_and(|opener_navigable| a.is_directly_familiar_with(opener_navigable))
        {
            return true;
        }

        // 5. Return false.
        false
    }

    /// Steps 1, 2 and 4 of https://html.spec.whatwg.org/multipage/document-sequences.html#familiar-with
    fn is_directly_familiar_with(self, other: NavigableRef) -> bool {
        let a = self;
        let b = other;
        let a_origin = a
            .active_document_origin()
            .expect("the navigable has an active document");

        // 1. If A's active document's origin is same origin with B's active document's origin, then return true.
        if b.active_document_origin()
            .is_some_and(|b_origin| a_origin.is_same_origin(&b_origin))
        {
            return true;
        }

        // 2. If A's top-level browsing context is B, then return true.
        if a.top_level_traversable() == b {
            return true;
        }

        // 4. If there exists an ancestor browsing context of B whose active document has the same origin as the active
        //    document of A, then return true.
        // NOTE: This includes the case where A is an ancestor browsing context of B.

        // If B's active document is not fully active then it cannot have ancestor browsing context
        if !b.active_document_is_fully_active() {
            return false;
        }

        if b.inclusive_ancestors().skip(1).any(|ancestor| {
            ancestor
                .active_document_origin()
                .expect("the parent of a navigable has an active document")
                .is_same_origin(&a_origin)
        }) {
            return true;
        }

        false
    }

    fn one_permitted_sandboxed_navigator(self) -> Option<NavigableRef> {
        match self.as_local() {
            Some(navigable) => navigable
                .active_browsing_context()?
                .one_permitted_sandboxed_navigator_navigable(),
            // SAFETY: The navigable is live, and another process hosts it.
            None => unsafe { web_html_remote_navigable_one_permitted_sandboxed_navigator(self) }.into(),
        }
    }
}

impl LocalNavigableRef {
    fn local_core(&self) -> &LocalNavigableCore {
        // SAFETY: The navigable is live, and every LocalNavigable starts with a LocalNavigablePrefix, which
        //         LocalNavigable.cpp asserts.
        unsafe { &self.0.0.cast::<LocalNavigablePrefix>().as_ref().core }
    }

    /// The parent of the navigable, if this process hosts the document of that too.
    pub(crate) fn local_parent(self) -> Option<Self> {
        self.parent()?.as_local()
    }

    /// The outermost navigable around this one whose document this process hosts.
    pub fn local_root(self) -> Self {
        core::iter::successors(Some(self), |navigable| navigable.local_parent())
            .last()
            .unwrap_or(self)
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-document
    pub fn active_document(self) -> Option<NodeRef> {
        // SAFETY: The navigable keeps its active document alive.
        self.local_core()
            .active_document
            .get()
            .map(|document| unsafe { NodeRef::from_pointer(document) })
    }

    pub fn navigation_rate_limit(&self) -> &NavigationRateLimit {
        &self.local_core().navigation_rate_limit
    }

    pub(super) fn keyboard_scroll(&self) -> &KeyboardScrollField {
        &self.local_core().keyboard_scroll
    }

    pub(crate) fn needs_repaint(self) -> bool {
        self.local_core().needs_repaint.get()
    }

    pub(crate) fn needs_to_record_display_list(self) -> bool {
        self.local_core().needs_to_record_display_list.get()
    }

    pub(crate) fn set_needs_repaint(self) {
        self.local_core().needs_repaint.set(true);
        if let Some(document) = self.active_document() {
            set_rendering_pending(document, RenderingPendingReason::NeedsRenderingUpdate, 1);
        }
    }

    pub(crate) fn set_needs_to_record_display_list(self) {
        self.local_core().needs_to_record_display_list.set(true);
    }

    /// The effective zoom of the box of the container that shows the navigable. A CSS pixel of its documents is that
    /// many CSS pixels of the container's document.
    pub(crate) fn container_zoom(self) -> f64 {
        self.local_core().container_zoom.get()
    }

    /// The zoom that the containers around the navigable multiply its device pixel ratio by.
    // https://drafts.csswg.org/css-viewport/#zoom-om
    pub fn zoom_from_containers(self) -> f64 {
        core::iter::successors(Some(self), |navigable| navigable.local_parent())
            .map(Self::container_zoom)
            .product()
    }

    /// Where the viewport is scrolled to, and its size.
    pub fn viewport_rect(self) -> CssPixelRect {
        self.local_core().viewport_rect.get().into()
    }

    pub fn viewport_scroll_offset(self) -> CssPixelPoint {
        let viewport = self.viewport_rect();
        CssPixelPoint::new(viewport.x, viewport.y)
    }

    pub(crate) fn set_viewport_scroll_offset(self, offset: CssPixelPoint) {
        let viewport = self.viewport_rect();
        let viewport = CssPixelRect::new(offset.x, offset.y, viewport.width, viewport.height);
        self.local_core().viewport_rect.set(viewport.into());
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#save-persisted-state
    pub fn save_persisted_state(self) {
        // 1. Set the scroll position data of entry to contain the scroll positions for all of entry's document's
        //    restorable scrollable regions.
        if let Some(entry) = self.active_session_history_entry() {
            entry.set_viewport_scroll_position(Some(self.viewport_scroll_offset().into()));
        }

        // FIXME: 2. Optionally, update entry's persisted user state.
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-active-history-entry
    pub fn active_session_history_entry(self) -> Option<Rc<SessionHistoryEntry>> {
        self.local_core().active_session_history_entry.get()
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-active-history-entry
    pub fn set_active_session_history_entry(self, entry: Rc<SessionHistoryEntry>) {
        self.local_core().active_session_history_entry.set(Some(entry));
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-bc
    pub fn active_browsing_context(self) -> Option<BrowsingContextRef> {
        // A navigable's active browsing context is its active document's browsing context.
        self.active_document()?.document_core().browsing_context()
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-window
    pub fn active_window(self) -> Option<NonNull<c_void>> {
        // A navigable's active window is its active WindowProxy's [[Window]].
        let window_proxy = self.active_browsing_context()?.window_proxy()?;
        // SAFETY: The active browsing context of the navigable keeps its WindowProxy alive.
        unsafe { WindowProxyCore::of(window_proxy) }.window()
    }

    /// The active window, as the event target that it is.
    fn active_window_target(self, main_thread: &MainThread<'_>) -> Option<EventTargetRef> {
        self.active_window().map(|window| {
            // SAFETY: The window is live, and its cell starts where its EventTarget does.
            EventTargetRef::from_cell(unsafe { window.cast().as_ref() }, main_thread)
        })
    }

    fn request_a_new_web_view(
        self,
        name: &Utf16String,
        no_opener: bool,
        activate_tab: ActivateTab,
        hints: &WebViewHints,
    ) -> Option<NewWebView> {
        let hints = FfiWebViewHints {
            popup: hints.popup,
            width: hints.width.as_ref(),
            height: hints.height.as_ref(),
            screen_x: hints.screen_x.as_ref(),
            screen_y: hints.screen_y.as_ref(),
        };
        let mut window_type = WindowType::ExistingOrNone;
        // SAFETY: The navigable is live, and the name and the hints live for the call.
        let web_view = unsafe {
            web_html_local_navigable_request_a_new_web_view(
                self,
                name.raw_identity(),
                no_opener,
                activate_tab,
                &hints,
                &mut window_type,
            )
        };
        NonNull::new(web_view).map(|web_view| NewWebView { web_view, window_type })
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#the-rules-for-choosing-a-navigable
    pub(crate) fn choose_a_navigable(
        self,
        main_thread: &mut MayRunScript<'_>,
        name: &Utf16String,
        no_opener: bool,
        activate_tab: ActivateTab,
        hints: &WebViewHints,
    ) -> (Option<NavigableRef>, WindowType) {
        // 1. Let chosen be null.
        let mut chosen = None;

        // 2. Let windowType be "existing or none".
        let mut window_type = WindowType::ExistingOrNone;

        // 3. Let sandboxingFlagSet be currentNavigable's active document's active sandboxing flag set.
        let sandboxing_flag_set = self.active_document_sandboxing_flag_set();

        // 4. If name is the empty string or an ASCII case-insensitive match for "_self", then set chosen to currentNavigable.
        if name.is_empty() || name.as_units().eq_ignore_ascii_case("_self") {
            chosen = Some(*self);
        }
        // 5. Otherwise, if name is an ASCII case-insensitive match for "_parent", set chosen to currentNavigable's parent,
        //    if any, and currentNavigable otherwise.
        else if name.as_units().eq_ignore_ascii_case("_parent") {
            chosen = Some(self.parent().unwrap_or(*self));
        }
        // 6. Otherwise, if name is an ASCII case-insensitive match for "_top", set chosen to currentNavigable's traversable
        //    navigable.
        else if name.as_units().eq_ignore_ascii_case("_top") {
            chosen = Some(self.top_level_traversable());
        }
        // 7. Otherwise, if name is not an ASCII case-insensitive match for "_blank", then set chosen to the result of
        //    finding a navigable by target name given name and currentNavigable.
        else if !name.as_units().eq_ignore_ascii_case("_blank") {
            chosen = self.find_a_navigable_by_target_name(name);
        }

        // 8. If chosen is null, then a new top-level traversable is being requested, and what happens depends on the user
        //    agent's configuration and abilities — it is determined by the rules given for the first applicable option
        //    from the following list:
        if chosen.is_none() {
            // --> If currentNavigable's active window does not have transient activation and the user agent has been
            //     configured to not show popups (i.e., the user agent has a "popup blocker" enabled)
            if self
                .active_window_target(main_thread)
                .is_some_and(|window| !(window_hooks::hooks(main_thread).has_transient_activation)(window.cell()))
                // SAFETY: The navigable is live.
                && unsafe { web_html_local_navigable_should_block_pop_ups(self) }
            {
                // FIXME: The user agent may inform the user that a popup has been blocked.
                ak::dbgln!("Pop-up blocked!");
            }
            // --> If sandboxingFlagSet has the sandboxed auxiliary navigation browsing context flag set
            else if sandboxing_flag_set.contains(SandboxingFlagSet::SANDBOXED_AUXILIARY_NAVIGATION) {
                // FIXME: The user agent may report to a developer console that a popup has been blocked.
                ak::dbgln!("Pop-up blocked!");
            }
            // --> If the user agent has been configured such that in this instance it will create a new top-level traversable
            // NB: The Hub process runs this branch for the traversable it creates, and returns windowType. The renderer
            //     runs it too, for its page of the traversable.
            else if let Some(NewWebView {
                web_view,
                window_type: new_window_type,
            }) = self.request_a_new_web_view(name, no_opener, activate_tab, hints)
            {
                // 1. Consume user activation of currentNavigable's active window.
                let active_window = self
                    .active_window_target(main_thread)
                    .expect("the navigable has an active window");
                (window_hooks::hooks(main_thread).consume_user_activation)(active_window.cell());

                // 2. Set windowType to "new and unrestricted".
                // NB: The Hub process runs steps 2 to 4, as it creates the traversable with or without an opener, and
                //     returns windowType.
                window_type = new_window_type;

                // 3. Let currentDocument be currentNavigable's active document.
                // 4. If currentDocument's opener policy's value is "same-origin" or "same-origin-plus-COEP", and
                //    currentDocument's origin is not same origin with currentDocument's relevant settings object's
                //    top-level origin:
                //    1. Set noopener to true.
                //    2. Set name to "_blank".
                //    3. Set windowType to "new with no opener".
                // NOTE: In the presence of an opener policy, nested documents that are cross-origin with their top-level
                //       browsing context's active document always set noopener to true.
                let no_opener = no_opener || window_type == WindowType::NewWithNoOpener;

                // 5. Let targetName be the empty string.
                // 6. If name is not an ASCII case-insensitive match for "_blank", then set targetName to name.
                // NB: The Hub process gives chosen its target name.

                // 9. If sandboxingFlagSet's sandbox propagates to auxiliary browsing contexts flag is set, then all the
                //    flags that are set in sandboxingFlagSet must be set in chosen's active browsing context's popup
                //    sandboxing flag set.
                // AD-HOC: Done as chosen is created, so that its initial about:blank document is sandboxed.
                //         See https://github.com/whatwg/html/issues/13334
                let popup_sandboxing_flags = if sandboxing_flag_set
                    .contains(SandboxingFlagSet::SANDBOX_PROPAGATES_TO_AUXILIARY_BROWSING_CONTEXTS)
                {
                    sandboxing_flag_set
                } else {
                    SandboxingFlagSet::default()
                };

                // FIXME: Pass currentNavigable in steps 7 and 8.1, as the openerNavigableForWebDriver parameter.
                let traversable = if no_opener {
                    // 7. If noopener is true, then set chosen to the result of creating a new top-level traversable given
                    //    null, targetName, and currentNavigable.
                    // SAFETY: The web view is passed once.
                    unsafe {
                        web_html_create_a_new_top_level_traversable(main_thread, web_view, None, popup_sandboxing_flags)
                    }
                } else {
                    // 8. Otherwise:
                    //    1. Set chosen to the result of creating a new top-level traversable given currentNavigable's
                    //       active browsing context, targetName, and currentNavigable.
                    let opener = self.active_browsing_context();
                    // SAFETY: The web view is passed once, and the opener is live.
                    unsafe {
                        web_html_create_a_new_top_level_traversable(
                            main_thread,
                            web_view,
                            opener,
                            popup_sandboxing_flags,
                        )
                    }
                };
                chosen = Some(*traversable);

                // 8.2. If sandboxingFlagSet's sandboxed navigation browsing context flag is set, then set chosen's active
                //      browsing context's one permitted sandboxed navigator to currentNavigable's active browsing context.
                // AD-HOC: For a noopener popup too, or a sandboxed document could not navigate the popup a target=_blank
                //         link opens. See https://github.com/whatwg/html/issues/12297
                if sandboxing_flag_set.contains(SandboxingFlagSet::SANDBOXED_NAVIGATION) {
                    traversable
                        .active_browsing_context()
                        .expect("a new traversable has an active browsing context")
                        .set_the_one_permitted_sandboxed_navigator(self.active_browsing_context());
                }

                // 10. Set chosen's is created by web content to true.
                // SAFETY: The traversable is live.
                unsafe { web_html_local_navigable_set_is_created_by_web_content(traversable, true) };
            }

            // FIXME: --> If the user agent has been configured such that in this instance it will choose currentNavigable
            //            Set chosen to currentNavigable.

            // FIXME: --> If the user agent has been configured such that in this instance it will not find a navigable
            //            Do nothing.
        }

        // 9. Return chosen and windowType.
        (chosen, window_type)
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#find-a-navigable-by-target-name
    fn find_a_navigable_by_target_name(self, name: &Utf16String) -> Option<NavigableRef> {
        // 1. Let currentDocument be currentNavigable's active document.
        let current_document = self.active_document().expect("the navigable has an active document");

        // 2. Let sourceSnapshotParams be the result of snapshotting source snapshot params given currentDocument.
        // SAFETY: The document is live.
        let source_snapshot_params = unsafe { web_html_snapshot_source_snapshot_params(Some(current_document).into()) };

        // 3. Let subtreesToSearch be an implementation-defined choice of one of the following:
        //    - « currentNavigable's traversable navigable, currentNavigable »
        //    - the inclusive ancestor navigables of currentDocument
        // FIXME: Decide which to use, or wait until the spec picks one.
        let subtrees_to_search = inclusive_ancestor_navigables(current_document);

        // 4. For each subtreeToSearch of subtreesToSearch, in reverse order:
        for subtree_to_search in subtrees_to_search.iter().rev() {
            // 1. Let documentToSearch be subtreeToSearch's active document.
            // 2. For each navigable of the inclusive descendant navigables of documentToSearch:
            // NB: An ancestor's document is in the process hosting it. Its inclusive descendant navigables are the subtree
            //     the Hub process replicates here, with this page's own navigables among them.
            for navigable in rooted_navigable(subtree_to_search).active_document_inclusive_descendant_navigables() {
                let navigable = rooted_navigable(&navigable);

                // 1. If currentNavigable is not allowed by sandboxing to navigate navigable given sourceSnapshotParams,
                //    then optionally continue.
                if !allowed_by_sandboxing_to_navigate(*self, navigable, &source_snapshot_params) {
                    continue;
                }

                // 2. If navigable's target name is name, then return navigable.
                if navigable.target_name() == *name {
                    return Some(navigable);
                }
            }
        }

        // 5. Let currentTopLevelBrowsingContext be currentNavigable's active browsing context's top-level browsing context.
        let current_top_level_traversable = self.top_level_traversable();

        // 6. Let group be currentTopLevelBrowsingContext's group.
        // NB: The Hub process holds the group. It represents the group's top-level browsing contexts here by the
        //     navigables they are active in: those this process hosts, and stand-ins for the rest.
        // SAFETY: The traversable is live.
        let group = root_navigables(|context, receive| unsafe {
            web_html_navigable_for_each_top_level_navigable_in_browsing_context_group(
                current_top_level_traversable,
                context,
                receive,
            );
        });

        // 7. For each topLevelBrowsingContext of group's browsing context set, in an implementation-defined order (the user
        //    agent should pick a consistent ordering, such as the most recently opened, most recently focused, or more
        //    closely related):
        for top_level_traversable in &group {
            let top_level_traversable = rooted_navigable(top_level_traversable);

            // 1. If currentTopLevelBrowsingContext is topLevelBrowsingContext, then continue.
            if top_level_traversable.id() == current_top_level_traversable.id() {
                continue;
            }

            // 2. Let documentToSearch be topLevelBrowsingContext's active document.
            // 3. For each navigable of the inclusive descendant navigables of documentToSearch:
            for navigable in top_level_traversable.active_document_inclusive_descendant_navigables() {
                let navigable = rooted_navigable(&navigable);

                // 1. If currentNavigable's active browsing context is not familiar with navigable's active browsing
                //    context, then continue.
                if !self.is_familiar_with(navigable) {
                    continue;
                }

                // 2. If currentNavigable is not allowed by sandboxing to navigate navigable given sourceSnapshotParams,
                //    then optionally continue.
                if !allowed_by_sandboxing_to_navigate(*self, navigable, &source_snapshot_params) {
                    continue;
                }

                // 3. If navigable's target name is name, then return navigable.
                if navigable.target_name() == *name {
                    return Some(navigable);
                }
            }
        }

        // 8. Return null.
        None
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#is-closing
    pub fn is_closing(self) -> bool {
        self.local_core().is_closing.get()
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#delaying-load-events-mode
    pub fn set_delaying_load_events(self, is_delaying_load_events: bool) {
        self.local_core().is_delaying_load_events.set(is_delaying_load_events);

        // NB: The container document's load event waits on this flag where that document lives: through a delayer when the
        //     document is here, and through the replicated state when it is in another process.
        let delayer = if !is_delaying_load_events {
            None
        } else if let Some(document) = self.container_document() {
            Some(Box::new(DocumentLoadEventDelayer::new(document)))
        } else {
            assert!(self.parent().is_some_and(|parent| parent.as_local().is_none()));
            None
        };
        self.local_core().container_document_load_event_delayer.0.set(delayer);
        self.report_state_to_remote_container();
    }

    /// Tells the container of this navigable, where another process hosts it, what it asks of its content navigable.
    pub(crate) fn report_state_to_remote_container(self) {
        // SAFETY: The navigable is live.
        unsafe { web_html_local_navigable_report_state_to_remote_container(self) };
    }

    // AD-HOC: The spec leaves "is delaying load events" alone when a superseded navigation is dropped; we clear it there
    //         so a dropped navigation does not delay the load event forever. The flag is the navigable's, though, so only
    //         clear it when no newer navigation is ongoing: that one set it as it started and clears it as it ends.
    pub fn stop_delaying_load_events_for_navigation(self, navigation_id: &Utf16String) {
        if let Some(OngoingNavigation::NavigationId(ongoing_navigation_id)) = self.ongoing_navigation()
            && ongoing_navigation_id != *navigation_id
        {
            return;
        }
        self.set_delaying_load_events(false);
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#ongoing-navigation
    pub fn ongoing_navigation(self) -> Option<OngoingNavigation> {
        self.local_core().ongoing_navigation.get()
    }

    /// Can run script.
    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#set-the-ongoing-navigation
    pub(crate) fn set_the_ongoing_navigation(
        self,
        main_thread: &mut MayRunScript<'_>,
        new_value: Option<OngoingNavigation>,
    ) {
        // 1. If navigable's ongoing navigation is equal to newValue, then return.
        if self.ongoing_navigation() == new_value {
            return;
        }

        // 2. Inform the navigation API about aborting navigation given navigable.
        self.inform_the_navigation_api_about_aborting_navigation(main_thread);

        // 3. Set navigable's ongoing navigation to newValue.
        self.set_the_ongoing_navigation_without_informing_the_navigation_api(new_value);
    }

    pub fn set_the_ongoing_navigation_without_informing_the_navigation_api(self, new_value: Option<OngoingNavigation>) {
        self.local_core().ongoing_navigation.set(new_value);
    }

    pub fn is_ongoing_navigation(self, navigation_id: &Utf16String) -> bool {
        matches!(
            self.ongoing_navigation(),
            Some(OngoingNavigation::NavigationId(ongoing_navigation_id)) if ongoing_navigation_id == *navigation_id
        )
    }

    /// Whether this stands in for a navigable that another page hosts.
    pub fn is_provisional(self) -> bool {
        // SAFETY: The navigable is live.
        unsafe { web_html_local_navigable_is_provisional(self) }
    }

    pub fn park_navigation_for_population(
        self,
        navigation_id: Utf16String,
        document_checked_for_unloading: Option<CrossProcessId>,
    ) {
        // An overlapping navigation supersedes the previous one, but the previous navigation's
        // population dispatch can still be in flight. Keep it parked until its response or
        // cancellation arrives so that it can release any load-event delay it owns.
        self.local_core().pending_navigations.with(|pending| {
            pending
                .parked_for_population
                .retain(|parked| parked.navigation_id != navigation_id);
            pending.parked_for_population.push(NavigationParkedForPopulation {
                navigation_id,
                document_checked_for_unloading,
            });
        });
    }

    fn has_navigation_parked_for_population(self, navigation_id: &Utf16String) -> bool {
        self.local_core().pending_navigations.with(|pending| {
            pending
                .parked_for_population
                .iter()
                .any(|parked| parked.navigation_id == *navigation_id)
        })
    }

    fn take_navigation_parked_for_population(
        self,
        navigation_id: &Utf16String,
    ) -> Option<NavigationParkedForPopulation> {
        self.local_core().pending_navigations.with(|pending| {
            let index = pending
                .parked_for_population
                .iter()
                .position(|parked| parked.navigation_id == *navigation_id)?;
            Some(pending.parked_for_population.remove(index))
        })
    }

    fn clear_parked_navigations(self) {
        let had_parked_navigations = self.local_core().pending_navigations.with(|pending| {
            let had_parked_navigations = !pending.parked_for_population.is_empty();
            pending.parked_for_population.clear();
            had_parked_navigations
        });
        if had_parked_navigations {
            self.set_delaying_load_events(false);
        }
    }

    pub fn append_queued_javascript_url_navigation(self, navigation_id: Utf16String) {
        self.local_core()
            .pending_navigations
            .with(|pending| pending.queued_javascript_urls.push(navigation_id));
    }

    /// Answers whether the navigation was queued.
    pub fn remove_queued_javascript_url_navigation(self, navigation_id: &Utf16String) -> bool {
        self.local_core().pending_navigations.with(|pending| {
            let index = pending.queued_javascript_urls.iter().position(|id| id == navigation_id);
            if let Some(index) = index {
                pending.queued_javascript_urls.remove(index);
            }
            index.is_some()
        })
    }

    pub fn has_queued_javascript_url_navigations(self) -> bool {
        self.local_core()
            .pending_navigations
            .with(|pending| !pending.queued_javascript_urls.is_empty())
    }

    /// The ongoing navigation, if it is one to a URL that is not a javascript: URL.
    pub fn ongoing_navigation_to_another_document(self) -> Option<Utf16String> {
        let Some(OngoingNavigation::NavigationId(ongoing_navigation_id)) = self.ongoing_navigation() else {
            return None;
        };
        let is_to_a_javascript_url = self
            .local_core()
            .pending_navigations
            .with(|pending| pending.queued_javascript_urls.contains(&ongoing_navigation_id));
        (!is_to_a_javascript_url).then_some(ongoing_navigation_id)
    }

    fn cancel_queued_javascript_url_navigations(self) {
        let canceled = self
            .local_core()
            .pending_navigations
            .with(|pending| std::mem::take(&mut pending.queued_javascript_urls));
        // NB: A javascript: URL fires no navigate event, so the navigation API has nothing to abort.
        if canceled
            .iter()
            .any(|navigation_id| self.is_ongoing_navigation(navigation_id))
        {
            self.set_the_ongoing_navigation_without_informing_the_navigation_api(None);
        }
    }

    fn is_superseded_by_newer_navigation(self, navigation_id: &Utf16String) -> bool {
        let Some(OngoingNavigation::NavigationId(ongoing_navigation_id)) = self.ongoing_navigation() else {
            return false;
        };
        ongoing_navigation_id != *navigation_id
            && self.local_core().pending_navigations.with(|pending| {
                pending
                    .parked_for_population
                    .iter()
                    .map(|parked| &parked.navigation_id)
                    .chain(&pending.queued_javascript_urls)
                    .any(|pending_navigation_id| *pending_navigation_id == ongoing_navigation_id)
            })
    }

    /// Can run script.
    // AD-HOC: A navigation the Hub process held while another activated a document here does not replace one this
    //         process started meanwhile. The Hub process ends the held one when it hears of the newer one.
    fn adopt_navigation_held_in_hub_process(self, main_thread: &mut MayRunScript<'_>, navigation_id: Utf16String) {
        if self.is_superseded_by_newer_navigation(&navigation_id) {
            return;
        }
        self.adopt_navigation_started_in_hub_process(main_thread, navigation_id);
    }

    /// Can run script.
    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigate
    // NB: The Hub process runs navigate for a navigation from the browser's UI, from a sourceDocument in another process,
    //     or of a document that was lost, but for the steps that need navigable's container or active document. This
    //     process runs those, then the unload check and the first steps of population it is asked for.
    fn adopt_navigation_started_in_hub_process(self, main_thread: &mut MayRunScript<'_>, navigation_id: Utf16String) {
        if self.has_been_destroyed() || self.active_window().is_none() {
            return;
        }

        // 11. Let container be navigable's container.
        let container = self.container();

        // 12. If container is an iframe element and will lazy load element steps given container returns true,
        //     then stop intersection-observing a lazy loading element container and set container's lazy load resumption
        //     steps to null.
        if let Some(container) = container
            && container.class_id() == NodeClassId::HTMLIFrameElement
            && will_lazy_load_element(main_thread, container)
        {
            stop_lazy_loading(main_thread, container);
        }

        // 17. If navigable's parent is non-null, then set navigable's is delaying load events to true.
        if self.parent().is_some() {
            self.set_delaying_load_events(true);
        }

        // 21. Set the ongoing navigation for navigable to navigationId.
        self.set_the_ongoing_navigation(
            main_thread,
            Some(OngoingNavigation::NavigationId(navigation_id.clone())),
        );

        self.park_navigation_for_population(navigation_id, None);
    }

    /// Can run script.
    fn navigation_ended(self, main_thread: &mut MayRunScript<'_>, navigation_id: &Utf16String) {
        let was_parked = self.take_navigation_parked_for_population(navigation_id).is_some();
        let was_ongoing = self.is_ongoing_navigation(navigation_id);
        if was_ongoing {
            self.set_the_ongoing_navigation(main_thread, None);
        }
        // NB: A navigation that is neither ended here before, and what it delays may be another navigation's to delay now.
        if was_parked || was_ongoing {
            self.stop_delaying_load_events_for_navigation(navigation_id);
        }
    }

    /// The navigation keeps delaying load events while it is the ongoing navigation.
    fn navigation_params_creation_started(self, main_thread: &mut MainThread<'_>, navigation_id: &Utf16String) {
        let Some(parked) = self.take_navigation_parked_for_population(navigation_id) else {
            return;
        };
        if self.has_been_destroyed() || self.active_window().is_none() {
            self.set_delaying_load_events(false);
            return;
        }
        if !self.is_ongoing_navigation(navigation_id) {
            self.stop_delaying_load_events_for_navigation(navigation_id);
            return;
        }

        // https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigate
        // 25.3. Queue a global task on the navigation and traversal task source given navigable's active window to abort a
        //       document and its descendants given navigable's active document.
        // NB: The Hub process took the navigation on, and runs this step itself where it checked if unloading is canceled.
        //     Another navigation may have made a new document active since this process checked, which stays.
        let active_document = self
            .active_document()
            .expect("a navigable with an active window has an active document");
        if parked.document_checked_for_unloading == Some(document_cross_process_id(active_document)) {
            queue_a_global_task(
                main_thread,
                active_document,
                TaskSource::NavigationAndTraversal,
                abort_a_document_and_its_descendants,
            );
        }
    }

    /// Runs script.
    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#checking-if-unloading-is-canceled
    // AD-HOC: The spec checks this in parallel, firing beforeunload in tasks it queues. Other engines fire it while the
    //         navigation starts, before the method that started it returns, at the documents they host. We do too where
    //         every document of navigable's active document's inclusive descendant navigables is hosted here and none of
    //         them could show an unload prompt, so that the check cannot be canceled. Answers whether it was checked.
    pub(crate) fn check_if_unloading_is_canceled_without_a_prompt(self, main_thread: &mut MayRunScript<'_>) -> bool {
        let mut documents_to_fire_beforeunload = Vec::new();
        for descendant in self.active_document_inclusive_descendant_navigables() {
            let Some(descendant) = rooted_navigable(&descendant).as_local() else {
                return false;
            };
            if descendant.is_provisional() {
                return false;
            }
            let Some(document) = descendant.active_document() else {
                return false;
            };
            if document.window().is_none() {
                return false;
            }
            // NB: A navigation that a beforeunload handler starts leaves the check to the Hub process, so that handlers
            //     do not fire again inside one another.
            if document.document_core().unload_counter() > 0 {
                return false;
            }
            // NB: Firing beforeunload only shows an unload prompt where the document's relevant global object has sticky
            //     activation and its active sandboxing flag set does not have its sandboxed modals flag set.
            if window_hooks::has_sticky_activation(main_thread, document)
                && !document
                    .document_core()
                    .active_sandboxing_flag_set()
                    .contains(SandboxingFlagSet::SANDBOXED_MODALS)
            {
                return false;
            }
            documents_to_fire_beforeunload.push(root_node(document));
        }

        for document in &documents_to_fire_beforeunload {
            let document = rooted_node(document);
            // NB: An earlier document's beforeunload handler may have removed this one.
            if document
                .document_core()
                .has_lifecycle_flag(DocumentLifecycleFlag::HasBeenDestroyed)
                || !is_fully_active(document)
            {
                continue;
            }
            // NB: Passing unloadPromptShown as true keeps the document from showing a prompt, which none of them could.
            steps_to_fire_beforeunload(main_thread, document, true, &CrossProcessId::default());
        }
        true
    }

    /// Can run script. Sets the ongoing navigation to null, and tells the Hub process of a navigation ID that this stops.
    pub(super) fn stop_ongoing_navigation(self, main_thread: &mut MayRunScript<'_>) {
        let stopped_navigation = self.ongoing_navigation();
        self.set_the_ongoing_navigation(main_thread, None);
        if let Some(OngoingNavigation::NavigationId(navigation_id)) = stopped_navigation {
            self.stop_delaying_load_events_for_navigation(&navigation_id);
            // SAFETY: The navigable is live, and the string lives for the call.
            unsafe { web_html_local_navigable_report_navigation_stopped(self, navigation_id.raw_identity()) };
        }
    }

    /// Can run script. Stops the ongoing navigation, but leaves load events delayed for the document that replaces its.
    pub(crate) fn replace_ongoing_navigation(self, main_thread: &mut MayRunScript<'_>, navigation_id: &Utf16String) {
        self.take_navigation_parked_for_population(navigation_id);
        self.set_the_ongoing_navigation(main_thread, None);
        // SAFETY: The navigable is live, and the string lives for the call.
        unsafe { web_html_local_navigable_report_navigation_stopped(self, navigation_id.raw_identity()) };
    }

    /// Can run script.
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#inform-the-navigation-api-about-aborting-navigation
    pub(super) fn inform_the_navigation_api_about_aborting_navigation(self, main_thread: &mut MayRunScript<'_>) {
        (navigation_hooks::hooks(main_thread)
            .inform_the_navigation_api_about_aborting_navigation
            .get(main_thread))(self);
    }

    /// Can run script.
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#inform-the-navigation-api-about-child-navigable-destruction
    pub(super) fn inform_the_navigation_api_about_child_navigable_destruction(
        self,
        main_thread: &mut MayRunScript<'_>,
    ) {
        // 1. Inform the navigation API about aborting navigation in navigable.
        self.inform_the_navigation_api_about_aborting_navigation(main_thread);

        // FIXME: 2. Let navigation be navigable's active window's navigation API.

        // FIXME: 3. Let traversalAPIMethodTrackers be a clone of navigation's upcoming traverse API method trackers.

        // FIXME: 4. For each apiMethodTracker of traversalAPIMethodTrackers: reject the finished promise for
        //           apiMethodTracker with a new "AbortError" DOMException created in navigation's relevant realm.
    }
}

unsafe extern "C" fn receive_url(context: *mut c_void, url: *const c_void) {
    // SAFETY: The context is the result slot of receive_from(), and C++ lends a valid URL for the call.
    unsafe { *context.cast::<Option<Url>>() = Some((*url.cast::<RustUrl>()).to_url()) };
}

pub(super) unsafe extern "C" fn receive_origin(context: *mut c_void, origin: *const c_void) {
    // SAFETY: The context is the result slot of receive_from(), and C++ lends a valid origin for the call.
    unsafe { *context.cast::<Option<Origin>>() = Some((*origin.cast::<FfiOrigin>()).to_origin()) };
}

/// The value that `query` passes to receive_url() or receive_origin(), which it calls with the context it is given.
pub(super) fn receive_from<T>(query: impl FnOnce(*mut c_void)) -> Option<T> {
    let mut value = None;
    query((&raw mut value).cast());
    value
}

pub(crate) fn root_navigable(navigable: NavigableRef) -> ForeignCellRoot {
    // SAFETY: The navigable is live, and no list of navigables outlives the heap.
    unsafe { ForeignCellRoot::new(navigable.0) }
}

pub(crate) fn rooted_navigable(root: &ForeignCellRoot) -> NavigableRef {
    // SAFETY: The root was made from a navigable, and keeps it alive.
    unsafe { NavigableRef::from_cell(root.cell()) }
}

pub(super) fn root_navigables(for_each: impl FnOnce(*mut c_void, ReceiveNavigable)) -> Vec<ForeignCellRoot> {
    unsafe extern "C" fn receive(context: *mut c_void, navigable: RawNavigableRef) {
        // SAFETY: The context is the list below, which nothing else refers to while the callback runs.
        let navigables = unsafe { &mut *context.cast::<Vec<ForeignCellRoot>>() };
        navigables.push(root_navigable(navigable));
    }
    let mut navigables: Vec<ForeignCellRoot> = Vec::new();
    for_each((&raw mut navigables).cast(), receive);
    navigables
}

/// # Safety
///
/// `receive` must take `context`.
pub(crate) unsafe fn lend_navigables(navigables: &[ForeignCellRoot], context: *mut c_void, receive: ReceiveNavigable) {
    for navigable in navigables {
        // SAFETY: The caller passes the context that the callback takes.
        unsafe { receive(context, rooted_navigable(navigable)) };
    }
}

/// # Safety
///
/// `navigable` must be live, `receive` must take `context`, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigable_active_document_inclusive_descendant_navigables(
    navigable: RawNavigableRef,
    context: *mut c_void,
    receive: ReceiveNavigable,
) {
    let navigables = navigable.active_document_inclusive_descendant_navigables();
    // SAFETY: Guaranteed by the caller.
    unsafe { lend_navigables(&navigables, context, receive) };
}

/// Whether an ancestor of the node navigable of `document` has an active document whose origin is not the same as that of
/// `document`.
pub(super) fn has_cross_origin_ancestor(document: NodeRef) -> bool {
    let Some(navigable) = node_navigable(document) else {
        return false;
    };
    let origin = document.document_core().origin.get();
    navigable.inclusive_ancestors().skip(1).any(|ancestor| {
        ancestor
            .active_document_origin()
            .is_none_or(|ancestor_origin| !origin.is_same_origin(&ancestor_origin))
    })
}

pub(crate) fn document_cross_process_id(document: NodeRef) -> CrossProcessId {
    let mut id = CrossProcessId::default();
    // SAFETY: The document is live.
    unsafe { web_html_document_cross_process_id(document, &mut id) };
    id
}

pub fn urls_equal_excluding_fragments(a: &Url, b: &Url) -> bool {
    a.serialize(ExcludeFragment::Yes) == b.serialize(ExcludeFragment::Yes)
}

/// The number of inclusive ancestor navigables of the node document of `node` whose active document's URL equals `url`
/// with exclude fragments set to true.
pub(super) fn inclusive_ancestor_navigables_with_url(node: NodeRef, url: &Url) -> usize {
    node_navigable(node)
        .into_iter()
        .flat_map(|navigable| navigable.inclusive_ancestors())
        .filter_map(NavigableRef::active_document_url)
        .filter(|active_document_url| urls_equal_excluding_fragments(active_document_url, url))
        .count()
}

// INTEROP: The spec only stops a frame from loading the URL of an ancestor, so a page that gives each copy of itself a
//          new URL nests without end. Like other engines, we limit how deep frames can load documents. URLs that fetch
//          nothing stay allowed at any depth.
fn is_too_deeply_nested_to_load(navigable: NavigableRef, url: &Url, may_navigate_to_a_fragment: bool) -> bool {
    const MAXIMUM_DEPTH: usize = 10;

    if url_matches_about_blank(url) || url_matches_about_srcdoc(url) || url.scheme() == "javascript" {
        return false;
    }

    // A navigation to a fragment of the active document stays in that document.
    if may_navigate_to_a_fragment
        && url.fragment().is_some()
        && navigable
            .active_document_url()
            .is_some_and(|active_url| urls_equal_excluding_fragments(url, &active_url))
    {
        return false;
    }

    navigable.inclusive_ancestors().count() > MAXIMUM_DEPTH
}

/// Whether the node navigable of `document` is too deeply nested to load `url`.
pub fn is_document_too_deeply_nested_to_load(cx: impl OnMainThread, document: &NodeCell, url: &Url) -> bool {
    let (_, document) = main_thread_and_node_of_call(cx, document);
    node_navigable(document).is_some_and(|navigable| is_too_deeply_nested_to_load(*navigable, url, true))
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#snapshotting-source-snapshot-params
pub fn snapshot_source_snapshot_params(cx: impl OnMainThread, source_document: &NodeCell) -> SourceSnapshotParams {
    let (_, source_document) = main_thread_and_node_of_call(cx, source_document);
    // SAFETY: The document is live.
    unsafe { web_html_snapshot_source_snapshot_params(Some(source_document).into()) }
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#allowed-to-navigate
pub fn allowed_by_sandboxing_to_navigate(
    source: NavigableRef,
    target: NavigableRef,
    source_snapshot_params: &SourceSnapshotParams,
) -> bool {
    let has_transient_activation = source_snapshot_params.has_transient_activation;
    let sandboxing_flags = SandboxingFlagSet::from_bits(source_snapshot_params.sandboxing_flags);

    // 1. If source is target, then return true.
    if source == target {
        return true;
    }

    // 2. If source is an ancestor of target, then return true.
    if source.is_ancestor_of(target) {
        return true;
    }

    // 3. If target is a top-level traversable and is an ancestor of source:
    if target.is_top_level_traversable() && target.is_ancestor_of(source) {
        // 1. If sourceSnapshotParams's has transient activation is true, and sourceSnapshotParams's sandboxing flags's
        //    sandboxed top-level navigation with user activation browsing context flag is set, then return false.
        if has_transient_activation
            && sandboxing_flags.contains(SandboxingFlagSet::SANDBOXED_TOP_LEVEL_NAVIGATION_WITH_USER_ACTIVATION)
        {
            return false;
        }

        // 2. If sourceSnapshotParams's has transient activation is false, and sourceSnapshotParams's sandboxing flags's
        //    sandboxed top-level navigation without user activation browsing context flag is set, then return false.
        if !has_transient_activation
            && sandboxing_flags.contains(SandboxingFlagSet::SANDBOXED_TOP_LEVEL_NAVIGATION_WITHOUT_USER_ACTIVATION)
        {
            return false;
        }

        // 3. Return true.
        return true;
    }

    // 4. If target is a top-level traversable and source is the one permitted sandboxed navigator of target, then return
    //    true.
    if target.is_top_level_traversable() && target.one_permitted_sandboxed_navigator() == Some(source) {
        return true;
    }

    // 5. If sourceSnapshotParams's sandboxing flags's sandboxed navigation browsing context flag is set, then return false.
    // 6. Return true.
    !sandboxing_flags.contains(SandboxingFlagSet::SANDBOXED_NAVIGATION)
}

/// Can run script.
/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigate
pub(crate) fn navigate(
    main_thread: &mut MayRunScript<'_>,
    navigable: NavigableRef,
    url: &Url,
    source_document: Option<NodeRef>,
    params: &NavigateParams,
) -> Result<(), SecurityError> {
    // 1. Let cspNavigationType be "form-submission" if formDataEntryList is non-null; otherwise "other".
    let csp_navigation_type = if params.has_form_data_entry_list {
        CspNavigationType::FormSubmission
    } else {
        CspNavigationType::Other
    };

    // 2. Let sourceSnapshotParams be the result of snapshotting source snapshot params given sourceDocument.
    // SAFETY: The document is live.
    let source_snapshot_params = unsafe { web_html_snapshot_source_snapshot_params(source_document.into()) };

    // 3. Let initiatorOriginSnapshot be a new opaque origin.
    let mut initiator_origin_snapshot = Origin::new_opaque(OpaqueOriginKind::Standard);

    // 4. Let initiatorBaseURLSnapshot be about:blank.
    let mut initiator_base_url_snapshot = about_blank();

    match source_document {
        // 5. If sourceDocument is null:
        None => {
            // 1. Assert: userInvolvement is "browser UI".
            assert_eq!(params.user_involvement, UserNavigationInvolvement::BrowserUI);

            // 2. If url's scheme is "javascript", then set initiatorOriginSnapshot to navigable's active document's origin.
            if url.scheme() == "javascript" {
                // NB: Without an active document, there is nothing to run the script in.
                let Some(origin) = navigable.active_document_origin() else {
                    return Ok(());
                };
                initiator_origin_snapshot = origin;
            }
        }
        // 6. Otherwise:
        Some(source_document) => {
            // 1. Assert: userInvolvement is not "browser UI".
            assert_ne!(params.user_involvement, UserNavigationInvolvement::BrowserUI);

            // AD-HOC: sourceDocument can have no node navigable, e.g. a document without a browsing context that a form
            //         moved into after it planned a navigation. There is nothing to navigate from.
            let Some(source_navigable) = node_navigable(source_document) else {
                return Ok(());
            };

            // 2. If sourceDocument's node navigable is not allowed by sandboxing to navigate navigable given
            //    sourceSnapshotParams:
            if !allowed_by_sandboxing_to_navigate(*source_navigable, navigable, &source_snapshot_params) {
                // 1. If exceptionsEnabled is true, then throw a "SecurityError" DOMException.
                if params.exceptions_enabled {
                    return Err(SecurityError);
                }

                // 2. Return.
                return Ok(());
            }

            // 3. Set initiatorOriginSnapshot to sourceDocument's origin.
            initiator_origin_snapshot = Origin::clone(&source_document.document_core().origin.get());

            // 4. Set initiatorBaseURLSnapshot to sourceDocument's document base URL.
            initiator_base_url_snapshot = source_document.document_object().base_url();
        }
    }

    // AD-HOC: See is_url_too_long_to_navigate_to().
    if is_url_too_long_to_navigate_to(url) {
        return Ok(());
    }

    // AD-HOC: See is_too_deeply_nested_to_load(). Only a navigation without a document resource or response can be one
    //         to a fragment; a POST to a URL with a fragment still loads a document.
    let has_document_resource = params.srcdoc != 0 || params.has_cxx_document_resource;
    let may_navigate_to_a_fragment = !has_document_resource && !params.has_response;
    if is_too_deeply_nested_to_load(navigable, url, may_navigate_to_a_fragment) {
        return Ok(());
    }

    // 7. Let navigationId be the result of generating a random UUID. [WEBCRYPTO]
    let generated_navigation_id;
    let navigation_id = if params.navigation_id != 0 {
        params.navigation_id
    } else {
        generated_navigation_id = generate_random_uuid();
        generated_navigation_id.raw_identity()
    };

    // 8. If onNavigationId is non-null, then run onNavigationId given navigationId.
    // NB: A caller that needs navigationId generates it and passes it in.

    let rust_url = RustUrl::from_url(url);
    let rust_url = (&raw const rust_url).cast();

    // AD-HOC: Nothing the browser process can see names this URL's blob URL entry until the navigation commits, so
    //         ask it to keep the entry until then.
    if let Some(source_document) = source_document
        && url.blob_url_entry().is_some()
    {
        // SAFETY: The document and the navigable are live, and the URL lives for the call.
        unsafe { web_html_retain_blob_url_entry(source_document, navigable, rust_url) };
    }

    // 9. If the surrounding agent is equal to navigable's active document's relevant agent, then continue these
    //    steps. Otherwise, queue a global task on the navigation and traversal task source given navigable's active
    //    window to continue these steps.
    // NB: Steps 1 to 7 took everything the remaining steps need from sourceDocument, so they carry no reference to it.
    let initiator_base_url = RustUrl::from_url(&initiator_base_url_snapshot);
    FfiOrigin::with_origin(&initiator_origin_snapshot, |initiator_origin| {
        let snapshots = NavigationSnapshots {
            source_snapshot_params: source_snapshot_params.cell,
            initiator_origin: (&raw const *initiator_origin).cast(),
            initiator_base_url: (&raw const initiator_base_url).cast(),
            navigation_id,
            csp_navigation_type,
        };
        // SAFETY: The navigable is live, and what the arguments point at lives for the call.
        unsafe { web_html_continue_navigation(main_thread, navigable, rust_url, params, &snapshots) };
    });
    Ok(())
}

/// Can run script. Returns false if navigate throws a "SecurityError" DOMException.
///
/// # Safety
///
/// `navigable` must be a live HTML::Navigable, `url` a URL::FFI::RustUrl, what `params` points at must live for the
/// call, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigate(
    navigable: RawNavigableRef,
    url: *const c_void,
    source_document: Option<&NodeCell>,
    params: &NavigateParams,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { may_run_script() };
    let source_document = source_document.map(|document| NodeRef::from_cell(document, &main_thread));
    // SAFETY: Guaranteed by the caller.
    let url = unsafe { (*url.cast::<RustUrl>()).to_url() };
    navigate(&mut main_thread, navigable, &url, source_document, params).is_ok()
}

/// # Safety
///
/// `source` and `target` must be live HTML::Navigables, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigable_allowed_by_sandboxing_to_navigate(
    source: RawNavigableRef,
    target: RawNavigableRef,
    source_snapshot_params: &SourceSnapshotParams,
) -> bool {
    allowed_by_sandboxing_to_navigate(source, target, source_snapshot_params)
}

/// # Safety
///
/// `core` must be the core of a live navigable, and `visitor` a visitor LibGC passed its visit_edges().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_trace_navigable(core: &NavigableCore, visitor: *mut GCVisitor) {
    // SAFETY: Guaranteed by the caller.
    core.trace(&mut unsafe { libgc_api::Visitor::from_raw(visitor) });
}

/// # Safety
///
/// `core` must be the core of a live local navigable, and `visitor` a visitor LibGC passed its visit_edges().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_trace_local_navigable(core: &LocalNavigableCore, visitor: *mut GCVisitor) {
    // SAFETY: Guaranteed by the caller.
    core.trace(&mut unsafe { libgc_api::Visitor::from_raw(visitor) });
}

/// # Safety
///
/// `core` must be the core of a local navigable that is being finalized, on the main thread.
///
/// Gives what delays the load event of the container document, if anything does. The caller owns it, and has to end the
/// delay with rust_html_end_container_document_load_event_delay() once the garbage collection is over.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_finalize_local_navigable(core: &LocalNavigableCore) -> *mut c_void {
    core.ongoing_navigation.set(None);
    core.pending_navigations.0.set(None);
    core.keyboard_scroll.clear();
    core.container_document_load_event_delayer
        .0
        .take()
        .map_or(core::ptr::null_mut(), |delayer| Box::into_raw(delayer).cast())
}

/// # Safety
///
/// `delayer` must be what rust_html_finalize_local_navigable() gave, which this takes, and the call must be made on the
/// main thread, outside of garbage collection.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_end_container_document_load_event_delay(delayer: NonNull<c_void>) {
    // SAFETY: Guaranteed by the caller.
    drop(unsafe { Box::from_raw(delayer.cast::<DocumentLoadEventDelayer>().as_ptr()) });
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OngoingNavigationKind {
    Null,
    Traversal,
    NavigationId,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FfiOngoingNavigation {
    kind: OngoingNavigationKind,
    /// The raw word of a string, if `kind` is NavigationId.
    navigation_id: usize,
}

impl FfiOngoingNavigation {
    /// # Safety
    ///
    /// The navigation ID must be live if there is one.
    unsafe fn to_ongoing_navigation(self) -> Option<OngoingNavigation> {
        match self.kind {
            OngoingNavigationKind::Null => None,
            OngoingNavigationKind::Traversal => Some(OngoingNavigation::Traversal),
            // SAFETY: Guaranteed by the caller.
            OngoingNavigationKind::NavigationId => Some(OngoingNavigation::NavigationId(unsafe {
                Utf16String::from_raw_borrowed(self.navigation_id)
            })),
        }
    }
}

/// Lends the ongoing navigation until it is set.
///
/// # Safety
///
/// `navigable` must be a live HTML::LocalNavigable, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_local_navigable_ongoing_navigation(
    navigable: RawLocalNavigableRef,
) -> FfiOngoingNavigation {
    let (kind, navigation_id) = match navigable.ongoing_navigation() {
        None => (OngoingNavigationKind::Null, 0),
        Some(OngoingNavigation::Traversal) => (OngoingNavigationKind::Traversal, 0),
        Some(OngoingNavigation::NavigationId(navigation_id)) => {
            (OngoingNavigationKind::NavigationId, navigation_id.raw_identity())
        }
    };
    FfiOngoingNavigation { kind, navigation_id }
}

/// Can run script.
///
/// # Safety
///
/// As for [`rust_html_local_navigable_ongoing_navigation`], and `new_value` must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_local_navigable_set_the_ongoing_navigation(
    navigable: RawLocalNavigableRef,
    new_value: FfiOngoingNavigation,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, new_value) = unsafe { (may_run_script(), new_value.to_ongoing_navigation()) };
    navigable.set_the_ongoing_navigation(&mut main_thread, new_value);
}

/// # Safety
///
/// As for [`rust_html_local_navigable_set_the_ongoing_navigation`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_local_navigable_set_ongoing_navigation_without_informing_navigation_api(
    navigable: RawLocalNavigableRef,
    new_value: FfiOngoingNavigation,
) {
    // SAFETY: Guaranteed by the caller.
    let new_value = unsafe { new_value.to_ongoing_navigation() };
    navigable.local_core().ongoing_navigation.set(new_value);
}

/// See [`map_rect_to_page`], for C++.
///
/// # Safety
///
/// As for [`rust_html_local_navigable_ongoing_navigation`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_local_navigable_map_rect_to_page(
    navigable: RawLocalNavigableRef,
    rect: &mut FfiCssPixelRect,
) {
    // SAFETY: Guaranteed by the caller.
    *rect = map_rect_to_page(&unsafe { main_thread() }, navigable, (*rect).into()).into();
}

/// Can run script.
///
/// # Safety
///
/// As for [`rust_html_local_navigable_ongoing_navigation`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_local_navigable_stop_ongoing_navigation(navigable: RawLocalNavigableRef) {
    // SAFETY: Guaranteed by the caller.
    navigable.stop_ongoing_navigation(&mut unsafe { may_run_script() });
}

/// Can run script.
///
/// # Safety
///
/// As for [`rust_html_local_navigable_ongoing_navigation`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_local_navigable_inform_the_navigation_api_about_child_navigable_destruction(
    navigable: RawLocalNavigableRef,
) {
    // SAFETY: Guaranteed by the caller.
    navigable.inform_the_navigation_api_about_child_navigable_destruction(&mut unsafe { may_run_script() });
}

/// # Safety
///
/// As for [`rust_html_local_navigable_ongoing_navigation`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_local_navigable_set_delaying_load_events(
    navigable: RawLocalNavigableRef,
    is_delaying_load_events: bool,
) {
    navigable.set_delaying_load_events(is_delaying_load_events);
}

/// # Safety
///
/// As for [`rust_html_local_navigable_ongoing_navigation`], and `navigation_id` must be the raw word of a live string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_local_navigable_stop_delaying_load_events_for_navigation(
    navigable: RawLocalNavigableRef,
    navigation_id: usize,
) {
    // SAFETY: Guaranteed by the caller.
    navigable.stop_delaying_load_events_for_navigation(&unsafe { Utf16String::from_raw_borrowed(navigation_id) });
}

/// # Safety
///
/// As for [`rust_html_local_navigable_stop_delaying_load_events_for_navigation`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_local_navigable_has_navigation_parked_for_population(
    navigable: RawLocalNavigableRef,
    navigation_id: usize,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    navigable.has_navigation_parked_for_population(&unsafe { Utf16String::from_raw_borrowed(navigation_id) })
}

/// # Safety
///
/// As for [`rust_html_local_navigable_ongoing_navigation`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_local_navigable_clear_parked_navigations(navigable: RawLocalNavigableRef) {
    navigable.clear_parked_navigations();
}

/// # Safety
///
/// As for [`rust_html_local_navigable_ongoing_navigation`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_local_navigable_cancel_queued_javascript_url_navigations(
    navigable: RawLocalNavigableRef,
) {
    navigable.cancel_queued_javascript_url_navigations();
}

/// # Safety
///
/// As for [`rust_html_local_navigable_stop_delaying_load_events_for_navigation`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_local_navigable_is_superseded_by_newer_navigation(
    navigable: RawLocalNavigableRef,
    navigation_id: usize,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    navigable.is_superseded_by_newer_navigation(&unsafe { Utf16String::from_raw_borrowed(navigation_id) })
}

/// Can run script.
///
/// # Safety
///
/// As for [`rust_html_local_navigable_stop_delaying_load_events_for_navigation`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_local_navigable_adopt_navigation_held_in_hub_process(
    navigable: RawLocalNavigableRef,
    navigation_id: usize,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, navigation_id) = unsafe { (may_run_script(), Utf16String::from_raw_borrowed(navigation_id)) };
    navigable.adopt_navigation_held_in_hub_process(&mut main_thread, navigation_id);
}

/// Can run script.
///
/// # Safety
///
/// As for [`rust_html_local_navigable_stop_delaying_load_events_for_navigation`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_local_navigable_adopt_navigation_started_in_hub_process(
    navigable: RawLocalNavigableRef,
    navigation_id: usize,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, navigation_id) = unsafe { (may_run_script(), Utf16String::from_raw_borrowed(navigation_id)) };
    navigable.adopt_navigation_started_in_hub_process(&mut main_thread, navigation_id);
}

/// Can run script.
///
/// # Safety
///
/// As for [`rust_html_local_navigable_stop_delaying_load_events_for_navigation`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_local_navigable_navigation_ended(
    navigable: RawLocalNavigableRef,
    navigation_id: usize,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, navigation_id) = unsafe { (may_run_script(), Utf16String::from_raw_borrowed(navigation_id)) };
    navigable.navigation_ended(&mut main_thread, &navigation_id);
}

/// # Safety
///
/// As for [`rust_html_local_navigable_stop_delaying_load_events_for_navigation`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_local_navigable_navigation_params_creation_started(
    navigable: RawLocalNavigableRef,
    navigation_id: usize,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, navigation_id) = unsafe { (main_thread(), Utf16String::from_raw_borrowed(navigation_id)) };
    navigable.navigation_params_creation_started(&mut main_thread, &navigation_id);
}

/// # Safety
///
/// `navigable` must be a live HTML::Navigable, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigable_delays_the_load_event_of_its_container(
    navigable: RawNavigableRef,
) -> bool {
    navigable.delays_the_load_event_of_its_container()
}

/// # Safety
///
/// `navigable` must be a live HTML::Navigable, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigable_active_document_has_cross_site_ancestor(
    navigable: RawNavigableRef,
) -> bool {
    navigable.active_document_has_cross_site_ancestor()
}

/// # Safety
///
/// `navigable` must be a live HTML::Navigable, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigable_is_in_a_destroyed_subtree(navigable: RawNavigableRef) -> bool {
    navigable.is_in_a_destroyed_subtree()
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_local_navigable_save_persisted_state(navigable: RawLocalNavigableRef) {
    navigable.save_persisted_state();
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_local_navigable_set_needs_repaint(navigable: RawLocalNavigableRef) {
    navigable.set_needs_repaint();
}
