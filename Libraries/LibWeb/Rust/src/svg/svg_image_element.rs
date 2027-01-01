/*
 * Copyright (c) 2024-2025, Tim Ledbetter <tim.ledbetter@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://svgwg.org/svg2-draft/embedded.html#ImageElement

use crate::css::style::replaced_content::record_replaced_content_input;
use crate::dom::layout_invalidation::{LayoutUpdateReason, set_needs_layout_update};
use crate::html::image_provider::push_shown_image_paint_facts;
use core::cell::{Cell, RefCell};

use ak::{Generation, GenerationCounter};
use libgc_api::Trace;
use liburl_rust::Url;
use liburl_rust::url::ExcludeFragment;

use crate::dom::dispatch::{ERROR, LOAD, fire_an_event};
use crate::dom::document::{is_fully_active, is_temporary_document_for_fragment_parsing};
use crate::dom::document_load_event_delayer::DocumentLoadEventDelayer;
use crate::dom::element::as_element;
use crate::dom::hooks::{
    IMAGE_REQUEST_STATE_BROKEN, IMAGE_REQUEST_STATE_COMPLETELY_AVAILABLE, IMAGE_REQUEST_STATE_UNAVAILABLE,
};
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::BorrowedString;
use crate::html::event_loop::task::{TaskSource, queue_an_element_task};
use crate::html::hyperlink::{href_or_xlink_href_value, svg_href_after_change};
use crate::html::image::{CORS_SETTING_NO_CORS, ImageDecodeFacts};
use crate::html::image_hooks::{self, ImageElementFetchEnd};
use crate::html::image_provider::{
    ElementImage, SharedResourceRequestRef, fetch_image, shared_resource_request_for_url,
};
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use crate::stage::TreeChange;
use crate::svg::use_element::{ensure_svg_image_state, svg_image_state};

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
    image: ElementImage,
    load_event_delayer: RefCell<Option<DocumentLoadEventDelayer>>,
    current_fetch_id: Cell<u64>,
    /// Tells the image requests of the element apart, which change as soon as its URL does.
    request_generation: GenerationCounter,
    pending_event: Cell<Option<PendingEvent>>,
    current_event_task_id: Cell<u64>,
    /// Whether the current fetch ended without an image.
    is_broken: Cell<bool>,
}

// SAFETY: Visits the image in place. The other fields hold no cells, as the delayer holds its document weakly.
unsafe impl Trace for ImageElementState {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        self.image.trace(visitor);
    }
}

/// The shared resource request of the image that `image` shows, if it has one.
pub(crate) fn resource_request(image: NodeRef) -> Option<SharedResourceRequestRef> {
    svg_image_state(image)?.image.resource_request()
}

/// Whether the state of the image request of `image`, an SVG image element, is broken.
pub(crate) fn is_broken(image: NodeRef) -> bool {
    svg_image_state(image).is_some_and(|state| state.is_broken.get())
}

/// What decode() on `image`, an SVG image element, needs to know. An element without a URL to fetch counts as broken.
pub(crate) fn decode_facts(image: NodeRef) -> ImageDecodeFacts {
    let state = svg_image_state(image);
    let shared_resource_request = resource_request(image);
    let image_data = state.and_then(|state| state.image.image_data());
    ImageDecodeFacts {
        shared_resource_request,
        node_document_is_fully_active: is_fully_active(image.document()),
        has_lazy_load_resumption_steps: false,
        starts_requests_at_once: true,
        state: if shared_resource_request.is_none() || is_broken(image) {
            IMAGE_REQUEST_STATE_BROKEN
        } else if image_data.is_some() {
            IMAGE_REQUEST_STATE_COMPLETELY_AVAILABLE
        } else {
            IMAGE_REQUEST_STATE_UNAVAILABLE
        },
        image_data,
        serial: state.map_or(Generation::NEVER, |state| state.request_generation.current()),
    }
}

pub(crate) fn finalize(image: NodeRef) {
    if let Some(state) = svg_image_state(image) {
        state.image.unregister_client(image);
    }
}

pub(crate) fn adopting_steps(tree: &mut TreeChange<'_, '_>, image: NodeRef, old_document: NodeRef) {
    if let Some(state) = svg_image_state(image) {
        if state.load_event_delayer.borrow().is_some() {
            state
                .load_event_delayer
                .replace(Some(DocumentLoadEventDelayer::new(image.document())));
        }

        // NB: A task queued for the old document is dropped with it, so the new document gets the pending event instead.
        if let Some(PendingEvent { fetch_id, event }) = state.pending_event.get() {
            fire_event_for_fetch(tree, image, state, fetch_id, event);
        }
    }

    // NB: See process_the_url().
    if is_temporary_document_for_fragment_parsing(old_document) {
        tree.owe(
            |main_thread, image| {
                let href =
                    href_or_xlink_href_value(as_element(main_thread, image)).map(|value| value.to_utf16_string());
                process_the_url(main_thread, image, href);
            },
            image,
        );
    }
}

pub(crate) fn attribute_change_steps(
    main_thread: &mut MayRunScript<'_>,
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
        push_shown_image_paint_facts(main_thread, image);
    }
}

// https://svgwg.org/svg2-draft/linking.html#processingURL
fn process_the_url(main_thread: &mut MayRunScript<'_>, image: NodeRef, href: Option<ak::Utf16String>) {
    // AD-HOC: An element in a temporary document for fragment parsing does not fetch anything, so that markup parsed
    //         into such a document, for example by the Sanitizer API, causes no network requests for elements that
    //         are never inserted anywhere. The URL is processed once the element is adopted into another document.
    if is_temporary_document_for_fragment_parsing(image.document()) {
        return;
    }

    let state = ensure_svg_image_state(main_thread, image);
    let url = href.and_then(|href| image.document_object().encoding_parse_url(href.as_units()));
    state.href.replace(url.clone());
    match url {
        Some(url) => fetch_the_document(main_thread, image, state, &url),
        None => abandon_the_current_fetch(main_thread, image, state),
    }
}

fn abandon_the_current_fetch(main_thread: &mut MainThread<'_>, image: NodeRef, state: &ImageElementState) {
    // AD-HOC: Without a URL to fetch, the element has no image request. An earlier request that is still loading must
    //         not fire events or keep delaying the load event, and an image that has already loaded is no longer the
    //         element's image.
    state.current_fetch_id.set(state.current_fetch_id.get() + 1);
    state.request_generation.advance();
    state.load_event_delayer.replace(None);
    state.is_broken.set(false);
    if state.image.resource_request().is_none() {
        return;
    }
    state.image.set_resource_request(image, None);
    image_changed(main_thread, image);
}

/// Tells style, painting and layout that the image `image` shows changed.
fn image_changed(main_thread: &mut MainThread<'_>, image: NodeRef) {
    record_replaced_content_input(main_thread, image);
    push_shown_image_paint_facts(main_thread, image);
    set_needs_layout_update(main_thread, image, LayoutUpdateReason::SVGImageElementFetchTheDocument);
}

// https://svgwg.org/svg2-draft/linking.html#processingURL-fetch
fn fetch_the_document(main_thread: &mut MayRunScript<'_>, image: NodeRef, state: &ImageElementState, url: &Url) {
    // NB: Replacing the delayer releases the one held for the previous request, so the document only waits for the
    //     current request.
    state
        .load_event_delayer
        .replace(Some(DocumentLoadEventDelayer::new(image.document())));
    let resource_request = shared_resource_request_for_url(main_thread, image.document(), url, CORS_SETTING_NO_CORS);
    state.image.set_resource_request(image, Some(resource_request));
    let fetch_id = state.current_fetch_id.get() + 1;
    state.current_fetch_id.set(fetch_id);
    state.request_generation.advance();
    state.is_broken.set(false);
    record_replaced_content_input(main_thread, image);
    fetch_image(main_thread, image, resource_request, fetch_id);
}

/// Runs the steps of `image` for the end of the fetch `fetch_id` of its resource request.
pub(crate) fn fetch_ended(
    main_thread: &mut MainThread<'_>,
    image: NodeRef,
    fetch_id: u64,
    fetch_end: ImageElementFetchEnd,
) {
    let state = svg_image_state(image).expect("an image element that fetched has its state");

    // AD-HOC: A request that finishes after href has changed is no longer the element's image request. Its completion
    //         must not fire events or release the load event delayer of the current request. Shared resource requests
    //         are shared per URL and CORS mode, so each fetch gets its own ID instead of comparing requests.
    if fetch_id != state.current_fetch_id.get() {
        return;
    }

    match fetch_end {
        ImageElementFetchEnd::Loaded => {
            state.image.register_client(image);
            image_changed(main_thread, image);

            // https://w3c.github.io/paint-timing/#sec-modifications-dom
            // When an Element element's associated image request has become completely available, run the algorithm
            // to process an image that finished loading passing in element and its associated image request as
            // inputs.
            process_an_image_that_finished_loading(main_thread, image, state);

            fire_event_for_fetch(main_thread, image, state, fetch_id, FetchEvent::Load);
        }
        ImageElementFetchEnd::Failed => {
            state.is_broken.set(true);
            fire_event_for_fetch(main_thread, image, state, fetch_id, FetchEvent::Error);
        }
        ImageElementFetchEnd::Stopped => drop(state.load_event_delayer.take()),
    }
}

fn process_an_image_that_finished_loading(main_thread: &mut MainThread<'_>, image: NodeRef, state: &ImageElementState) {
    let href = state.href.borrow().clone();
    let href = href.expect("an image element that fetches has an href");
    let url = ak::Utf16String::from_utf8(href.serialize(ExcludeFragment::No));
    (image_hooks::hooks(main_thread).process_an_image_that_finished_loading)(
        image.cell(),
        crate::layout::paint_timing::BoxShowingImage::default(),
        url,
        state.image.image_data(),
    );
}

// NB: Like an img element's, the events are fired from a task, even for a request that has already completed.
fn fire_event_for_fetch(
    main_thread: &mut MainThread<'_>,
    image: NodeRef,
    state: &ImageElementState,
    fetch_id: u64,
    event: FetchEvent,
) {
    let task_id = state.current_event_task_id.get() + 1;
    state.current_event_task_id.set(task_id);
    state.pending_event.set(Some(PendingEvent { fetch_id, event }));
    queue_an_element_task(
        main_thread,
        image,
        TaskSource::DOMManipulation,
        move |main_thread, image| {
            fire_pending_event(main_thread, image, task_id);
        },
    );
}

/// Runs the task `task_id` that fire_event_for_fetch() queued for `image`.
fn fire_pending_event(main_thread: &mut MayRunScript<'_>, image: NodeRef, task_id: u64) {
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
    fire_an_event(main_thread, image, event_type, 0);
}
