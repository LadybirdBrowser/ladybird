/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;
use std::rc::Rc;

use libhttp_rust::cookie::SameSiteStatus;
use liburl_rust::origin::Origin;
use liburl_rust::{FfiOrigin, RustUrl, Url};
use libwebcommon_rust::html::cross_process_id::CrossProcessId;
use libwebcommon_rust::referrer_policy::{DEFAULT_REFERRER_POLICY, ReferrerPolicy};

use crate::dom::node_core::{OptionalField, OptionalSharedField, OptionalUrlField, RefPtrField, SharedField};
use crate::dom::strings::StringField;

pub type DocumentStateField = RefPtrField<DocumentState>;
pub type OptionalUniqueNodeIdField = OptionalField<i64>;
pub type OptionalOriginField = OptionalSharedField<Origin>;
pub type RequestReferrerField = SharedField<RequestReferrer>;

unsafe extern "C" {
    // None of these runs script, or updates style or layout.
    fn web_html_serialized_policy_container_delete(policy_container: NonNull<c_void>);
    /// Returns a copy that the caller owns.
    fn web_html_serialized_policy_container_clone(policy_container: NonNull<c_void>) -> NonNull<c_void>;
    fn web_html_document_resource_delete(resource: NonNull<c_void>);
}

#[cfg(test)]
mod ffi_test_stubs {
    use core::ffi::c_void;
    use core::ptr::NonNull;

    #[unsafe(no_mangle)]
    extern "C" fn web_html_serialized_policy_container_delete(_policy_container: NonNull<c_void>) {
        unreachable!("no document state of a unit test has a history policy container");
    }

    #[unsafe(no_mangle)]
    extern "C" fn web_html_serialized_policy_container_clone(_policy_container: NonNull<c_void>) -> NonNull<c_void> {
        unreachable!("no document state of a unit test has a history policy container");
    }

    #[unsafe(no_mangle)]
    extern "C" fn web_html_document_resource_delete(_resource: NonNull<c_void>) {
        unreachable!("no document state of a unit test has a resource");
    }
}

/// A policy container, or null for "client", laid out as C++'s OwnPtr<HTML::SerializedPolicyContainer>.
#[repr(transparent)]
pub struct HistoryPolicyContainerField(Cell<Option<NonNull<c_void>>>);

impl HistoryPolicyContainerField {
    fn set_to_a_clone_of(&self, other: &Self) {
        // SAFETY: The other field owns the policy container.
        let policy_container = other
            .0
            .get()
            .map(|policy_container| unsafe { web_html_serialized_policy_container_clone(policy_container) });
        drop(Self(Cell::new(self.0.replace(policy_container))));
    }
}

impl Drop for HistoryPolicyContainerField {
    fn drop(&mut self) {
        if let Some(policy_container) = self.0.take() {
            // SAFETY: The field owned the policy container.
            unsafe { web_html_serialized_policy_container_delete(policy_container) };
        }
    }
}

/// A resource or null, laid out as C++'s OwnPtr<HTML::BoxedDocumentResource>.
#[repr(transparent)]
pub struct DocumentResourceField(Cell<Option<NonNull<c_void>>>);

impl Drop for DocumentResourceField {
    fn drop(&mut self) {
        if let Some(resource) = self.0.take() {
            // SAFETY: The field owned the resource.
            unsafe { web_html_document_resource_delete(resource) };
        }
    }
}

/// https://fetch.spec.whatwg.org/#concept-request-referrer
pub enum RequestReferrer {
    NoReferrer,
    Client,
    Url(Url),
}

// NB: This crosses to Rust as a parameter in 32 bits. rustc takes the upper bits of a narrower one to be zero, which GCC
//     does not hold to.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestReferrerKind {
    NoReferrer,
    Client,
    Url,
}

#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UserAgentInitiated {
    No = 0,
    Yes = 1,
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#document-state-2
#[repr(C)]
pub struct DocumentState {
    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#document-state-document
    // NOTE: We store the document's unique ID rather than a pointer to the document, because DocumentState is
    //       decoupled from the document's lifetime (LocalNavigable owns the document directly).
    document_id: OptionalUniqueNodeIdField,

    // AD-HOC: Stable identity used to preserve shared document states across canonical UI history and WebContent process swaps.
    cross_process_id: CrossProcessId,

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#document-state-history-policy-container
    history_policy_container: HistoryPolicyContainerField,

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#document-state-request-referrer
    request_referrer: RequestReferrerField,

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#document-state-request-referrer-policy
    request_referrer_policy: Cell<ReferrerPolicy>,

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#document-state-initiator-origin
    initiator_origin: OptionalOriginField,

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#document-state-origin
    origin: OptionalOriginField,

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#document-state-about-base-url
    about_base_url: OptionalUrlField,

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#document-state-resource
    resource: DocumentResourceField,

    navigation_same_site_status: Cell<SameSiteStatus>,

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#document-state-reload-pending
    reload_pending: Cell<bool>,

    // AD-HOC: Whether the pending reload bypasses the HTTP cache, as the user can ask one to. HTML leaves that to the
    //         user agent: "When a user requests a reload of a navigable, user agents may provide a mechanism for
    //         ignoring any caches when reloading."
    //         https://html.spec.whatwg.org/multipage/speculative-loading.html#nav-traversal-ui
    reload_bypasses_cache: Cell<bool>,

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#document-state-ever-populated
    ever_populated: Cell<bool>,

    // AD-HOC: Not one of the spec's document state fields. It's whether the navigation that created the entry had no
    //         source document, recorded so a traversal back to the entry can replay it. Blink and Gecko keep the same
    //         on their entries: Blink an absent FrameNavigationEntry::initiator_origin(), Gecko a system principal as
    //         SessionHistoryInfo::GetTriggeringPrincipal().
    user_agent_initiated: Cell<UserAgentInitiated>,

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#document-state-nav-target-name
    navigable_target_name: StringField,
}

const _: () = assert!(size_of::<DocumentState>() == 104);

impl Drop for DocumentState {
    fn drop(&mut self) {
        // SAFETY: Nothing reads the string of a document state that is being destroyed.
        drop(unsafe { self.navigable_target_name.take() });
    }
}

impl DocumentState {
    pub fn cross_process_id(&self) -> CrossProcessId {
        self.cross_process_id
    }

    pub fn create(cross_process_id: CrossProcessId) -> Rc<Self> {
        Rc::new(Self {
            document_id: OptionalUniqueNodeIdField::none(),
            cross_process_id,
            history_policy_container: HistoryPolicyContainerField(Cell::new(None)),
            request_referrer: RequestReferrerField::new(RequestReferrer::Client),
            request_referrer_policy: Cell::new(DEFAULT_REFERRER_POLICY),
            initiator_origin: OptionalOriginField::default(),
            origin: OptionalOriginField::default(),
            about_base_url: OptionalUrlField::default(),
            resource: DocumentResourceField(Cell::new(None)),
            navigation_same_site_status: Cell::new(SameSiteStatus::CrossSite),
            reload_pending: Cell::new(false),
            reload_bypasses_cache: Cell::new(false),
            ever_populated: Cell::new(false),
            user_agent_initiated: Cell::new(UserAgentInitiated::No),
            navigable_target_name: StringField::from_owned(ak::Utf16String::default()),
        })
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#document-state-history-policy-container
    pub fn set_history_policy_container_to_a_clone_of_that_of(&self, other: &Self) {
        self.history_policy_container
            .set_to_a_clone_of(&other.history_policy_container);
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#document-state-request-referrer
    pub fn request_referrer(&self) -> Rc<RequestReferrer> {
        self.request_referrer.get()
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#document-state-request-referrer
    pub fn set_request_referrer(&self, request_referrer: Rc<RequestReferrer>) {
        self.request_referrer.set(request_referrer);
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#document-state-request-referrer-policy
    pub fn set_request_referrer_policy(&self, request_referrer_policy: ReferrerPolicy) {
        self.request_referrer_policy.set(request_referrer_policy);
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#document-state-initiator-origin
    pub fn set_initiator_origin(&self, initiator_origin: Option<Rc<Origin>>) {
        self.initiator_origin.set(initiator_origin);
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#document-state-origin
    pub fn set_origin(&self, origin: Option<Rc<Origin>>) {
        self.origin.set(origin);
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#document-state-about-base-url
    pub fn about_base_url(&self) -> Option<Rc<Url>> {
        self.about_base_url.get()
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#document-state-about-base-url
    pub fn set_about_base_url(&self, about_base_url: Option<Rc<Url>>) {
        self.about_base_url.set(about_base_url);
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#document-state-ever-populated
    pub fn set_ever_populated(&self, ever_populated: bool) {
        self.ever_populated.set(ever_populated);
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#document-state-nav-target-name
    pub fn navigable_target_name(&self) -> ak::Utf16String {
        self.navigable_target_name.to_utf16_string()
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#document-state-nav-target-name
    pub fn set_navigable_target_name(&self, navigable_target_name: ak::Utf16String) {
        // SAFETY: The field holds a string, whose code units nothing borrows.
        drop(unsafe { self.navigable_target_name.replace(navigable_target_name) });
    }

    pub fn user_agent_initiated(&self) -> UserAgentInitiated {
        self.user_agent_initiated.get()
    }

    pub fn set_user_agent_initiated(&self, user_agent_initiated: UserAgentInitiated) {
        self.user_agent_initiated.set(user_agent_initiated);
    }

    pub fn navigation_same_site_status(&self) -> SameSiteStatus {
        self.navigation_same_site_status.get()
    }

    pub fn set_navigation_same_site_status(&self, navigation_same_site_status: SameSiteStatus) {
        self.navigation_same_site_status.set(navigation_same_site_status);
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#document-state-reload-pending
    pub fn set_reload_pending(&self, reload_pending: bool) {
        self.reload_pending.set(reload_pending);
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#document-state-document
    pub fn document_id(&self) -> Option<i64> {
        self.document_id.get()
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#document-state-request-referrer-policy
    pub fn request_referrer_policy(&self) -> ReferrerPolicy {
        self.request_referrer_policy.get()
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#document-state-origin
    pub fn origin(&self) -> Option<Rc<Origin>> {
        self.origin.get()
    }
}

/// The caller takes the reference.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_document_state_create(cross_process_id: &CrossProcessId) -> *const DocumentState {
    Rc::into_raw(DocumentState::create(*cross_process_id))
}

/// # Safety
///
/// `document_state` must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_document_state_ref(document_state: *const DocumentState) {
    // SAFETY: Guaranteed by the caller.
    unsafe { Rc::increment_strong_count(document_state) };
}

/// # Safety
///
/// As for [`rust_html_document_state_ref`], and the caller gives up a reference.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_document_state_unref(document_state: *const DocumentState) {
    // SAFETY: Guaranteed by the caller.
    unsafe { Rc::decrement_strong_count(document_state) };
}

/// Calls `on_url` with `result` and the URL of the request referrer, if it is one.
///
/// # Safety
///
/// `on_url` must take `result`, and copy the URL before returning.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_document_state_request_referrer(
    document_state: &DocumentState,
    result: *mut c_void,
    on_url: unsafe extern "C" fn(*mut c_void, *const RustUrl),
) -> RequestReferrerKind {
    match &*document_state.request_referrer.get() {
        RequestReferrer::NoReferrer => RequestReferrerKind::NoReferrer,
        RequestReferrer::Client => RequestReferrerKind::Client,
        RequestReferrer::Url(url) => {
            // SAFETY: Guaranteed by the caller.
            unsafe { on_url(result, &RustUrl::from_url(url)) };
            RequestReferrerKind::Url
        }
    }
}

/// # Safety
///
/// `url` must be live, and non-null if `kind` is Url.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_document_state_set_request_referrer(
    document_state: &DocumentState,
    kind: RequestReferrerKind,
    url: Option<&RustUrl>,
) {
    document_state.request_referrer.set(match kind {
        RequestReferrerKind::NoReferrer => RequestReferrer::NoReferrer,
        RequestReferrerKind::Client => RequestReferrer::Client,
        RequestReferrerKind::Url => {
            // SAFETY: Guaranteed by the caller.
            RequestReferrer::Url(unsafe { url.expect("the request referrer is a URL").to_url() })
        }
    });
}

/// # Safety
///
/// `on_origin` must take `result`, and copy the origin before returning.
unsafe fn lend_origin(
    origin: Option<Rc<Origin>>,
    result: *mut c_void,
    on_origin: unsafe extern "C" fn(*mut c_void, *const FfiOrigin),
) {
    if let Some(origin) = origin {
        // SAFETY: Guaranteed by the caller.
        FfiOrigin::with_origin(&origin, |origin| unsafe { on_origin(result, origin) });
    }
}

/// Calls `on_origin` with `result` and the initiator origin, if it is non-null.
///
/// # Safety
///
/// `on_origin` must take `result`, and copy the origin before returning.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_document_state_initiator_origin(
    document_state: &DocumentState,
    result: *mut c_void,
    on_origin: unsafe extern "C" fn(*mut c_void, *const FfiOrigin),
) {
    // SAFETY: Guaranteed by the caller.
    unsafe { lend_origin(document_state.initiator_origin.get(), result, on_origin) };
}

/// # Safety
///
/// `initiator_origin` must be live, unless it is null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_document_state_set_initiator_origin(
    document_state: &DocumentState,
    initiator_origin: Option<&FfiOrigin>,
) {
    // SAFETY: Guaranteed by the caller.
    let initiator_origin = initiator_origin.map(|origin| Rc::new(unsafe { origin.to_origin() }));
    document_state.initiator_origin.set(initiator_origin);
}

/// Calls `on_origin` with `result` and the origin, if it is non-null.
///
/// # Safety
///
/// `on_origin` must take `result`, and copy the origin before returning.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_document_state_origin(
    document_state: &DocumentState,
    result: *mut c_void,
    on_origin: unsafe extern "C" fn(*mut c_void, *const FfiOrigin),
) {
    // SAFETY: Guaranteed by the caller.
    unsafe { lend_origin(document_state.origin.get(), result, on_origin) };
}

/// # Safety
///
/// `origin` must be live, unless it is null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_document_state_set_origin(
    document_state: &DocumentState,
    origin: Option<&FfiOrigin>,
) {
    // SAFETY: Guaranteed by the caller.
    let origin = origin.map(|origin| Rc::new(unsafe { origin.to_origin() }));
    document_state.origin.set(origin);
}

/// Calls `on_url` with `result` and the about base URL, if it is non-null, and answers whether it is.
///
/// # Safety
///
/// `on_url` must take `result`, and copy the URL before returning.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_document_state_about_base_url(
    document_state: &DocumentState,
    result: *mut c_void,
    on_url: unsafe extern "C" fn(*mut c_void, *const RustUrl),
) -> bool {
    let Some(url) = document_state.about_base_url.get() else {
        return false;
    };
    // SAFETY: Guaranteed by the caller.
    unsafe { on_url(result, &RustUrl::from_url(&url)) };
    true
}

/// # Safety
///
/// `about_base_url` must be live, unless it is null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_document_state_set_about_base_url(
    document_state: &DocumentState,
    about_base_url: Option<&RustUrl>,
) {
    // SAFETY: Guaranteed by the caller.
    let about_base_url = about_base_url.map(|url| Rc::new(unsafe { url.to_url() }));
    document_state.about_base_url.set(about_base_url);
}
