/*
 * Copyright (c) 2018-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Browsing contexts, https://html.spec.whatwg.org/multipage/document-sequences.html#browsing-context

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use libgc_api::Trace;
use libgc_api::capi::GCVisitor;
use libwebcommon_rust::html::sandboxing_flag_set::SandboxingFlagSet;

use super::iframe::{iframe_sandboxing_flag_set, is_iframe};
use super::navigable::{NavigableRef, RawNullableNavigableRef};
use super::navigable_container::node_navigable;
use super::window_proxy::WindowProxyMember;
use crate::dom::document::is_fully_active;
use crate::dom::node_core::DocumentMember;
use crate::dom::node_ref::NodeRef;
use crate::dom::prefix::OpaqueCxx;
use crate::dom::trace::WrappableMember;

unsafe extern "C" {
    // None of these runs script, or updates style or layout.
    /// The navigable of the [[Window]] of the HTML::WindowProxy, or null.
    fn web_html_window_proxy_navigable(window_proxy: NonNull<c_void>) -> RawNullableNavigableRef;
}

/// Laid out as C++'s GC::Member<HTML::BrowsingContext>.
#[derive(Trace)]
#[repr(transparent)]
pub struct BrowsingContextMember(WrappableMember);

impl BrowsingContextMember {
    pub(crate) const fn null() -> Self {
        Self(WrappableMember::null())
    }

    #[inline(always)]
    pub(crate) fn get(&self) -> Option<BrowsingContextRef> {
        self.0.get().map(BrowsingContextRef)
    }

    fn set(&self, browsing_context: Option<BrowsingContextRef>) {
        match browsing_context {
            Some(browsing_context) => self.0.set(browsing_context.0),
            None => self.0.clear(),
        }
    }

    pub(crate) fn clear(&self) {
        self.0.clear();
    }
}

#[derive(Trace)]
#[repr(C)]
pub struct BrowsingContextCore {
    /// https://html.spec.whatwg.org/multipage/document-sequences.html#browsing-context
    // NB: It keeps the WindowProxies of the other wrapper worlds, see window_proxy_for() in
    //     Bindings/Rust/src/html/window_proxy.rs.
    window_proxy: WindowProxyMember,
    /// https://html.spec.whatwg.org/multipage/document-sequences.html#active-document
    active_document: DocumentMember,
    /// https://html.spec.whatwg.org/multipage/document-sequences.html#opener-browsing-context
    // NB: Held as its WindowProxy, which also stands for a browsing context another process holds.
    opener_browsing_context_window_proxy: WindowProxyMember,
    /// https://html.spec.whatwg.org/multipage/browsers.html#one-permitted-sandboxed-navigator
    the_one_permitted_sandboxed_navigator: BrowsingContextMember,
    /// https://html.spec.whatwg.org/multipage/browsers.html#popup-sandboxing-flag-set
    #[gc(untraced)]
    popup_sandboxing_flag_set: Cell<SandboxingFlagSet>,
    /// https://html.spec.whatwg.org/multipage/document-sequences.html#is-popup
    #[gc(untraced)]
    is_popup: Cell<bool>,
    /// https://html.spec.whatwg.org/multipage/document-sequences.html#is-auxiliary
    #[gc(untraced)]
    is_auxiliary: Cell<bool>,
}

/// The start of every HTML::BrowsingContext.
#[repr(C)]
pub struct BrowsingContextPrefix {
    cell: OpaqueCxx<u64, 2>,
    core: BrowsingContextCore,
}

/// An HTML::BrowsingContext, held on the stack, which keeps it alive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub struct BrowsingContextRef(NonNull<c_void>);

/// A browsing context, as a function that crosses to C++ takes it.
pub type RawBrowsingContextRef = BrowsingContextRef;

/// A browsing context or null, as a function that crosses to C++ returns it.
pub type RawNullableBrowsingContextRef = Option<BrowsingContextRef>;

impl BrowsingContextRef {
    /// # Safety
    ///
    /// `cell` must be the start of a live HTML::BrowsingContext, which the caller keeps alive for as long as the
    /// reference is held.
    pub unsafe fn from_cell(cell: NonNull<c_void>) -> Self {
        Self(cell)
    }

    pub fn as_non_null(self) -> NonNull<c_void> {
        self.0
    }

    fn core(&self) -> &BrowsingContextCore {
        // SAFETY: The browsing context is live, and every BrowsingContext starts with a BrowsingContextPrefix, which
        //         BrowsingContext.cpp asserts.
        unsafe { &self.0.cast::<BrowsingContextPrefix>().as_ref().core }
    }

    /// The HTML::WindowProxy of the browsing context, that of the main world, or none until it is set up.
    pub fn window_proxy(self) -> Option<NonNull<c_void>> {
        self.core().window_proxy.get()
    }

    /// # Safety
    ///
    /// `window_proxy` must be a live HTML::WindowProxy.
    pub unsafe fn set_window_proxy(self, window_proxy: NonNull<c_void>) {
        self.core().window_proxy.set(Some(window_proxy));
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#active-document
    pub fn active_document(self) -> Option<NodeRef> {
        // SAFETY: The browsing context keeps its active document alive.
        self.core()
            .active_document
            .get()
            .map(|document| unsafe { NodeRef::from_pointer(document) })
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#active-document
    pub(super) fn set_active_document(self, document: NodeRef) {
        self.core().active_document.set(document.pointer());
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#opener-browsing-context
    pub(super) fn opener_navigable(self) -> Option<NavigableRef> {
        let window_proxy = self.core().opener_browsing_context_window_proxy.get()?;
        // SAFETY: The browsing context keeps the WindowProxy alive.
        let navigable: Option<NavigableRef> = unsafe { web_html_window_proxy_navigable(window_proxy) }.into();
        navigable.filter(|navigable| !navigable.has_been_destroyed())
    }

    /// The HTML::WindowProxy of the opener browsing context, if there is one.
    /// https://html.spec.whatwg.org/multipage/document-sequences.html#opener-browsing-context
    pub fn opener_browsing_context_window_proxy(self) -> Option<NonNull<c_void>> {
        self.opener_navigable()?;
        self.core().opener_browsing_context_window_proxy.get()
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#opener-browsing-context
    pub fn set_opener_browsing_context(self, opener: Option<BrowsingContextRef>) {
        self.core()
            .opener_browsing_context_window_proxy
            .set(opener.and_then(BrowsingContextRef::window_proxy));
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#is-popup
    pub fn is_popup(self) -> bool {
        self.core().is_popup.get()
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#is-popup
    pub fn set_is_popup(self, is_popup: bool) {
        self.core().is_popup.set(is_popup);
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#is-auxiliary
    pub fn is_auxiliary(self) -> bool {
        self.core().is_auxiliary.get()
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#is-auxiliary
    pub fn set_is_auxiliary(self, is_auxiliary: bool) {
        self.core().is_auxiliary.set(is_auxiliary);
    }

    /// https://html.spec.whatwg.org/multipage/browsers.html#popup-sandboxing-flag-set
    pub fn set_popup_sandboxing_flag_set(self, popup_sandboxing_flag_set: SandboxingFlagSet) {
        self.core().popup_sandboxing_flag_set.set(popup_sandboxing_flag_set);
    }

    /// https://html.spec.whatwg.org/multipage/browsers.html#one-permitted-sandboxed-navigator
    pub(super) fn set_the_one_permitted_sandboxed_navigator(self, navigator: Option<BrowsingContextRef>) {
        self.core().the_one_permitted_sandboxed_navigator.set(navigator);
    }

    /// The node navigable of the active document of the one permitted sandboxed navigator.
    /// https://html.spec.whatwg.org/multipage/browsers.html#one-permitted-sandboxed-navigator
    pub(super) fn one_permitted_sandboxed_navigator_navigable(self) -> Option<NavigableRef> {
        let navigator = self.core().the_one_permitted_sandboxed_navigator.get()?;
        node_navigable(navigator.active_document()?).map(|navigable| *navigable)
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#bc-tlbc
    pub fn top_level_browsing_context(self) -> Option<BrowsingContextRef> {
        // 1. If start's active document is not fully active, then return null.
        let active_document = self
            .active_document()
            .expect("a browsing context has an active document");
        if !is_fully_active(active_document) {
            return None;
        }

        // 2. Let navigable be start's active document's node navigable.
        let mut navigable = *node_navigable(active_document).expect("a fully active document has a node navigable");

        // 3. While navigable's parent is not null, set navigable to navigable's parent.
        while let Some(parent) = navigable.parent() {
            navigable = parent;
        }

        // 4. Return navigable's active browsing context.
        // NB: This is null if another process hosts navigable's document.
        navigable.as_local()?.active_browsing_context()
    }
}

/// https://html.spec.whatwg.org/multipage/browsers.html#determining-the-creation-sandboxing-flags
pub(crate) fn determine_the_creation_sandboxing_flags(
    browsing_context: BrowsingContextRef,
    embedder: Option<NodeRef>,
) -> SandboxingFlagSet {
    // To determine the creation sandboxing flags for browsing context (a browsing context), given embedder (null or an
    // element), return the union of the flags that are present in the following sandboxing flag sets:
    let mut sandboxing_flags = SandboxingFlagSet::default();
    match embedder {
        // - If embedder is null, then the flags set on browsing context's popup sandboxing flag set.
        None => sandboxing_flags |= browsing_context.core().popup_sandboxing_flag_set.get(),
        Some(embedder) => {
            // - If embedder is an element, then the flags set on embedder's iframe sandboxing flag set.
            if is_iframe(embedder) {
                sandboxing_flags |= iframe_sandboxing_flag_set(embedder);
            }

            // - If embedder is an element, then the flags set on embedder's node document's active sandboxing flag set.
            sandboxing_flags |= embedder.document_core().active_sandboxing_flag_set();
        }
    }
    sandboxing_flags
}

/// # Safety
///
/// `core` must be the core of a live browsing context, and `visitor` a visitor LibGC passed its visit_edges().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_trace_browsing_context(core: &BrowsingContextCore, visitor: *mut GCVisitor) {
    // SAFETY: Guaranteed by the caller.
    core.trace(&mut unsafe { libgc_api::Visitor::from_raw(visitor) });
}

/// # Safety
///
/// `browsing_context` must be live, and the call made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_browsing_context_opener_navigable(
    browsing_context: RawBrowsingContextRef,
) -> RawNullableNavigableRef {
    browsing_context.opener_navigable().into()
}

/// # Safety
///
/// `browsing_context` must be live, and the call made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_browsing_context_one_permitted_sandboxed_navigator_navigable(
    browsing_context: RawBrowsingContextRef,
) -> RawNullableNavigableRef {
    browsing_context.one_permitted_sandboxed_navigator_navigable().into()
}

/// # Safety
///
/// `browsing_context` must be live, and the call made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_browsing_context_top_level_browsing_context(
    browsing_context: RawBrowsingContextRef,
) -> RawNullableBrowsingContextRef {
    browsing_context.top_level_browsing_context()
}
