/*
 * Copyright (c) 2021-2025, Luke Wilde <luke@ladybird.org>
 * Copyright (c) 2022, Ben Abraham <ben.d.abraham@gmail.com>
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2024, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Environment settings objects, https://html.spec.whatwg.org/multipage/webappapis.html#environment-settings-objects
//!
//! The algorithms of each kind of settings object are in Bindings/Rust/src/html.

use core::cell::{Cell, OnceCell, Ref, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;

use libgc_api::capi::GCVisitor;
use libgc_api::{MemberSlot, Trace};
use libsnapshot_rust::{SnapshotInParts, Writer};
use liburl_rust::origin::Origin;
use liburl_rust::{FfiOrigin, RustUrl, Url};

use crate::dom::event_target::EventTargetMember;
use crate::dom::prefix::OpaqueCxx;
use crate::dom::trace::ForeignCellMember;

/// https://html.spec.whatwg.org/multipage/document-sequences.html#cross-origin-isolation-mode
///
/// Laid out as HTML::CrossOriginIsolationMode.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrossOriginIsolationMode {
    None,
    Logical,
    Concrete,
}

/// The values that the algorithms of a settings object were defined with.
pub enum EnvironmentSettingsObjectAlgorithms {
    Window {
        initial_document_timing: OnceCell<InitialDocumentTiming>,
    },
    Worker(WorkerEnvironmentSettingsObjectAlgorithms),
    Worklet(WorkletEnvironmentSettingsObjectAlgorithms),
}

/// When the initial about:blank document was replaced, and how to express the times of events created before then.
pub struct InitialDocumentTiming {
    pub unsafe_replacement_time: f64,
    pub time_origin: f64,
    pub cross_origin_isolated_capability: bool,
}

/// https://html.spec.whatwg.org/multipage/workers.html#set-up-a-worker-environment-settings-object
pub struct WorkerEnvironmentSettingsObjectAlgorithms {
    pub origin: Origin,
    pub outside_settings_has_cross_site_ancestor: bool,
    pub unsafe_worker_creation_time: f64,
}

/// https://html.spec.whatwg.org/multipage/worklets.html#set-up-a-worklet-environment-settings-object
pub struct WorkletEnvironmentSettingsObjectAlgorithms {
    pub api_base_url: Url,
    pub origin: Origin,
    pub has_cross_site_ancestor: bool,
    pub cross_origin_isolated_capability: bool,
    pub time_origin: f64,
}

/// The state of a settings object that C++ only reaches through the functions below.
#[derive(SnapshotInParts)]
pub struct EnvironmentSettingsObjectState {
    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-id
    #[snapshot(made_again = "by the navigation to the loaded page")]
    id: OnceCell<String>,

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-creation-url
    #[snapshot(made_again = "by the navigation to the loaded page")]
    creation_url: RefCell<Url>,

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-top-level-creation-url
    // Null or a URL that represents the creation URL of the "top-level" environment. It is null for workers and
    // worklets.
    #[snapshot(made_again = "by the navigation to the loaded page")]
    top_level_creation_url: RefCell<Option<Url>>,

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-top-level-origin
    // A for now implementation-defined value, null, or an origin. For a "top-level" potential execution environment it
    // is null (i.e., when there is no response yet); otherwise it is the "top-level" environment's origin. For a
    // dedicated worker or worklet it is the top-level origin of its creator. For a shared or service worker it is an
    // implementation-defined value.
    #[snapshot(made_again = "by the navigation to the loaded page")]
    top_level_origin: RefCell<Option<Origin>>,

    #[snapshot(made_again = "by the navigation to the loaded page")]
    algorithms: EnvironmentSettingsObjectAlgorithms,
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#environment-settings-object
#[derive(SnapshotInParts, Trace)]
#[repr(C)]
pub struct EnvironmentSettingsObjectCore {
    /// https://html.spec.whatwg.org/multipage/webappapis.html#realm-execution-context
    /// The RealmExecutionContext of Bindings/Rust/src/html/environments.rs.
    #[snapshot(made_again = "with the window")]
    realm_execution_context: ForeignCellMember,

    /// The object that the global object wraps, which is the same in every world.
    #[snapshot(made_again = "with the window")]
    global_scope: EventTargetMember,

    #[gc(untraced = "the state holds no cells")]
    #[snapshot(made_again = "refuse_what_files_lack_of_settings_object() asks it")]
    state: NonNull<EnvironmentSettingsObjectState>,

    /// https://tc39.es/ecma262/#sec-agent-clusters
    // AD-HOC: We don't model agent clusters — this names the one the realm's agent belongs to, so that a
    //         SharedArrayBuffer can be kept from leaving it. A window's is the Hub process's, which obtains its agent;
    //         a dedicated worker's or a worklet's is its owner's; and a shared or service worker agent names a cluster
    //         of its own. An absent value names no cluster at all, and so matches none.
    #[gc(untraced)]
    #[snapshot(made_again = "by the navigation to the loaded page")]
    agent_cluster_id: Cell<u64>,
    #[gc(untraced)]
    #[snapshot(made_again = "by the navigation to the loaded page")]
    has_agent_cluster_id: Cell<bool>,

    /// https://html.spec.whatwg.org/multipage/webappapis.html#agent-cluster-cross-origin-isolation
    #[gc(untraced)]
    #[snapshot(made_again = "by the navigation to the loaded page")]
    agent_cluster_cross_origin_isolation_mode: Cell<CrossOriginIsolationMode>,

    /// https://html.spec.whatwg.org/multipage/webappapis.html#is-origin-keyed
    // NB: Only the settings object of a Window has a meaningful one.
    #[gc(untraced)]
    #[snapshot(made_again = "by the navigation to the loaded page")]
    agent_cluster_is_origin_keyed: Cell<bool>,

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-execution-ready-flag
    #[gc(untraced)]
    #[snapshot(made_again = "by the navigation to the loaded page")]
    execution_ready: Cell<bool>,

    /// https://w3c.github.io/ServiceWorker/#service-worker-client-discarded-flag
    // A service worker client has an associated discarded flag. It is initially unset.
    #[gc(untraced)]
    #[snapshot(refused = "a window that the browser has let go of")]
    discarded: Cell<bool>,
}

/// The start of every HTML::EnvironmentSettingsObject.
#[repr(C)]
pub struct EnvironmentSettingsObjectPrefix {
    cell: OpaqueCxx<u64, 2>,
    core: EnvironmentSettingsObjectCore,
}

impl EnvironmentSettingsObjectCore {
    /// The core of the settings object whose cell starts at `settings_object`.
    ///
    /// # Safety
    ///
    /// `settings_object` must be the start of a live HTML::EnvironmentSettingsObject, which the caller keeps alive for
    /// `'a`.
    #[inline(always)]
    pub unsafe fn of<'a>(settings_object: NonNull<c_void>) -> &'a Self {
        // SAFETY: Guaranteed by the caller; every settings object starts with an EnvironmentSettingsObjectPrefix, which
        //         Environments.cpp asserts.
        unsafe { &settings_object.cast::<EnvironmentSettingsObjectPrefix>().as_ref().core }
    }

    fn state(&self) -> &EnvironmentSettingsObjectState {
        // SAFETY: The settings object owns its state, which is freed as it is finalized.
        unsafe { self.state.as_ref() }
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#realm-execution-context
    #[inline(always)]
    pub fn realm_execution_context(&self) -> NonNull<c_void> {
        self.realm_execution_context
            .get()
            .expect("a settings object has a realm execution context")
    }

    /// The cell of the DOM::EventTarget that the global object wraps.
    #[inline(always)]
    pub fn global_scope(&self) -> NonNull<c_void> {
        self.global_scope
            .cell_address()
            .expect("a settings object has a global scope")
    }

    pub fn algorithms(&self) -> &EnvironmentSettingsObjectAlgorithms {
        &self.state().algorithms
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-id
    pub fn id(&self) -> &str {
        self.state().id.get().map_or("", String::as_str)
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-creation-url
    pub fn creation_url(&self) -> Ref<'_, Url> {
        self.state().creation_url.borrow()
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-top-level-creation-url
    pub fn top_level_creation_url(&self) -> Ref<'_, Option<Url>> {
        self.state().top_level_creation_url.borrow()
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-top-level-origin
    pub fn top_level_origin(&self) -> Ref<'_, Option<Origin>> {
        self.state().top_level_origin.borrow()
    }

    /// https://tc39.es/ecma262/#sec-agent-clusters
    pub fn agent_cluster_id(&self) -> Option<u64> {
        self.has_agent_cluster_id.get().then(|| self.agent_cluster_id.get())
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#agent-cluster-cross-origin-isolation
    pub fn agent_cluster_cross_origin_isolation_mode(&self) -> CrossOriginIsolationMode {
        self.agent_cluster_cross_origin_isolation_mode.get()
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#is-origin-keyed
    pub fn agent_cluster_is_origin_keyed(&self) -> bool {
        self.agent_cluster_is_origin_keyed.get()
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-creation-url
    pub fn set_creation_url(&self, creation_url: Url) {
        *self.state().creation_url.borrow_mut() = creation_url;
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-top-level-creation-url
    pub fn set_top_level_creation_url(&self, top_level_creation_url: Option<Url>) {
        *self.state().top_level_creation_url.borrow_mut() = top_level_creation_url;
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#is-origin-keyed
    pub fn set_agent_cluster_is_origin_keyed(&self, is_origin_keyed: bool) {
        self.agent_cluster_is_origin_keyed.set(is_origin_keyed);
    }
}

/// Refuses the page for everything about the settings object of its window that no file has.
pub fn refuse_what_files_lack_of_settings_object(core: &EnvironmentSettingsObjectCore, writer: &mut Writer<'_>) {
    core.refuse_what_files_lack(writer);
    core.state().refuse_what_files_lack(writer);
}

fn create_state(algorithms: EnvironmentSettingsObjectAlgorithms) -> NonNull<EnvironmentSettingsObjectState> {
    NonNull::from(Box::leak(Box::new(EnvironmentSettingsObjectState {
        id: OnceCell::new(),
        creation_url: RefCell::default(),
        top_level_creation_url: RefCell::default(),
        top_level_origin: RefCell::default(),
        algorithms,
    })))
}

/// The state of the settings object of a Window, which the settings object owns.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_create_window_environment_settings_object_state() -> NonNull<EnvironmentSettingsObjectState>
{
    create_state(EnvironmentSettingsObjectAlgorithms::Window {
        initial_document_timing: OnceCell::new(),
    })
}

/// The state of the settings object of a WorkerGlobalScope, which the settings object owns.
///
/// # Safety
///
/// `origin` must be valid for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_create_worker_environment_settings_object_state(
    origin: &FfiOrigin,
    outside_settings_has_cross_site_ancestor: bool,
    unsafe_worker_creation_time: f64,
) -> NonNull<EnvironmentSettingsObjectState> {
    create_state(EnvironmentSettingsObjectAlgorithms::Worker(
        WorkerEnvironmentSettingsObjectAlgorithms {
            // SAFETY: Guaranteed by the caller.
            origin: unsafe { origin.to_origin() },
            outside_settings_has_cross_site_ancestor,
            unsafe_worker_creation_time,
        },
    ))
}

/// The state of the settings object of a WorkletGlobalScope, which the settings object owns.
///
/// # Safety
///
/// `api_base_url` and `origin` must be valid for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_create_worklet_environment_settings_object_state(
    api_base_url: &RustUrl,
    origin: &FfiOrigin,
    has_cross_site_ancestor: bool,
    cross_origin_isolated_capability: bool,
    time_origin: f64,
) -> NonNull<EnvironmentSettingsObjectState> {
    create_state(EnvironmentSettingsObjectAlgorithms::Worklet(
        // SAFETY: Guaranteed by the caller.
        unsafe {
            WorkletEnvironmentSettingsObjectAlgorithms {
                api_base_url: api_base_url.to_url(),
                origin: origin.to_origin(),
                has_cross_site_ancestor,
                cross_origin_isolated_capability,
                time_origin,
            }
        },
    ))
}

/// Drops what the core of a settings object that is being finalized owns.
///
/// # Safety
///
/// Nothing may read the core afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_destroy_environment_settings_object_core(core: &EnvironmentSettingsObjectCore) {
    // SAFETY: The state came from create_state(), and is not read again.
    drop(unsafe { Box::from_raw(core.state.as_ptr()) });
}

/// # Safety
///
/// `core` must be the core of a live settings object, and `visitor` a visitor LibGC passed its visit_edges().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_trace_environment_settings_object(
    core: &EnvironmentSettingsObjectCore,
    visitor: *mut GCVisitor,
) {
    // SAFETY: Guaranteed by the caller.
    core.trace(&mut unsafe { libgc_api::Visitor::from_raw(visitor) });
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-id
///
/// # Safety
///
/// `on_id` must take `context` and the ID, which is lent for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_environment_settings_object_id(
    core: &EnvironmentSettingsObjectCore,
    context: *mut c_void,
    on_id: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>),
) {
    // SAFETY: Guaranteed by the caller.
    unsafe { on_id(context, ak::Span::new(core.id().as_bytes())) };
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-id
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_environment_settings_object_set_id(
    core: &EnvironmentSettingsObjectCore,
    id: ak::Span<'_, u8>,
) {
    let id = String::from_utf8(id.as_slice().to_vec()).expect("an AK::String is UTF-8");
    core.state().id.set(id).expect("a settings object keeps its ID");
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-creation-url
///
/// # Safety
///
/// `on_url` must take `context` and a URL::FFI::RustUrl, which is lent for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_environment_settings_object_creation_url(
    core: &EnvironmentSettingsObjectCore,
    context: *mut c_void,
    on_url: unsafe extern "C" fn(*mut c_void, *const RustUrl),
) {
    // SAFETY: Guaranteed by the caller.
    unsafe { on_url(context, &RustUrl::from_url(&*core.creation_url())) };
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-creation-url
///
/// # Safety
///
/// `creation_url` must be valid for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_environment_settings_object_set_creation_url(
    core: &EnvironmentSettingsObjectCore,
    creation_url: &RustUrl,
) {
    // SAFETY: Guaranteed by the caller.
    core.set_creation_url(unsafe { creation_url.to_url() });
}

/// Calls `on_url` unless the URL is null.
/// https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-top-level-creation-url
///
/// # Safety
///
/// `on_url` must take `context` and a URL::FFI::RustUrl, which is lent for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_environment_settings_object_top_level_creation_url(
    core: &EnvironmentSettingsObjectCore,
    context: *mut c_void,
    on_url: unsafe extern "C" fn(*mut c_void, *const RustUrl),
) {
    if let Some(url) = &*core.top_level_creation_url() {
        // SAFETY: Guaranteed by the caller.
        unsafe { on_url(context, &RustUrl::from_url(url)) };
    }
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-top-level-creation-url
///
/// # Safety
///
/// `top_level_creation_url` must be null or valid for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_environment_settings_object_set_top_level_creation_url(
    core: &EnvironmentSettingsObjectCore,
    top_level_creation_url: Option<&RustUrl>,
) {
    // SAFETY: Guaranteed by the caller.
    core.set_top_level_creation_url(top_level_creation_url.map(|url| unsafe { url.to_url() }));
}

/// Calls `on_origin` unless the origin is null.
/// https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-top-level-origin
///
/// # Safety
///
/// `on_origin` must take `context` and a URL::FFI::FfiOrigin, which is lent for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_environment_settings_object_top_level_origin(
    core: &EnvironmentSettingsObjectCore,
    context: *mut c_void,
    on_origin: unsafe extern "C" fn(*mut c_void, *const FfiOrigin),
) {
    if let Some(origin) = &*core.top_level_origin() {
        // SAFETY: Guaranteed by the caller.
        FfiOrigin::with_origin(origin, |origin| unsafe { on_origin(context, origin) });
    }
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-top-level-origin
///
/// # Safety
///
/// `top_level_origin` must be null or valid for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_environment_settings_object_set_top_level_origin(
    core: &EnvironmentSettingsObjectCore,
    top_level_origin: Option<&FfiOrigin>,
) {
    // SAFETY: Guaranteed by the caller.
    *core.state().top_level_origin.borrow_mut() = top_level_origin.map(|origin| unsafe { origin.to_origin() });
}
