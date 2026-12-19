/*
 * Copyright (c) 2020-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2023, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The state that the embed, frame, iframe and object elements share as navigable containers,
//! https://html.spec.whatwg.org/multipage/document-sequences.html#navigable-container
//!
//! C++ keeps the navigables, and creates, swaps and destroys the content navigable of a container.

use core::cell::{Cell, OnceCell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::HashSet;

use libgc_api::Trace;

use super::presentational_hints::{attribute_in_no_namespace, equals_ignoring_case};
use super::script::web_dom_document_schedule_html_parser_end_check;
use crate::dom::bindings::{cell_of, main_thread_and_node as main_thread_and_node_of_call};
use crate::dom::element::as_element;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::{NodeRef, RawNodeRef, RawNullableNodeRef};
use crate::dom::rare_extras::{ensure_rare_extras, rare_extras};
use crate::dom::trace::WrappableMember;
use crate::stage::{MainThread, OnMainThread};

crate::stage::main_thread_ffi_entries!(without_host);

unsafe extern "C" {
    /// The active document of `navigable`, or null where it has none or another process hosts it.
    fn web_html_content_navigable_active_document(navigable: NonNull<c_void>) -> RawNullableNodeRef;
    /// The active HTML::WindowProxy of `navigable`, or null.
    fn web_html_content_navigable_active_window_proxy(navigable: NonNull<c_void>) -> *mut c_void;
    fn web_html_content_navigable_is_in_a_destroyed_subtree(navigable: NonNull<c_void>) -> bool;
    fn web_html_content_navigable_delays_the_load_event_of_its_container(navigable: NonNull<c_void>) -> bool;
    /// Lays the content document of `container` out again, and reports the state of `container` to the UI process.
    fn web_html_navigable_container_viewport_scrolling_changed(container: RawNodeRef);
    /// Whether the origins of the documents are same origin-domain.
    fn web_html_navigable_container_documents_are_same_origin_domain(a: RawNodeRef, b: RawNodeRef) -> bool;
    fn web_html_navigable_container_document_is_svg(document: RawNodeRef) -> bool;
}

thread_local! {
    /// Every navigable container, which its finalizer removes.
    static NAVIGABLE_CONTAINERS: RefCell<HashSet<NodeRef>> = RefCell::default();
}

/// The rects, in device pixels, that a container last reported to the UI process for its content navigable.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ReportedContentNavigableViewport {
    /// The x, y, width and height of the content box, in the viewport of the local root.
    pub rect: [i32; 4],
    /// The x, y, width and height of the part of the content box that the top-level viewport shows.
    pub intersection: [i32; 4],
}

pub(crate) struct NavigableContainerState {
    /// https://html.spec.whatwg.org/multipage/document-sequences.html#content-navigable
    content_navigable: WrappableMember,
    /// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#potentially-delays-the-load-event
    potentially_delays_the_load_event: Cell<bool>,
    content_navigable_may_be_restored: Cell<bool>,
    suppresses_viewport_scrolling: Cell<bool>,
    used_color_scheme_is_dark: Cell<bool>,
    reported_stats_displayed: Cell<Option<bool>>,
    reported_viewport: Cell<Option<ReportedContentNavigableViewport>>,
}

impl Default for NavigableContainerState {
    fn default() -> Self {
        Self {
            content_navigable: WrappableMember::null(),
            // NB: All of embed, frame, iframe and object elements potentially delay the load event.
            potentially_delays_the_load_event: Cell::new(true),
            content_navigable_may_be_restored: Cell::new(false),
            suppresses_viewport_scrolling: Cell::new(false),
            used_color_scheme_is_dark: Cell::new(false),
            reported_stats_displayed: Cell::new(None),
            reported_viewport: Cell::new(None),
        }
    }
}

/// The state of a navigable container, from the first time some of it differs from the default.
#[derive(Default)]
pub(crate) struct NavigableContainerField(OnceCell<Box<NavigableContainerState>>);

// SAFETY: Visits the content navigable in place, in the allocation the node owns. The other fields hold no cells.
unsafe impl Trace for NavigableContainerField {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        if let Some(state) = self.0.get() {
            state.content_navigable.trace(visitor);
        }
    }
}

fn state<'a>(container: NodeRef) -> Option<&'a NavigableContainerState> {
    rare_extras(container)?
        .rarer()?
        .navigable_container
        .0
        .get()
        .map(|state| &**state)
}

fn ensure_state<'a>(main_thread: &mut MainThread<'_>, container: NodeRef) -> &'a NavigableContainerState {
    ensure_rare_extras(main_thread, container)
        .ensure_rarer()
        .navigable_container
        .0
        .get_or_init(Box::default)
}

pub(crate) fn creation_steps(_: &mut MainThread<'_>, container: NodeRef) {
    NAVIGABLE_CONTAINERS.with_borrow_mut(|containers| containers.insert(container));
}

pub(crate) fn finalize(container: NodeRef) {
    NAVIGABLE_CONTAINERS.with_borrow_mut(|containers| containers.remove(&container));
}

/// Calls `on_container` with `context` and each navigable container, which must neither make nor collect one.
///
/// # Safety
///
/// The call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_for_each_navigable_container(
    context: *mut c_void,
    on_container: unsafe extern "C" fn(context: *mut c_void, container: RawNodeRef),
) {
    NAVIGABLE_CONTAINERS.with_borrow(|containers| {
        for &container in containers {
            // SAFETY: The container is live, and the caller passes the context that the callback takes.
            unsafe { on_container(context, container) };
        }
    });
}

/// https://html.spec.whatwg.org/multipage/document-sequences.html#content-navigable
fn content_navigable(container: NodeRef) -> Option<NonNull<c_void>> {
    state(container)?.content_navigable.get()
}

/// https://html.spec.whatwg.org/multipage/browsers.html#concept-bcc-content-document
fn content_document_of(container: NodeRef) -> Option<NodeRef> {
    // 1. If container's content navigable is null, then return null.
    let content_navigable = content_navigable(container)?;

    // 2. Let document be container's content navigable's active document.
    // NB: A document hosted by another process is never same origin-domain with container's node document here, until
    //     same-origin documents of different pages are stitched together.
    // AD-HOC: The active document can be null during navigation, after the old document has been destroyed but before
    //         the new document has been set.
    // SAFETY: The container keeps its content navigable alive, which keeps its active document alive.
    let document: Option<NodeRef> = unsafe { web_html_content_navigable_active_document(content_navigable) }.into();
    let document = document?;

    // 3. If document's origin and container's node document's origin are not same origin-domain, then return null.
    // SAFETY: The documents are live.
    if !unsafe { web_html_navigable_container_documents_are_same_origin_domain(document, container.document()) } {
        return None;
    }

    // 4. Return document.
    Some(document)
}

/// https://html.spec.whatwg.org/multipage/browsers.html#concept-bcc-content-document
///
/// # Safety
///
/// `container` must be a navigable container. The returned document is only guaranteed to stay alive until the caller
/// next calls into C++, so the caller must root it before then.
pub unsafe fn content_document(cx: impl OnMainThread, container: &NodeCell) -> Option<&NodeCell> {
    let (_, node) = main_thread_and_node_of_call(cx, container);
    content_document_of(node).map(|document| cell_of(container, document))
}

/// https://html.spec.whatwg.org/multipage/embedded-content-other.html#dom-media-getsvgdocument
///
/// # Safety
///
/// As for [`content_document`].
pub unsafe fn get_svg_document(cx: impl OnMainThread, container: &NodeCell) -> Option<&NodeCell> {
    let (_, node) = main_thread_and_node_of_call(cx, container);

    // 1. Let document be this element's content document.
    let document = content_document_of(node);

    // 2. If document is non-null and was created by the page load processing model for XML files section because the computed type of the resource in the navigate algorithm was image/svg+xml, then return document.
    if let Some(document) = document
        // SAFETY: The document is live.
        && unsafe { web_html_navigable_container_document_is_svg(document) }
    {
        return Some(cell_of(container, document));
    }

    // 3. Return null.
    None
}

/// The active HTML::WindowProxy of the content navigable of `container`, a navigable container, or null.
/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#dom-iframe-contentwindow
pub fn content_window(cx: impl OnMainThread, container: &NodeCell) -> *mut c_void {
    let (_, container) = main_thread_and_node_of_call(cx, container);
    let Some(content_navigable) = content_navigable(container) else {
        return core::ptr::null_mut();
    };

    // INTEROP: Browsers discard the navigables of a removed navigable container right away, while the spec only
    //          destroys their documents in a later task. So a navigable in a destroyed subtree has no WindowProxy here.
    // SAFETY: The container keeps its content navigable alive.
    if unsafe { web_html_content_navigable_is_in_a_destroyed_subtree(content_navigable) } {
        return core::ptr::null_mut();
    }

    // SAFETY: As above.
    unsafe { web_html_content_navigable_active_window_proxy(content_navigable) }
}

/// The active HTML::WindowProxy of the content navigable of `container`, a navigable container, if it has a content
/// navigable.
pub fn active_window_proxy_of_content_navigable(cx: impl OnMainThread, container: &NodeCell) -> Option<*mut c_void> {
    let (_, container) = main_thread_and_node_of_call(cx, container);
    // SAFETY: The container keeps its content navigable alive.
    content_navigable(container)
        .map(|content_navigable| unsafe { web_html_content_navigable_active_window_proxy(content_navigable) })
}

/// The HTML::Navigable that is the content navigable of `container`, or null.
///
/// # Safety
///
/// `container` must be a live navigable container, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigable_container_content_navigable(container: &NodeCell) -> *mut c_void {
    // SAFETY: Guaranteed by the caller.
    let (_, container) = unsafe { main_thread_and_node(container) };
    content_navigable(container).map_or(core::ptr::null_mut(), NonNull::as_ptr)
}

/// # Safety
///
/// As for [`rust_html_navigable_container_content_navigable`], and `navigable` must be null or the start of a live
/// HTML::Navigable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigable_container_set_content_navigable(
    container: &NodeCell,
    navigable: *mut c_void,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, container) = unsafe { main_thread_and_node(container) };
    let member = &ensure_state(&mut main_thread, container).content_navigable;
    match NonNull::new(navigable) {
        Some(navigable) => member.set(navigable),
        None => member.clear(),
    }
}

/// Forgets what `container` reported to the UI process about its content navigable, so that it reports it again.
///
/// # Safety
///
/// As for [`rust_html_navigable_container_content_navigable`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigable_container_forget_reports(container: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (_, container) = unsafe { main_thread_and_node(container) };
    if let Some(state) = state(container) {
        state.reported_viewport.set(None);
        state.reported_stats_displayed.set(None);
    }
}

/// # Safety
///
/// As for [`rust_html_navigable_container_content_navigable`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigable_container_set_content_navigable_may_be_restored(
    container: &NodeCell,
    value: bool,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, container) = unsafe { main_thread_and_node(container) };
    ensure_state(&mut main_thread, container)
        .content_navigable_may_be_restored
        .set(value);
}

/// Whether the content navigable of `container` could still be restored until this call.
///
/// # Safety
///
/// As for [`rust_html_navigable_container_content_navigable`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigable_container_take_content_navigable_may_be_restored(
    container: &NodeCell,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (_, container) = unsafe { main_thread_and_node(container) };
    state(container).is_some_and(|state| state.content_navigable_may_be_restored.take())
}

/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#potentially-delays-the-load-event
///
/// # Safety
///
/// As for [`rust_html_navigable_container_content_navigable`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigable_container_currently_delays_the_load_event(container: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (_, container) = unsafe { main_thread_and_node(container) };
    let Some(state) = state(container) else {
        return false;
    };
    if !state.potentially_delays_the_load_event.get() {
        return false;
    }

    // If an element type potentially delays the load event, then for each element element of that type,
    // the user agent must delay the load event of element's node document if element's content navigable is non-null
    // and any of the following are true:
    let Some(content_navigable) = state.content_navigable.get() else {
        return false;
    };

    if state.content_navigable_may_be_restored.get() {
        return true;
    }

    // SAFETY: The container keeps its content navigable alive.
    unsafe { web_html_content_navigable_delays_the_load_event_of_its_container(content_navigable) }
}

/// # Safety
///
/// As for [`rust_html_navigable_container_content_navigable`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigable_container_set_potentially_delays_the_load_event(
    container: &NodeCell,
    value: bool,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, container) = unsafe { main_thread_and_node(container) };
    ensure_state(&mut main_thread, container)
        .potentially_delays_the_load_event
        .set(value);
    if !value {
        // SAFETY: The document is live.
        unsafe { web_dom_document_schedule_html_parser_end_check(container.document().cell().into()) };
    }
}

/// # Safety
///
/// As for [`rust_html_navigable_container_content_navigable`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigable_container_suppresses_viewport_scrolling(container: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (_, container) = unsafe { main_thread_and_node(container) };
    state(container).is_some_and(|state| state.suppresses_viewport_scrolling.get())
}

/// Runs the steps of `container` for a change to its scrolling attribute.
///
/// # Safety
///
/// As for [`rust_html_navigable_container_content_navigable`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigable_container_scrolling_attribute_changed(container: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, container) = unsafe { main_thread_and_node(container) };
    if !matches!(
        container.class_id(),
        NodeClassId::HTMLIFrameElement | NodeClassId::HTMLFrameElement
    ) {
        return;
    }

    // https://html.spec.whatwg.org/multipage/rendering.html#the-page
    let scrolling = attribute_in_no_namespace(as_element(&main_thread, container), ak::fly_string_raw!("scrolling"));
    let suppresses_scrolling = scrolling.is_some_and(|value| {
        ["no", "off", "noscroll"]
            .into_iter()
            .any(|keyword| equals_ignoring_case(value.units(), keyword))
    });
    let state = ensure_state(&mut main_thread, container);
    if state.suppresses_viewport_scrolling.replace(suppresses_scrolling) == suppresses_scrolling {
        return;
    }
    if state.content_navigable.get().is_some() {
        // SAFETY: The container is live, and has a content navigable.
        unsafe { web_html_navigable_container_viewport_scrolling_changed(container) };
    }
}

/// # Safety
///
/// As for [`rust_html_navigable_container_content_navigable`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigable_container_used_color_scheme_is_dark(container: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (_, container) = unsafe { main_thread_and_node(container) };
    state(container).is_some_and(|state| state.used_color_scheme_is_dark.get())
}

/// Returns whether this changed the used color scheme of `container`.
///
/// # Safety
///
/// As for [`rust_html_navigable_container_content_navigable`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigable_container_set_used_color_scheme_is_dark(
    container: &NodeCell,
    is_dark: bool,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, container) = unsafe { main_thread_and_node(container) };
    let state = ensure_state(&mut main_thread, container);
    state.used_color_scheme_is_dark.replace(is_dark) != is_dark
}

/// # Safety
///
/// As for [`rust_html_navigable_container_content_navigable`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigable_container_stats_displayed(container: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (_, container) = unsafe { main_thread_and_node(container) };
    state(container).is_some_and(|state| state.reported_stats_displayed.get() == Some(true))
}

/// Returns whether `displayed` differs from what `container` reported last.
///
/// # Safety
///
/// As for [`rust_html_navigable_container_content_navigable`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigable_container_set_reported_stats_displayed(
    container: &NodeCell,
    displayed: bool,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, container) = unsafe { main_thread_and_node(container) };
    let state = ensure_state(&mut main_thread, container);
    state.reported_stats_displayed.replace(Some(displayed)) != Some(displayed)
}

/// Returns whether `viewport` differs from what `container` reported last.
///
/// # Safety
///
/// As for [`rust_html_navigable_container_content_navigable`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigable_container_set_reported_viewport(
    container: &NodeCell,
    viewport: ReportedContentNavigableViewport,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, container) = unsafe { main_thread_and_node(container) };
    let state = ensure_state(&mut main_thread, container);
    state.reported_viewport.replace(Some(viewport)) != Some(viewport)
}
