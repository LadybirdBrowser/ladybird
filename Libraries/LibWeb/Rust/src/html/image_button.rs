/*
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023-2026, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2023, Bastiaan van der Plaat <bastiaan.v.d.plaat@gmail.com>
 * Copyright (c) 2024-2026, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The image of an input element in the Image Button state,
//! https://html.spec.whatwg.org/multipage/input.html#image-button-state-(type=image)
//!
//! C++ fetches the image, see HTML/HTMLInputElement.cpp.

use core::cell::RefCell;
use core::ffi::c_void;

use libgc_api::Trace;
use liburl_rust::RustUrl;

use super::event_loop::task::{TaskSource, queue_an_element_task};
use super::image::{Dimensions, default_size_of_image, determine_the_dimensions};
use super::image_provider::{ElementImage, SharedResourceRequestRef, shown_image_of};
use super::input_extras::{ensure_input_extras, input_extras};
use super::input_shadow_tree::update_image_button_alt_text_shadow_tree;
use super::input_state::type_state;
use super::presentational_hints::attribute;
use crate::dom::dispatch::{ERROR, LOAD, fire_an_event};
use crate::dom::document::{UpdateLayoutReason, is_temporary_document_for_fragment_parsing};
use crate::dom::document_load_event_delayer::DocumentLoadEventDelayer;
use crate::dom::element::as_element;
use crate::dom::element_core::INPUT_TYPE_STATE_IMAGE_BUTTON;
use crate::dom::entry_node::EntryNode;
use crate::dom::hooks::{self, InputStep};
use crate::dom::layout_invalidation::LayoutTreeUpdateReason;
use crate::dom::layout_invalidation::set_needs_layout_tree_update;
use crate::dom::node_ref::{NodeRef, RawNodeRef};
use crate::stage::MainThread;
use crate::svg::svg_image_element::ImageElementFetchEnd;

unsafe extern "C" {
    /// Returns the HTML::SharedResourceRequest that `input` shows for `url`, a URL::FFI::RustUrl.
    fn web_html_input_element_image_request(input: RawNodeRef, url: *const c_void) -> SharedResourceRequestRef;
    /// Fetches `image_request` if nothing has yet, and calls rust_html_input_image_fetch_ended() once the fetch ends.
    fn web_html_input_element_fetch_image(input: RawNodeRef, image_request: SharedResourceRequestRef);
}

/// The state that an input element keeps once it was in the Image Button state.
#[derive(Default)]
pub(crate) struct ImageButtonState {
    image: ElementImage,
    load_event_delayer: RefCell<Option<DocumentLoadEventDelayer>>,
    /// The value of the src attribute that the element last handled in the Image Button state.
    last_src_value: RefCell<ak::Utf16String>,
}

// SAFETY: Visits the image in place. The other fields hold no cells, as the delayer holds its document weakly.
unsafe impl Trace for ImageButtonState {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        self.image.trace(visitor);
    }
}

fn image_button_state<'a>(input: NodeRef) -> Option<&'a ImageButtonState> {
    input_extras(input).map(|extras| &extras.image_button)
}

/// The C++ HTML::SharedResourceRequest of the image that `input` shows, if it has one.
pub(crate) fn resource_request(input: NodeRef) -> Option<SharedResourceRequestRef> {
    image_button_state(input)?.image.resource_request()
}

pub(crate) fn finalize(input: NodeRef) {
    if let Some(state) = image_button_state(input) {
        state.image.unregister_client(input);
    }
}

pub(crate) fn adopting_steps(main_thread: &mut MainThread<'_>, input: NodeRef, old_document: NodeRef) {
    if let Some(state) = image_button_state(input)
        && state.load_event_delayer.borrow().is_some()
    {
        state
            .load_event_delayer
            .replace(Some(DocumentLoadEventDelayer::new(input.document())));
    }

    // NB: See handle_src_attribute().
    if is_temporary_document_for_fragment_parsing(old_document)
        && let Some(src) = src_attribute(main_thread, input)
    {
        handle_src_attribute(main_thread, input, src);
    }
}

fn src_attribute(main_thread: &MainThread<'_>, input: NodeRef) -> Option<ak::Utf16String> {
    attribute(as_element(main_thread, input), ak::fly_string_raw!("src")).map(|src| src.to_utf16_string())
}

/// Runs the steps for the type attribute of `input` changing to the Image Button state.
pub(crate) fn type_attribute_changed_to_image_button(main_thread: &mut MainThread<'_>, input: NodeRef) {
    // https://html.spec.whatwg.org/multipage/input.html#image-button-state-(type=image):the-input-element-4
    // the input element's type attribute is changed back to the Image Button state, and the src attribute is present,
    // and its value has changed since the last time the type attribute was in the Image Button state
    let Some(src) = src_attribute(main_thread, input) else {
        return;
    };
    let last_src_value = image_button_state(input).map(|state| state.last_src_value.borrow().clone());
    if src != last_src_value.unwrap_or_default() {
        handle_src_attribute(main_thread, input, src);
    }
}

pub(crate) fn src_attribute_changed(main_thread: &mut MainThread<'_>, input: NodeRef) {
    let src = src_attribute(main_thread, input).unwrap_or_default();
    handle_src_attribute(main_thread, input, src);
}

/// Has `input`, whose type attribute state just changed, hear of changes to its image only while it shows the image.
pub(crate) fn update_image_client(input: NodeRef) {
    let Some(state) = image_button_state(input) else {
        return;
    };
    if type_state(input) == INPUT_TYPE_STATE_IMAGE_BUTTON {
        state.image.register_client(input);
    } else {
        state.image.unregister_client(input);
    }
}

/// https://html.spec.whatwg.org/multipage/input.html#attr-input-src
fn handle_src_attribute(main_thread: &mut MainThread<'_>, input: NodeRef, value: ak::Utf16String) {
    if type_state(input) != INPUT_TYPE_STATE_IMAGE_BUTTON {
        return;
    }

    // AD-HOC: An element in a temporary document for fragment parsing does not fetch anything, so that markup parsed
    //         into such a document, for example by the Sanitizer API, causes no network requests for elements that
    //         are never inserted anywhere. The image is fetched once the element is adopted into another document.
    if is_temporary_document_for_fragment_parsing(input.document()) {
        return;
    }

    let state = &ensure_input_extras(main_thread, input).image_button;

    // 1. Let url be the result of encoding-parsing a URL given the src attribute's value, relative to the element's
    //    node document.
    let url = input.document_object().encoding_parse_url(value.as_units());
    state.last_src_value.replace(value);

    // 2. If url is failure, then return.
    let Some(url) = url else {
        return;
    };

    // 3. Let request be a new request whose URL is url, client is the element's node document's relevant settings
    //    object, destination is "image", initiator type is "input", credentials mode is "include", and whose
    //    use-URL-credentials flag is set.
    let url = RustUrl::from_url(&url);
    // SAFETY: The element is live, and the URL lives for the call.
    let image_request = unsafe { web_html_input_element_image_request(input, (&raw const url).cast()) };

    // 4. Fetch request, with processResponseEndOfBody set to the following steps given response response:
    // NB: Fetching the image must delay the load event of the element's node document until the task that is queued by
    //     the networking task source once the resource has been fetched (defined below) has been run.
    state
        .load_event_delayer
        .replace(Some(DocumentLoadEventDelayer::new(input.document())));
    state.image.set_resource_request(input, Some(image_request));
    hooks::input_step(main_thread, input, InputStep::RecordReplacedContentInput, false);
    // SAFETY: The element is live, and keeps its resource request alive.
    unsafe { web_html_input_element_fetch_image(input, image_request) };

    update_image_button_alt_text_shadow_tree(main_thread, input);
}

/// Runs the steps of `input` for the end of the fetch of its image.
/// https://html.spec.whatwg.org/multipage/input.html#attr-input-src
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_input_image_fetch_ended(input: EntryNode<'_>, fetch_end: ImageElementFetchEnd) {
    let (mut main_thread, input) = input.enter();
    let main_thread = &mut main_thread;
    let state = image_button_state(input).expect("an image button that fetched has its state");

    let event = match fetch_end {
        // 1. If the download was successful and the image is available, queue an element task on the user interaction
        //    task source given the input element to fire an event named load at the input element.
        ImageElementFetchEnd::Loaded => {
            state.image.register_client(input);
            LOAD
        }

        // 2. Otherwise, if the fetching process fails without a response from the remote server, or completes but the
        //    image is not a valid or supported image, then queue an element task on the user interaction task source
        //    given the input element to fire an event named error on the input element.
        ImageElementFetchEnd::Failed => ERROR,

        ImageElementFetchEnd::Stopped => {
            state.load_event_delayer.replace(None);
            return;
        }
    };
    hooks::input_step(main_thread, input, InputStep::RecordReplacedContentInput, false);
    queue_an_element_task(
        main_thread,
        input,
        TaskSource::UserInteraction,
        move |main_thread, input| {
            fire_an_event(main_thread, input, event, 0);
        },
    );
    state.load_event_delayer.replace(None);

    // NB: The element renders as blank space while the load is pending, and as its alt text once the load failed.
    update_image_button_alt_text_shadow_tree(main_thread, input);
    set_needs_layout_tree_update(main_thread, input, LayoutTreeUpdateReason::StyleChange);
}

/// https://html.spec.whatwg.org/multipage/input.html#input-img-dimensions
fn dimensions(main_thread: &mut MainThread<'_>, input: NodeRef, reason: UpdateLayoutReason) -> Dimensions {
    // 1. If input's type attribute is not in the Image Button state, then return a width of 0 and a height of 0. (In
    //    that case no image is available.)
    if type_state(input) != INPUT_TYPE_STATE_IMAGE_BUTTON {
        return Dimensions::default();
    }

    // 2. Let naturalDimensions be null.
    let mut natural_dimensions = None;

    // 3. If an image is available, then set naturalDimensions to the result of applying the default sizing algorithm
    //    with that image's natural width, natural height, and natural aspect ratio, if any, using a default object
    //    size of 300 by 150.
    // SAFETY: The input element is live, and the caller holds the token of the main thread.
    if let Some((Some(_), natural_size)) = unsafe { shown_image_of(input.cell()) } {
        natural_dimensions = Some(default_size_of_image(&natural_size));
    }

    // 4. Return the result of determining the dimensions of input given naturalDimensions.
    determine_the_dimensions(main_thread, input, natural_dimensions, reason)
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-width
pub(crate) fn width(main_thread: &mut MainThread<'_>, input: NodeRef) -> u32 {
    // The width and height getter steps are to return the respective component of the result of determining the
    // dimensions of this.
    dimensions(main_thread, input, UpdateLayoutReason::HTMLInputElementWidth).width as u32
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-height
pub(crate) fn height(main_thread: &mut MainThread<'_>, input: NodeRef) -> u32 {
    // The width and height getter steps are to return the respective component of the result of determining the
    // dimensions of this.
    dimensions(main_thread, input, UpdateLayoutReason::HTMLInputElementHeight).height as u32
}
