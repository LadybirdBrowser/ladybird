/*
 * Copyright (c) 2024-2025, Tim Ledbetter <tim.ledbetter@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://svgwg.org/svg2-draft/embedded.html#ImageElement

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;

use libgc_api::Trace;
use liburl_rust::Url;
use liburl_rust::url::ExcludeFragment;

use crate::dom::dispatch::{ERROR, LOAD, fire_an_event};
use crate::dom::document::is_temporary_document_for_fragment_parsing;
use crate::dom::element::as_element;
use crate::dom::hooks::{self, ImageRequestStep};
use crate::dom::node::NodeCell;
use crate::dom::node_ref::{NodeRef, RawNodeRef};
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::BorrowedString;
use crate::dom::trace::WrappableMember;
use crate::html::hyperlink::{href_or_xlink_href_value, svg_href_after_change};
use crate::html::image_provider::{image_data_of_shared_resource_request, shared_resource_request_for_url};
use crate::html::script::DocumentLoadEventDelayer;
use crate::stage::MainThread;
use crate::svg::use_element::{ensure_svg_image_state, svg_image_state};

crate::stage::main_thread_ffi_entries!(without_host);

unsafe extern "C" {
    /// Fetches `resource_request` if nothing has yet, and calls rust_svg_image_element_fetch_ended() once the fetch ends.
    fn web_svg_image_element_fetch(image: RawNodeRef, resource_request: NonNull<c_void>, fetch_id: u64);
    /// Queues an element task that runs rust_svg_image_element_event_task() with `task_id`.
    fn web_svg_image_element_queue_event_task(image: RawNodeRef, task_id: u64);
    /// Tells style, painting and layout that the image `image` shows changed.
    fn web_svg_image_element_image_changed(image: RawNodeRef);
    fn web_svg_image_element_push_paint_facts(image: RawNodeRef);
    /// Registers `image` as a client of `image_data`, if it is not null, and remembers that in `registered`.
    fn web_svg_image_element_register_image_client(image: RawNodeRef, registered: *mut usize, image_data: *mut c_void);
    /// Unregisters `image` from what `registered` remembers.
    fn web_svg_image_element_unregister_image_client(image: RawNodeRef, registered: *mut usize);
}

#[repr(u8)]
#[derive(Clone, Copy)]
#[expect(dead_code, reason = "C++ constructs the variants")]
pub enum ImageElementFetchEnd {
    Loaded,
    Failed,
    Stopped,
}

#[derive(Clone, Copy)]
enum FetchEvent {
    Load,
    Error,
}

#[derive(Clone, Copy)]
struct PendingEvent {
    fetch_id: u64,
    event: FetchEvent,
}

#[derive(Default)]
pub(crate) struct ImageElementState {
    href: RefCell<Option<Url>>,
    resource_request: WrappableMember,
    /// The raw GC::WeakImpl of the decoded image data that the element registered with as a client, or 0.
    registered_image_data: Cell<usize>,
    load_event_delayer: RefCell<Option<DocumentLoadEventDelayer>>,
    current_fetch_id: Cell<u64>,
    pending_event: Cell<Option<PendingEvent>>,
    current_event_task_id: Cell<u64>,
}

// SAFETY: Visits the resource request in place. The other fields hold no cells, as the delayer holds its document weakly.
unsafe impl Trace for ImageElementState {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        self.resource_request.trace(visitor);
    }
}

impl ImageElementState {
    /// The C++ HTML::DecodedImageData of the resource request, or null.
    fn image_data(&self) -> *mut c_void {
        self.resource_request
            .get()
            // SAFETY: The member keeps the resource request alive.
            .and_then(|resource_request| unsafe { image_data_of_shared_resource_request(resource_request) })
            .map_or(core::ptr::null_mut(), NonNull::as_ptr)
    }

    fn register_image_client(&self, image: NodeRef) {
        // SAFETY: The element is live, and unregisters in finalize() before it dies.
        unsafe {
            web_svg_image_element_register_image_client(image, self.registered_image_data.as_ptr(), self.image_data());
        }
    }

    fn unregister_image_client(&self, image: NodeRef) {
        // SAFETY: The element is the one that registered.
        unsafe { web_svg_image_element_unregister_image_client(image, self.registered_image_data.as_ptr()) };
    }
}

/// The C++ HTML::SharedResourceRequest of the image that `image` shows, if it has one.
pub(crate) fn resource_request(image: NodeRef) -> Option<NonNull<c_void>> {
    svg_image_state(image)?.resource_request.get()
}

pub(crate) fn finalize(image: NodeRef) {
    if let Some(state) = svg_image_state(image) {
        state.unregister_image_client(image);
    }
}

pub(crate) fn adopting_steps(main_thread: &mut MainThread<'_>, image: NodeRef, old_document: NodeRef) {
    if let Some(state) = svg_image_state(image) {
        if state.load_event_delayer.borrow().is_some() {
            state
                .load_event_delayer
                .replace(Some(DocumentLoadEventDelayer::new(image.document())));
        }

        // NB: A task queued for the old document is dropped with it, so the new document gets the pending event instead.
        if let Some(PendingEvent { fetch_id, event }) = state.pending_event.get() {
            fire_event_for_fetch(image, state, fetch_id, event);
        }
    }

    // NB: See process_the_url().
    if is_temporary_document_for_fragment_parsing(old_document) {
        let href = href_or_xlink_href_value(as_element(main_thread, image)).map(|value| value.to_utf16_string());
        process_the_url(main_thread, image, href);
    }
}

pub(crate) fn attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    image: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    let local_name = name.local_name().raw_identity();
    if local_name == ak::fly_string_raw!("href")
        && let Some(href) = svg_href_after_change(main_thread, image, name)
    {
        process_the_url(main_thread, image, href);
    }

    if local_name == ak::fly_string_raw!("preserveAspectRatio") {
        // SAFETY: The element is live.
        unsafe { web_svg_image_element_push_paint_facts(image) };
    }
}

// https://svgwg.org/svg2-draft/linking.html#processingURL
fn process_the_url(main_thread: &mut MainThread<'_>, image: NodeRef, href: Option<ak::Utf16String>) {
    // AD-HOC: An element in a temporary document for fragment parsing does not fetch anything, so that markup parsed
    //         into such a document, for example by the Sanitizer API, causes no network requests for elements that
    //         are never inserted anywhere. The URL is processed once the element is adopted into another document.
    if is_temporary_document_for_fragment_parsing(image.document()) {
        return;
    }

    let state = ensure_svg_image_state(main_thread, image);
    let url = href.and_then(|href| hooks::encoding_parse_url(main_thread, image, &href));
    state.href.replace(url.clone());
    match url {
        Some(url) => fetch_the_document(image, state, &url),
        None => abandon_the_current_fetch(image, state),
    }
}

fn abandon_the_current_fetch(image: NodeRef, state: &ImageElementState) {
    // AD-HOC: Without a URL to fetch, the element has no image request. An earlier request that is still loading must
    //         not fire events or keep delaying the load event, and an image that has already loaded is no longer the
    //         element's image.
    state.current_fetch_id.set(state.current_fetch_id.get() + 1);
    state.load_event_delayer.replace(None);
    if state.resource_request.get().is_none() {
        return;
    }
    state.unregister_image_client(image);
    state.resource_request.clear();
    // SAFETY: The element is live.
    unsafe { web_svg_image_element_image_changed(image) };
}

// https://svgwg.org/svg2-draft/linking.html#processingURL-fetch
fn fetch_the_document(image: NodeRef, state: &ImageElementState, url: &Url) {
    // NB: Replacing the delayer releases the one held for the previous request, so the document only waits for the
    //     current request.
    state
        .load_event_delayer
        .replace(Some(DocumentLoadEventDelayer::new(image.document())));
    state.unregister_image_client(image);
    let resource_request = shared_resource_request_for_url(image.document(), url);
    state.resource_request.set(resource_request);
    let fetch_id = state.current_fetch_id.get() + 1;
    state.current_fetch_id.set(fetch_id);
    // SAFETY: The element is live, and keeps its resource request alive.
    unsafe { web_svg_image_element_fetch(image, resource_request, fetch_id) };
}

/// Runs the steps of `image` for the end of the fetch `fetch_id` of its resource request.
///
/// # Safety
///
/// `image` must be a live image element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_svg_image_element_fetch_ended(
    image: &NodeCell,
    fetch_id: u64,
    fetch_end: ImageElementFetchEnd,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, image) = unsafe { main_thread_and_node(image) };
    let state = svg_image_state(image).expect("an image element that fetched has its state");

    // AD-HOC: A request that finishes after href has changed is no longer the element's image request. Its completion
    //         must not fire events or release the load event delayer of the current request. Shared resource requests
    //         are shared per URL and CORS mode, so each fetch gets its own ID instead of comparing requests.
    if fetch_id != state.current_fetch_id.get() {
        return;
    }

    match fetch_end {
        ImageElementFetchEnd::Loaded => {
            state.register_image_client(image);
            // SAFETY: The element is live.
            unsafe { web_svg_image_element_image_changed(image) };

            // https://w3c.github.io/paint-timing/#sec-modifications-dom
            // When an Element element's associated image request has become completely available, run the algorithm
            // to process an image that finished loading passing in element and its associated image request as
            // inputs.
            process_an_image_that_finished_loading(&mut main_thread, image, state);

            fire_event_for_fetch(image, state, fetch_id, FetchEvent::Load);
        }
        ImageElementFetchEnd::Failed => fire_event_for_fetch(image, state, fetch_id, FetchEvent::Error),
        ImageElementFetchEnd::Stopped => drop(state.load_event_delayer.take()),
    }
}

fn process_an_image_that_finished_loading(main_thread: &mut MainThread<'_>, image: NodeRef, state: &ImageElementState) {
    let href = state.href.borrow().clone();
    let href = href.expect("an image element that fetches has an href");
    let url = ak::Utf16String::from_utf8(href.serialize(ExcludeFragment::No));
    hooks::image_request_step(
        main_thread,
        image,
        ImageRequestStep::ProcessAnImageThatFinishedLoading,
        state.image_data(),
        url.raw_identity(),
        0.0,
        None,
    );
}

// NB: Like an img element's, the events are fired from a task, even for a request that has already completed.
fn fire_event_for_fetch(image: NodeRef, state: &ImageElementState, fetch_id: u64, event: FetchEvent) {
    let task_id = state.current_event_task_id.get() + 1;
    state.current_event_task_id.set(task_id);
    state.pending_event.set(Some(PendingEvent { fetch_id, event }));
    // SAFETY: The element is live.
    unsafe { web_svg_image_element_queue_event_task(image, task_id) };
}

/// Runs the task `task_id` that fire_event_for_fetch() queued for `image`.
///
/// # Safety
///
/// `image` must be a live image element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_svg_image_element_event_task(image: &NodeCell, task_id: u64) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, image) = unsafe { main_thread_and_node(image) };
    let state = svg_image_state(image).expect("an image element that fetched has its state");
    if task_id != state.current_event_task_id.get() {
        return;
    }
    let Some(PendingEvent { fetch_id, event }) = state.pending_event.take() else {
        return;
    };
    if fetch_id != state.current_fetch_id.get() {
        return;
    }
    state.load_event_delayer.replace(None);
    let event_type = match event {
        FetchEvent::Load => LOAD,
        FetchEvent::Error => ERROR,
    };
    fire_an_event(&mut main_thread, image, event_type, 0);
}
