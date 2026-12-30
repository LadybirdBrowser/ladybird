/*
 * Copyright (c) 2018-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The image requests of img elements: updating the image data, reacting to changes in the environment, and what the
//! IDL attributes of an img element tell of them.
//! https://html.spec.whatwg.org/multipage/images.html#updating-the-image-data
//!
//! An img element keeps the state of these algorithms in its payload, an ImageCore. The fetches and the list of
//! available images are reached through hooks::image_request_step(). Where an algorithm continues later, in a
//! microtask, a task or once a fetch finishes, it names the point to continue at with an ImageContinuation, and the
//! Rust bindings keep what it continues with until they call continue_image().

use crate::dom::dispatch::{ERROR, LOAD, fire_an_event};
use crate::dom::entry_node::EntryNode;
use crate::dom::layout_invalidation::mark_box;
use crate::layout::tree_update_marks::FfiBoxMarks;
use crate::stage::OnMainThread;
use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use std::collections::VecDeque;
use std::rc::Rc;

use ak::Utf16StringUnits;
use libgc_api::{Trace, Visitor};
use liburl_rust::Url;

use crate::css::css_pixels::{CssPixelRect, CssPixelSize, CssPixels};
use crate::css::style::bridge::ElementBoxKind;
use crate::dom::attributes::changed_attribute_value;
use crate::dom::bindings::main_thread_and_node;
use crate::dom::cssom_view::{bounding_client_rect_as_last_laid_out, forced_read, host_of, layout_node, viewport_rect};
use crate::dom::document::{UpdateLayoutReason, is_fully_active, serialized_url, update_layout_if_needed_for_node};
use crate::dom::document_load_event_delayer::DocumentLoadEventDelayer;
use crate::dom::element_objects::{PayloadClass, RustPayload, payload_class};
use crate::dom::hooks;
use crate::dom::hooks::IMAGE_REQUEST_STATE_BROKEN;
use crate::dom::hooks::IMAGE_REQUEST_STATE_COMPLETELY_AVAILABLE;
use crate::dom::hooks::IMAGE_REQUEST_STATE_PARTIALLY_AVAILABLE;
use crate::dom::hooks::IMAGE_REQUEST_STATE_UNAVAILABLE;
use crate::dom::hooks::ImageRequestStep;
use crate::dom::hooks::ImageStep;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeMember;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::BorrowedString;
use crate::dom::strings::units_equal;
use crate::dom::strings::units_slice;
use crate::dom::trace::WrappableMember;
use crate::html::available_images::{AvailableImageKey, AvailableImages};
use crate::html::decoded_image::DecodedImageDataRef;
use crate::html::html_image_element::{
    ensure_document_observer, note_viewport_size, remove_alt_text_shadow_tree, update_alt_text_shadow_tree,
    update_dimension_attribute_source, update_image_document_zoom_if_needed,
};
use crate::html::image_hooks;
use crate::html::image_hooks::{
    IMAGE_CONTINUATION_DELAYS_LOAD_EVENT, IMAGE_CONTINUATION_INITIATOR_IS_IMAGESET,
    IMAGE_CONTINUATION_MAYBE_OMIT_EVENTS, IMAGE_CONTINUATION_RESTART_ANIMATIONS, ImageContinuation,
    ImageContinuationState,
};
use crate::html::image_provider::{
    SharedResourceRequestMember, SharedResourceRequestRef, register_image_client, shared_resource_request_for_url,
    shown_image_of, unregister_image_client,
};
use crate::html::lazy_loading_element::{
    is_lazy, start_intersection_observing_a_lazy_loading_element, stop_intersection_observing_a_lazy_loading_element,
    will_lazy_load_element,
};
use crate::html::microsyntaxes::parse_non_negative_integer_units;
use crate::html::presentational_hints::attribute;
use crate::html::source_set;
use crate::layout::replaced_sizing::{SizeWithAspectRatio, run_default_sizing_algorithm};
use crate::layout::used_values::FfiCssPixelSize;
use crate::painting::host::FfiNaturalSize;
use crate::painting::paint_read::GeometryRead as _;
use crate::painting::paintable_geometry;
use crate::stage::MainThread;
use core::ptr::NonNull;

pub(super) struct ImageCore {
    /// The number of times "update the image data" started for the img element, which tells an instance of it whether
    /// another one started after it.
    update_the_image_data_count: Cell<u64>,
    /// The count of the update of the image data whose task is to fire an error event, or zero.
    update_that_owes_error_event: Cell<u64>,
    /// https://html.spec.whatwg.org/multipage/images.html#last-selected-source
    last_selected_source: RefCell<Option<ak::Utf16String>>,
    /// The current request, or none before the img element has one.
    /// https://html.spec.whatwg.org/multipage/images.html#current-request
    current_request: RefCell<Option<Rc<ImageRequest>>>,
    /// https://html.spec.whatwg.org/multipage/images.html#pending-request
    pending_request: RefCell<Option<Rc<ImageRequest>>>,
    /// The serial of the image request the core made last.
    last_request_serial: Cell<u32>,
    /// The state of the crossorigin attribute, as C++'s HTML::CORSSettingAttribute has it.
    cors_setting: Cell<u8>,
    /// The IMAGE_* flags of the img element.
    flags: Cell<u8>,
    /// The ElementBoxKind last published for the img element, which its box was built with unless it is marked to be
    /// built again.
    pub(super) recorded_box_kind: Cell<u8>,
    /// The map element the img element was found to be associated with, or null, as of the DOM tree version one less
    /// than `associated_map_dom_tree_version`.
    associated_map: NodeMember,
    /// One more than the DOM tree version as of which `associated_map` was found, or 0 where nothing was found.
    associated_map_dom_tree_version: Cell<u64>,
    /// The raw GC::WeakImpl of the decoded image data that the img element registered with as a client, or 0.
    registered_image_data: Cell<usize>,
    /// The cell of the lazy load resumption steps, or null.
    /// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#lazy-load-resumption-steps
    lazy_load_resumption_steps: WrappableMember,
    /// The decode() calls on a deferred lazy image, which wait until its lazy load resumption steps run. Each is a cell
    /// of the Rust bindings.
    decodes_waiting_for_lazy_load: RefCell<VecDeque<NonNull<c_void>>>,
    load_event_delayer: RefCell<Option<DocumentLoadEventDelayer>>,
    /// The C++ DOM::DocumentObserver, or null (see ensure_document_observer()).
    pub(super) document_observer: WrappableMember,
    /// The source element whose width and height attributes the img element maps, or null for the img element itself.
    /// https://html.spec.whatwg.org/multipage/embedded-content.html#concept-img-dimension-attribute-source
    pub(super) dimension_attribute_source: NodeMember,
    /// https://html.spec.whatwg.org/multipage/images.html#last-auto-sizes-width
    pub(super) last_auto_sizes_width: Cell<Option<CssPixels>>,
    /// The Text node of the shadow tree that shows the alternative text of the img element, or null where it has none.
    pub(super) alt_text_node: NodeMember,
    /// The size of the viewport that the img element last selected an image source for.
    pub(super) last_seen_viewport_size: Cell<FfiCssPixelSize>,
    /// Whether the environment changed while the img element had a pending request, which it reacts to after that.
    environment_changed_while_pending: Cell<bool>,
    /// The zoom level of the page that the img element of an image document fits the viewport at, or 0 for any other img
    /// element.
    pub(super) image_document_zoom_level: Cell<f64>,
    /// The HTML::SharedResourceRequest that the next update of the image data presents instead of fetching the image, or
    /// null.
    pub(super) resource_from_navigation_response: SharedResourceRequestMember,
}

// SAFETY: Visits the members in place, and the cells of the requests and the decode() calls that wait by value. The
//         other fields hold no cells, as the delayer holds its document weakly.
unsafe impl Trace for ImageCore {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        for request in [&self.current_request, &self.pending_request] {
            if let Some(request) = &*request.borrow() {
                let shared_resource_request = request.shared_resource_request();
                for cell in [
                    request.image_data().map(DecodedImageDataRef::cell),
                    shared_resource_request.map(SharedResourceRequestRef::cell),
                ]
                .into_iter()
                .flatten()
                {
                    // SAFETY: The img element keeps the cells of its requests alive.
                    unsafe { visitor.visit_foreign_cell(cell) };
                }
            }
        }
        for &waiter in &*self.decodes_waiting_for_lazy_load.borrow() {
            // SAFETY: The img element keeps the decode() calls that wait alive.
            unsafe { visitor.visit_foreign_cell(waiter) };
        }
        self.associated_map.trace(visitor);
        self.lazy_load_resumption_steps.trace(visitor);
        self.document_observer.trace(visitor);
        self.dimension_attribute_source.trace(visitor);
        self.alt_text_node.trace(visitor);
        self.resource_from_navigation_response.trace(visitor);
    }
}

impl RustPayload for ImageCore {
    const NAME: &'static str = "HTMLImageElement";

    fn new() -> Self {
        Self {
            update_the_image_data_count: Cell::new(0),
            update_that_owes_error_event: Cell::new(0),
            last_selected_source: RefCell::new(None),
            current_request: RefCell::new(None),
            pending_request: RefCell::new(None),
            last_request_serial: Cell::new(0),
            cors_setting: Cell::new(CORS_SETTING_NO_CORS),
            flags: Cell::new(0),
            recorded_box_kind: Cell::new(ElementBoxKind::Image as u8),
            associated_map: NodeMember::null(),
            associated_map_dom_tree_version: Cell::new(0),
            registered_image_data: Cell::new(0),
            lazy_load_resumption_steps: WrappableMember::null(),
            decodes_waiting_for_lazy_load: RefCell::new(VecDeque::new()),
            load_event_delayer: RefCell::new(None),
            document_observer: WrappableMember::null(),
            // Each img element has a dimension attribute source, which must initially be the img element itself.
            dimension_attribute_source: NodeMember::null(),
            last_auto_sizes_width: Cell::new(None),
            alt_text_node: NodeMember::null(),
            last_seen_viewport_size: Cell::new(FfiCssPixelSize::default()),
            environment_changed_while_pending: Cell::new(false),
            image_document_zoom_level: Cell::new(0.0),
            resource_from_navigation_response: SharedResourceRequestMember::null(),
        }
    }
}

pub(crate) static PAYLOAD: PayloadClass = payload_class::<ImageCore>();

/// Whether the img element resumed lazy loading once, after which it does not defer a fetch anymore.
const IMAGE_HAS_RESUMED_LAZY_LOADING: u8 = 1 << 0;
/// Whether the img element retires its lazy load continuation, which then must not fetch.
const IMAGE_IS_RETIRING_LAZY_LOAD_CONTINUATION: u8 = 1 << 1;
const IMAGE_UPDATE_QUEUED: u8 = 1 << 2;
/// Whether the img element of an image document shows its image at its natural size instead of fitting the viewport.
pub(super) const IMAGE_SHOWS_AT_NATURAL_SIZE: u8 = 1 << 3;
/// Whether the img element was inserted into the picture element that is its parent.
pub(super) const IMAGE_IS_CHILD_OF_PICTURE: u8 = 1 << 4;

/// The state of the crossorigin attribute that requests no CORS, as C++'s HTML::CORSSettingAttribute::NoCORS has it.
pub(crate) const CORS_SETTING_NO_CORS: u8 = 0;

/// https://html.spec.whatwg.org/multipage/images.html#image-request
pub(super) struct ImageRequest {
    /// Tells the request apart from the other requests of its img element, for what waits for it to change.
    serial: u32,
    /// https://html.spec.whatwg.org/multipage/images.html#img-req-state
    /// An image request's state is initially unavailable. An IMAGE_REQUEST_STATE_*.
    state: Cell<u8>,
    /// https://html.spec.whatwg.org/multipage/images.html#img-req-url
    /// An image request's current URL is initially the empty string.
    current_url: RefCell<ak::Utf16String>,
    /// https://html.spec.whatwg.org/multipage/images.html#img-req-data
    /// The decoded image data, which the img element of the request traces.
    image_data: Cell<Option<DecodedImageDataRef>>,
    /// https://html.spec.whatwg.org/multipage/images.html#current-pixel-density
    /// Each image request has a current pixel density, which must initially be 1.
    current_pixel_density: Cell<f32>,
    /// What fetches the image, which the img element of the request traces.
    shared_resource_request: Cell<Option<SharedResourceRequestRef>>,
    // NB: Set when "abort the image request" is performed on this image request. Since our fetches happen through a
    //     SharedResourceRequest that may be used by others, we don't abort the fetch itself; instead, fetch callbacks
    //     use this flag to discard their work for aborted requests.
    was_aborted: Cell<bool>,
    /// The ids of the callbacks that the request waits for the fetch of its shared resource request with.
    shared_resource_request_callbacks_ids: RefCell<Vec<u64>>,
}

impl ImageRequest {
    fn serial(&self) -> u32 {
        self.serial
    }

    pub(super) fn state(&self) -> u8 {
        self.state.get()
    }

    fn set_state(&self, state: u8) {
        self.state.set(state);
    }

    fn current_pixel_density(&self) -> f32 {
        self.current_pixel_density.get()
    }

    fn set_current_pixel_density(&self, density: f64) {
        self.current_pixel_density.set(density as f32);
    }

    /// https://html.spec.whatwg.org/multipage/images.html#img-available
    fn is_available(&self) -> bool {
        // When an image request's state is either partially available or completely available, the image request is
        // said to be available.
        matches!(
            self.state(),
            IMAGE_REQUEST_STATE_PARTIALLY_AVAILABLE | IMAGE_REQUEST_STATE_COMPLETELY_AVAILABLE
        )
    }

    fn current_url(&self) -> ak::Utf16String {
        self.current_url.borrow().clone()
    }

    fn image_data(&self) -> Option<DecodedImageDataRef> {
        self.image_data.get()
    }

    fn set_image_data(&self, image_data: Option<DecodedImageDataRef>) {
        self.image_data.set(image_data);
    }

    fn shared_resource_request(&self) -> Option<SharedResourceRequestRef> {
        self.shared_resource_request.get()
    }

    pub(super) fn is_fetching(&self) -> bool {
        self.shared_resource_request()
            .is_some_and(SharedResourceRequestRef::is_fetching)
    }

    fn is_available_or_fetching(&self) -> bool {
        self.is_available() || self.is_fetching()
    }

    /// Sets the image data of the request to that of its fetched resource.
    fn set_image_data_from_fetch(&self) {
        let shared_resource_request = self
            .shared_resource_request()
            .expect("a fetched request has its resource");
        self.set_image_data(shared_resource_request.image_data());
    }
}

/// https://html.spec.whatwg.org/multipage/images.html#abort-the-image-request
fn abort_the_image_request(image_request: Option<&ImageRequest>) {
    // 1. If image request is null, then return.
    let Some(image_request) = image_request else {
        return;
    };

    // 2. Forget image request's image data, if any.
    image_request.set_image_data(None);

    // 3. Set image request's preferred density-corrected dimensions to null.
    // NB: Nothing sets the preferred density-corrected dimensions, which stay null.

    // 4. Abort any instance of the fetching algorithm for image request, discarding any pending tasks generated by that
    //    algorithm.
    // AD-HOC: We don't abort the fetch itself, since our SharedResourceRequest may be used by someone else. Instead,
    //         mark the image request as aborted so that its fetch callbacks discard their work.
    image_request.was_aborted.set(true);
}

impl ImageCore {
    #[inline(always)]
    pub(super) fn has(&self, flag: u8) -> bool {
        self.flags.get() & flag != 0
    }

    #[inline(always)]
    pub(super) fn set(&self, flag: u8, value: bool) {
        let flags = self.flags.get();
        self.flags.set(if value { flags | flag } else { flags & !flag });
    }

    fn clear_load_event_delayer(&self) {
        self.load_event_delayer.replace(None);
    }

    fn last_selected_source_is(&self, source: &ak::Utf16String) -> bool {
        self.last_selected_source.borrow().as_ref() == Some(source)
    }

    /// A new image request, with the current URL and the current pixel density it has initially.
    fn new_request(&self) -> Rc<ImageRequest> {
        let serial = self.last_request_serial.get().wrapping_add(1).max(1);
        self.last_request_serial.set(serial);
        Rc::new(ImageRequest {
            serial,
            state: Cell::new(IMAGE_REQUEST_STATE_UNAVAILABLE),
            current_url: RefCell::new(ak::Utf16String::default()),
            image_data: Cell::new(None),
            current_pixel_density: Cell::new(1.0),
            shared_resource_request: Cell::new(None),
            was_aborted: Cell::new(false),
            shared_resource_request_callbacks_ids: RefCell::new(Vec::new()),
        })
    }

    /// The current request, which an img element has from its start.
    fn current_request(&self) -> Rc<ImageRequest> {
        if let Some(request) = self.current_request_if_made() {
            return request;
        }
        let request = self.new_request();
        self.current_request.replace(Some(Rc::clone(&request)));
        request
    }

    /// The current request, or none where it is still the one that an img element has from its start.
    pub(super) fn current_request_if_made(&self) -> Option<Rc<ImageRequest>> {
        self.current_request.borrow().clone()
    }

    pub(super) fn pending_request(&self) -> Option<Rc<ImageRequest>> {
        self.pending_request.borrow().clone()
    }

    pub(super) fn current_request_is_available(&self) -> bool {
        self.current_request_if_made()
            .is_some_and(|request| request.is_available())
    }

    fn current_request_state(&self) -> u8 {
        self.current_request_if_made()
            .map_or(IMAGE_REQUEST_STATE_UNAVAILABLE, |request| request.state())
    }

    fn current_src(&self) -> ak::Utf16String {
        self.current_request_if_made()
            .map_or_else(ak::Utf16String::default, |request| request.current_url())
    }

    /// The current or pending request with the serial, if one of them has it.
    fn request_with_serial(&self, serial: u32) -> Option<Rc<ImageRequest>> {
        if serial == 0 {
            return None;
        }
        let current = self.current_request();
        if current.serial() == serial {
            return Some(current);
        }
        self.pending_request().filter(|pending| pending.serial() == serial)
    }
}

/// An img element and its core, as the algorithms here act on them.
#[derive(Clone, Copy)]
struct Image<'a> {
    img: NodeRef,
    core: &'a ImageCore,
}

impl Image<'_> {
    #[inline(always)]
    fn step(self, main_thread: &mut MainThread<'_>, step: ImageRequestStep) -> usize {
        hooks::image_request_step(main_thread, self.img, step, None, None)
    }

    fn is_fully_active(self) -> bool {
        is_fully_active(self.img.document())
    }

    fn current_request(self) -> Rc<ImageRequest> {
        self.core.current_request()
    }

    fn pending_request(self) -> Option<Rc<ImageRequest>> {
        self.core.pending_request()
    }

    /// Gives `request` the shared resource request for `url`, for the node document and the crossorigin attribute state
    /// of the img element.
    fn share_resource_request(self, main_thread: &mut MainThread<'_>, request: &ImageRequest, url: &Url) {
        let shared_resource_request =
            shared_resource_request_for_url(self.img.document(), url, self.core.cors_setting.get());
        self.set_shared_resource_request(main_thread, request, shared_resource_request);
    }

    fn set_shared_resource_request(
        self,
        main_thread: &mut MainThread<'_>,
        request: &ImageRequest,
        shared_resource_request: SharedResourceRequestRef,
    ) {
        if request.shared_resource_request() != Some(shared_resource_request) {
            self.stop_waiting_for_fetch(main_thread, request);
        }
        request.shared_resource_request.set(Some(shared_resource_request));
    }

    /// Stops waiting for the fetch of the shared resource request of `request`, which then no longer delays the load
    /// event for it.
    fn stop_waiting_for_fetch(self, main_thread: &mut MainThread<'_>, request: &ImageRequest) {
        let ids = core::mem::take(&mut *request.shared_resource_request_callbacks_ids.borrow_mut());
        let Some(shared_resource_request) = request.shared_resource_request() else {
            return;
        };
        for id in ids {
            (image_hooks::hooks(main_thread).remove_fetch_callbacks)(shared_resource_request, id);
        }
    }

    /// Aborts the image request for the current request and the pending request.
    fn abort_current_and_pending_requests(self) {
        self.unregister_with_decoded_image_data();
        abort_the_image_request(Some(&self.current_request()));
        abort_the_image_request(self.pending_request().as_deref());
    }

    /// NB: Aborting the image requests aborts their fetches, so nothing that the img element is fetching delays the load
    ///     event of its node document anymore. Our fetches are shared and keep going, so stop waiting for them here.
    fn stop_delaying_the_load_event_for_aborted_requests(self, main_thread: &mut MainThread<'_>) {
        self.stop_waiting_for_fetch(main_thread, &self.current_request());
        if let Some(pending_request) = self.pending_request() {
            self.stop_waiting_for_fetch(main_thread, &pending_request);
        }
        self.core.clear_load_event_delayer();
    }

    /// Makes `request` the current request.
    fn set_current_request(self, main_thread: &mut MainThread<'_>, request: Rc<ImageRequest>) {
        self.unregister_with_decoded_image_data();
        self.core.current_request.replace(Some(request));
        self.register_with_decoded_image_data();
        retire_lazy_load_continuation(main_thread, self);
        self.step(main_thread, ImageRequestStep::RecordReplacedContentInput);
    }

    /// Tells style, the layout, the rendering, the alternative text and the zoom of the img element that its image data
    /// changed.
    fn image_data_changed(self, main_thread: &mut MainThread<'_>) {
        self.step(main_thread, ImageRequestStep::RecordReplacedContentInput);
        update_alt_text_shadow_tree(main_thread, self.img);
        update_image_document_zoom_if_needed(main_thread, self.img);
        self.step(main_thread, ImageRequestStep::PushPaintFacts);
        // What the new data changes of the image's box, the render state finds as it applies the mark: the data may arrive
        // in a task beside a frame in flight, which holds the boxes.
        let marks = FfiBoxMarks {
            image_data_changed: true,
            ..Default::default()
        };
        mark_box(main_thread, self.img, marks);
    }

    // NB: A decode() call on a deferred lazy image waits for its lazy load resumption steps. If those resume the fetch,
    //     the call waits for the fetch to finish. If a newer update of the image data superseded them, or the current
    //     request was replaced or became broken, the call rejects.
    fn settle_decodes_waiting_for_lazy_load(self, main_thread: &mut MainThread<'_>, resumed: bool) {
        loop {
            let waiter = self.core.decodes_waiting_for_lazy_load.borrow_mut().pop_front();
            let Some(waiter) = waiter else {
                return;
            };
            // SAFETY: The core kept the waiter alive until now, and the stack does from here on.
            unsafe { (image_hooks::hooks(main_thread).settle_decode)(waiter, resumed) };
        }
    }

    /// Registers the img element as a client of the image data of its current request.
    fn register_with_decoded_image_data(self) {
        let image_data = current_image_data(self.img).0;
        // SAFETY: The element is live, and unregisters before it dies.
        unsafe { register_image_client(self.img, &self.core.registered_image_data, image_data) };
    }

    fn unregister_with_decoded_image_data(self) {
        unregister_image_client(self.img, &self.core.registered_image_data);
    }

    /// Tells paint timing that `request` became completely available.
    fn process_an_image_that_finished_loading(self, main_thread: &mut MainThread<'_>, request: &ImageRequest) {
        (image_hooks::hooks(main_thread).process_an_image_that_finished_loading)(
            self.img.cell(),
            request.current_url(),
            request.image_data(),
        );
    }

    /// Tells paint timing that `request` became completely available and fires an event named load at the img element.
    fn fire_load_event(self, main_thread: &mut MainThread<'_>, request: &ImageRequest) {
        self.process_an_image_that_finished_loading(main_thread, request);
        fire_an_event(main_thread, self.img, LOAD, 0);
    }

    /// The key of the image of `url` fetched with the crossorigin attribute state `mode` in the list of available images
    /// of a document whose origin is that of `document`.
    fn available_image_key(
        self,
        main_thread: &mut MainThread<'_>,
        url: ak::Utf16String,
        mode: u8,
        document: NodeRef,
    ) -> AvailableImageKey {
        let origin = (mode != CORS_SETTING_NO_CORS).then(|| {
            let raw = hooks::image_request_step(
                main_thread,
                self.img,
                ImageRequestStep::OriginOfDocument,
                None,
                Some(document),
            );
            // SAFETY: The step passes a reference to the string to the caller.
            unsafe { ak::Utf16String::from_raw_owned(raw) }
        });
        AvailableImageKey { url, mode, origin }
    }

    /// Runs `f` with the list of available images of `document`.
    fn with_available_images<R>(
        self,
        main_thread: &mut MainThread<'_>,
        document: NodeRef,
        f: impl FnOnce(&mut AvailableImages) -> R,
    ) -> R {
        let images = hooks::image_request_step(
            main_thread,
            self.img,
            ImageRequestStep::AvailableImagesOfDocument,
            None,
            Some(document),
        ) as *mut AvailableImages;
        // SAFETY: A live document owns its list of available images, which no step that `f` takes destroys, and which
        //         nothing else borrows while it runs: `f` only calls the methods of the list, which call no other code.
        f(unsafe { &mut *images })
    }

    fn prune_image_resource_caches(self, main_thread: &mut MainThread<'_>, document: NodeRef) {
        hooks::image_request_step(
            main_thread,
            self.img,
            ImageRequestStep::PruneImageResourceCaches,
            None,
            Some(document),
        );
    }

    /// https://html.spec.whatwg.org/multipage/rendering.html#restart-the-animation
    fn restart_the_animation(self, main_thread: &mut MainThread<'_>) {
        let Some(image_data) = current_image_data(self.img).0 else {
            return;
        };
        (image_hooks::hooks(main_thread).restart_the_animation)(image_data);
    }

    fn fire_error_event(self, main_thread: &mut MainThread<'_>) {
        fire_an_event(main_thread, self.img, ERROR, 0);
    }

    fn queue(self, main_thread: &mut MainThread<'_>, continuation: ImageContinuation, state: ImageContinuationState) {
        (image_hooks::hooks(main_thread).queue_continuation)(self.img.cell(), continuation, state);
    }

    /// Queues `continuation`, which adds callbacks for the fetch of the request with the serial of `state`, and has
    /// that request, if the img element still has it, wait for the fetch with them.
    fn queue_waiting_for_fetch(
        self,
        main_thread: &mut MainThread<'_>,
        continuation: ImageContinuation,
        state: ImageContinuationState,
    ) {
        let serial = state.image_request;
        let id = (image_hooks::hooks(main_thread).queue_continuation)(self.img.cell(), continuation, state);
        if id != 0
            && let Some(image_request) = self.core.request_with_serial(serial)
        {
            image_request
                .shared_resource_request_callbacks_ids
                .borrow_mut()
                .push(id);
        }
    }
}

fn element_has_attribute(main_thread: &MainThread<'_>, img: NodeRef, name: usize) -> bool {
    attribute(
        img.read(main_thread)
            .as_element()
            .expect("an img element is an element"),
        name,
    )
    .is_some()
}

fn element_attribute(main_thread: &MainThread<'_>, img: NodeRef, name: usize) -> Option<ak::Utf16String> {
    attribute(
        img.read(main_thread)
            .as_element()
            .expect("an img element is an element"),
        name,
    )
    .map(|value| value.to_utf16_string())
}

/// https://html.spec.whatwg.org/multipage/images.html#use-srcset-or-picture
fn uses_srcset_or_picture(main_thread: &MainThread<'_>, img: NodeRef) -> bool {
    // An img element is said to use srcset or picture if it has a srcset attribute specified or if it has a parent that
    // is a picture element.
    element_has_attribute(main_thread, img, ak::fly_string_raw!("srcset"))
        || img
            .parent()
            .is_some_and(|parent| parent.class_id() == NodeClassId::HTMLPictureElement)
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#lazy-loading-attributes
fn loading_attribute_is_eager(main_thread: &MainThread<'_>, img: NodeRef) -> bool {
    let element = img
        .read(main_thread)
        .as_element()
        .expect("an img element is an element");
    !is_lazy(attribute(element, ak::fly_string_raw!("loading")).map(|value| value.units()))
}

/// https://html.spec.whatwg.org/multipage/images.html#select-an-image-source
fn select_an_image_source(main_thread: &mut MainThread<'_>, img: NodeRef) -> Option<(ak::Utf16String, f64)> {
    let device_pixel_ratio = hooks::image_step(main_thread, img, ImageStep::DevicePixelRatio, 0, None);
    source_set::select_an_image_source(main_thread, img, device_pixel_ratio)
}

/// https://html.spec.whatwg.org/multipage/images.html#update-the-image-data
fn update_the_image_data(main_thread: &mut MainThread<'_>, image: Image<'_>, flags: u8) {
    let update_the_image_data_count = image.core.update_the_image_data_count.get() + 1;
    image.core.update_the_image_data_count.set(update_the_image_data_count);
    image.core.set(IMAGE_UPDATE_QUEUED, false);

    // 1. If element's node document is not fully active, then:
    if !image.is_fully_active() {
        // 1. Continue running this algorithm in parallel.
        // 2. Wait until element's node document is fully active.
        // 3. If another instance of this algorithm for element was started after this instance (even if it aborted and
        //    is no longer running), then return.
        // 4. Queue a microtask to continue this algorithm.
        image.queue(
            main_thread,
            ImageContinuation::UpdateTheImageDataWhenFullyActive,
            ImageContinuationState::new(update_the_image_data_count, flags),
        );
        return;
    }

    update_the_image_data_once_fully_active(main_thread, image, flags, update_the_image_data_count);
}

/// https://html.spec.whatwg.org/multipage/images.html#update-the-image-data
fn update_the_image_data_once_fully_active(
    main_thread: &mut MainThread<'_>,
    image: Image<'_>,
    flags: u8,
    update_the_image_data_count: u64,
) {
    // 1. If element's node document is not fully active, then:
    // FIXME: This step and its substeps are implemented by update_the_image_data(). By the time that we reach here,
    //        the document should be fully active. However, it is possible that the node document is swapped out
    //        again during the queue of the microtask to run this algorithm.
    if !image.is_fully_active() {
        eprintln!("FIXME: Node document is not fully active running 'update the image data'");
        return;
    }

    // 2. Update the source set for element.
    // NB: Selecting an image source updates the source set, so only what outlives the source set is updated here: the
    //     dimension attribute source, and the last auto-sizes width, as the image may not be rendered by then.
    update_dimension_attribute_source(main_thread, image.img);
    source_set::sizes_attribute_auto_width(main_thread, Some(image.img));

    // 3. FIXME: If the user agent cannot support images, or its support for images has been disabled, then abort the
    //           image request for the current request and the pending request, set element's last selected source to
    //           null, set the current request's state to unavailable, set the current request's current pixel density
    //           to 1, set the pending request to null, and return.

    // 4. Let previousURL be the current request's current URL.
    let previous_url = image.current_request().current_url();

    // 5. Let selected source be null and selected pixel density be undefined.
    let mut selected_source = None;

    // 6. If element does not use srcset or picture and it has a src attribute specified whose value is not the empty
    //    string, then set selected source to the value of element's src attribute and set selected pixel density to
    //    1.0.
    let uses_srcset_or_picture = uses_srcset_or_picture(main_thread, image.img);
    if !uses_srcset_or_picture
        && let Some(src) = element_attribute(main_thread, image.img, ak::fly_string_raw!("src"))
        && !src.is_empty()
    {
        selected_source = Some(src);
    }

    // INTEROP: When the element has no source, its image stops being available right away, rather than only when the
    //          microtask below breaks the current request. So, for example, a canvas does not draw the old image in
    //          the meantime.
    if selected_source.is_none() && !uses_srcset_or_picture {
        let current_request = image.current_request();
        if current_request.state() == IMAGE_REQUEST_STATE_COMPLETELY_AVAILABLE {
            current_request.set_state(IMAGE_REQUEST_STATE_UNAVAILABLE);
        }
    }

    // 7. If selected source is not null:
    if let Some(selected_source) = &selected_source {
        // 1. Set element's last selected source to selected source.
        image.core.last_selected_source.replace(Some(selected_source.clone()));

        // 2. Let urlString be the result of encoding-parsing-and-serializing a URL given selected source, relative to
        //    element's node document.
        // 3. If urlString is failure, then abort this inner set of steps.
        if let Some(url) = image
            .img
            .document_object()
            .encoding_parse_url(selected_source.as_units())
        {
            let url_string = serialized_url(&url);
            // 4. Let key be a tuple consisting of urlString, element's crossorigin attribute's mode, and, if that mode
            //    is not No CORS, element's node document's origin.
            // 5. If the list of available images contains an entry for key:
            //    1. Set the ignore higher-layer caching flag for that entry.
            //    2. Abort the image request for the current request and the pending request.
            //    3. Set the pending request to null.
            //    4. Set the current request to a new image request whose image data is that of the entry, whose state
            //       is completely available, and whose current pixel density is selected pixel density.
            //    5. Prepare the current request for presentation given element.
            // AD-HOC: Invalidate synchronously here. The image data is already available, so a paint taken before
            //         the task below runs must still reflect it (otherwise, reftest screenshots can capture the old
            //         image).
            if use_available_image(main_thread, image, LoadEventDelay::Keep, &url, &url_string, 1.0) {
                image.core.update_that_owes_error_event.set(0);
                // 6. Queue an element task on the DOM manipulation task source given element and the following steps:
                let mut state = ImageContinuationState::new(update_the_image_data_count, flags);
                state.url = url_string;
                state.previous_url = previous_url;
                image.queue(main_thread, ImageContinuation::AvailableImageTask, state);

                // 7. Abort the update the image data algorithm.
                return;
            }
        }
    }

    // 8. Queue a microtask to perform the rest of this algorithm, allowing the task that invoked this algorithm to
    //    continue.
    let mut state = ImageContinuationState::new(update_the_image_data_count, flags);
    state.previous_url = previous_url;
    image.core.set(IMAGE_UPDATE_QUEUED, true);
    image.queue(main_thread, ImageContinuation::RestOfUpdateTheImageData, state);
}

/// The steps of the task that step 7.5.6 of "update the image data" queues, which also finish presenting an image
/// that the rest of the algorithm finds in the list of available images.
/// https://html.spec.whatwg.org/multipage/images.html#update-the-image-data
fn available_image_task(main_thread: &mut MainThread<'_>, image: Image<'_>, state: &ImageContinuationState) {
    // AD-HOC: If another instance of this algorithm was started after this one, let that newer instance fire the load
    //         event instead of firing one per instance. The spec only has this guard in the microtask continuation
    //         below (step 9: "Only the last instance takes effect, to avoid multiple requests when, for example, the
    //         src, srcset, and crossorigin attributes are all set in succession."), but relevant mutations (e.g.
    //         setting src and then inserting into a picture) can also invoke this algorithm several times in the same
    //         script block, and the major engines coalesce those updates into a single load event.
    if state.update_the_image_data_count != image.core.update_the_image_data_count.get() {
        return;
    }

    // AD-HOC: Bail out if the document became inactive (e.g. iframe removed or navigated) between when this task was
    //         queued and when it runs.
    if !image.is_fully_active() {
        image.core.clear_load_event_delayer();
        return;
    }

    // 1. If restart animation is set, then restart the animation.
    if state.has(IMAGE_CONTINUATION_RESTART_ANIMATIONS) {
        image.restart_the_animation(main_thread);
    }

    // 2. Set the current request's current URL to urlString.
    let url_string = &state.url;
    let current_request = image.current_request();
    current_request.current_url.replace(url_string.clone());

    // 3. If maybe omit events is not set or previousURL is not equal to urlString, then fire an event named load at
    //    element.
    if !state.has(IMAGE_CONTINUATION_MAYBE_OMIT_EVENTS) || state.previous_url != *url_string {
        image.fire_load_event(main_thread, &current_request);
    }
}

/// Steps 9 and on of "update the image data", which run in a microtask.
/// https://html.spec.whatwg.org/multipage/images.html#update-the-image-data
fn rest_of_update_the_image_data(main_thread: &mut MainThread<'_>, image: Image<'_>, state: &ImageContinuationState) {
    // 9. If another instance of this algorithm for element was started after this instance (even if it aborted and is
    //    no longer running), then return.
    if state.update_the_image_data_count != image.core.update_the_image_data_count.get() {
        return;
    }

    image.core.set(IMAGE_UPDATE_QUEUED, false);

    // AD-HOC: Bail out if the document became inactive (e.g. iframe removed or navigated) between when this microtask
    //         was queued and when it runs.
    if !image.is_fully_active() {
        image.core.clear_load_event_delayer();
        return;
    }

    let previous_url = &state.previous_url;

    // 10. Let selected be the result of selecting an image source given element.
    let selected = select_an_image_source(main_thread, image.img);

    // 11. If selected is null:
    let Some((selected_source, pixel_density)) = selected else {
        // 1. Set element's last selected source to null, set the current request's state to broken, set the current
        //    request's current pixel density to 1, abort the image request for the current request and the pending
        //    request, and set the pending request to null.
        image.core.last_selected_source.replace(None);
        let current_request = image.current_request();
        current_request.set_state(IMAGE_REQUEST_STATE_BROKEN);
        current_request.set_current_pixel_density(1.0);
        image.abort_current_and_pending_requests();
        image.stop_delaying_the_load_event_for_aborted_requests(main_thread);
        image.core.pending_request.replace(None);
        retire_lazy_load_continuation(main_thread, image);

        // AD-HOC: The element may have been rendering as blank space while a load was pending; now that the current
        //         request is broken it renders its alt text instead.
        image.image_data_changed(main_thread);

        if element_has_attribute(main_thread, image.img, ak::fly_string_raw!("src"))
            || uses_srcset_or_picture(main_thread, image.img)
        {
            image
                .core
                .update_that_owes_error_event
                .set(state.update_the_image_data_count);
        }

        // 2. Queue an element task on the DOM manipulation task source given element and the following steps:
        image.queue(
            main_thread,
            ImageContinuation::NoSelectedSourceTask,
            ImageContinuationState::new(state.update_the_image_data_count, state.flags),
        );

        // 3. Return.
        return;
    };

    // 12. Set selected source to selected[0] and selected pixel density to selected[1].

    // 13. Set element's last selected source to selected source.
    image.core.last_selected_source.replace(Some(selected_source.clone()));

    // 14. Let urlString be the result of encoding-parsing-and-serializing a URL given selected source, relative to
    //     element's node document.
    // 15. If urlString is failure:
    let Some(url) = image
        .img
        .document_object()
        .encoding_parse_url(selected_source.as_units())
    else {
        // 1. Abort the image request for the current request and the pending request.
        image.abort_current_and_pending_requests();
        image.stop_delaying_the_load_event_for_aborted_requests(main_thread);

        // 2. Set the current request's state to broken and set the current request's current pixel density to
        //    selected pixel density.
        let current_request = image.current_request();
        current_request.set_state(IMAGE_REQUEST_STATE_BROKEN);
        current_request.set_current_pixel_density(pixel_density);

        // 3. Set the pending request to null.
        image.core.pending_request.replace(None);
        retire_lazy_load_continuation(main_thread, image);

        // AD-HOC: The element may have been rendering as blank space while a load was pending; now that the current
        //         request is broken it renders its alt text instead.
        image.image_data_changed(main_thread);

        // 4. Queue an element task on the DOM manipulation task source given element and the following steps:
        let mut task_state = ImageContinuationState::new(state.update_the_image_data_count, state.flags);
        task_state.previous_url = previous_url.clone();
        task_state.selected_source = selected_source;
        image
            .core
            .update_that_owes_error_event
            .set(state.update_the_image_data_count);
        image.queue(main_thread, ImageContinuation::InvalidSelectedSourceTask, task_state);

        // 5. Return.
        return;
    };
    let url_string = serialized_url(&url);
    image.core.update_that_owes_error_event.set(0);

    // INTEROP: The cache shortcut in step 7 cannot handle responsive images because their source is not selected until
    //          step 10. Reuse an already decoded selected source here so that replacing an img element does not make
    //          the image disappear while the higher-layer cache processes the same resource again.
    if use_available_image(
        main_thread,
        image,
        LoadEventDelay::Stop,
        &url,
        &url_string,
        pixel_density,
    ) {
        let mut task_state = ImageContinuationState::new(state.update_the_image_data_count, state.flags);
        task_state.url = url_string;
        task_state.previous_url = previous_url.clone();
        image.queue(main_thread, ImageContinuation::AvailableImageTask, task_state);
        return;
    }

    // 16. If the pending request is not null and urlString is the same as the pending request's current URL, then set
    //     the pending request's current pixel density to selected pixel density and return.
    if let Some(pending_request) = image.pending_request()
        && url_string == pending_request.current_url()
    {
        pending_request.set_current_pixel_density(pixel_density);
        // NB: Retire the superseded lazy continuation and recreate it below for this update.
        if !invoke_lazy_load_resumption_steps(main_thread, image) {
            return;
        }
    }

    // 17. If urlString is the same as the current request's current URL and the current request's state is partially
    //     available:
    let current_request = image.current_request();
    if url_string == current_request.current_url() && current_request.state() == IMAGE_REQUEST_STATE_PARTIALLY_AVAILABLE
    {
        // 1. Abort the image request for the pending request.
        abort_the_image_request(image.pending_request().as_deref());

        // 2. Set the pending request to null.
        image.core.pending_request.replace(None);

        // 3. Set the current request's current pixel density to selected pixel density.
        current_request.set_current_pixel_density(pixel_density);

        // 4. Update element's presentation appropriately.
        image.image_data_changed(main_thread);

        // 5. If restart animation is set, then queue an element task on the DOM manipulation task source given element
        //    to restart the animation.
        if state.has(IMAGE_CONTINUATION_RESTART_ANIMATIONS) {
            image.queue(
                main_thread,
                ImageContinuation::RestartTheAnimationTask,
                ImageContinuationState::new(state.update_the_image_data_count, 0),
            );
        }

        // 6. Return.
        return;
    }

    // 18. Abort the image request for the pending request and set the pending request to null.
    abort_the_image_request(image.pending_request().as_deref());
    image.core.pending_request.replace(None);

    // AD-HOC: At this point we start deviating from the spec in order to allow sharing ImageRequest between multiple
    //         image elements (as well as CSS background-images, etc.)

    // 19. Let image request be a new image request whose current URL is urlString and whose current pixel density is
    //     selected pixel density.
    let image_request = image.core.new_request();
    let resource_from_navigation_response = image.core.resource_from_navigation_response.get();
    image_request.current_url.replace(url_string.clone());
    if let Some(resource) = resource_from_navigation_response {
        image.core.resource_from_navigation_response.clear();
        image.set_shared_resource_request(main_thread, &image_request, resource);
    } else {
        image.share_resource_request(main_thread, &image_request, &url);
    }
    image_request.set_current_pixel_density(pixel_density);

    // 20. If the current request's state is unavailable or broken, then set the current request to image request.
    //     Otherwise, set the pending request to image request.
    let current_state = current_request.state();
    if current_state == IMAGE_REQUEST_STATE_UNAVAILABLE || current_state == IMAGE_REQUEST_STATE_BROKEN {
        image.set_current_request(main_thread, Rc::clone(&image_request));
    } else {
        image.core.pending_request.replace(Some(Rc::clone(&image_request)));
    }

    // NB: A valid selected source is expected to produce image data, so it renders as blank while loading instead of
    //     continuing to expose fallback text from a previous broken request.
    remove_alt_text_shadow_tree(main_thread, image.img);

    // 27. Let delay load event be true if the img's lazy loading attribute is in the Eager state, or if scripting is
    //     disabled for the img, and false otherwise.
    let delay_load_event = loading_attribute_is_eager(main_thread, image.img);

    // When delay load event is true, fetching the image must delay the load event of element's node document until the
    // task that is queued by the networking task source once the resource has been fetched (defined below) has been
    // run.
    if delay_load_event {
        image
            .core
            .load_event_delayer
            .replace(Some(DocumentLoadEventDelayer::new(image.img.document())));
    }

    let mut fetch_state = ImageContinuationState::new(
        state.update_the_image_data_count,
        state.flags
            | if delay_load_event {
                IMAGE_CONTINUATION_DELAYS_LOAD_EVENT
            } else {
                0
            },
    );
    fetch_state.image_request = image_request.serial();
    fetch_state.shared_resource_request = image_request.shared_resource_request();
    fetch_state.document = Some(image.img.document());
    fetch_state.url = url_string;
    fetch_state.previous_url = previous_url.clone();
    fetch_state.selected_source = selected_source;
    fetch_state.cors_setting = image.core.cors_setting.get();

    // AD-HOC: If the image request is already available or fetching, no need to start another fetch.
    if image_request.is_available_or_fetching() {
        image.queue_waiting_for_fetch(main_thread, ImageContinuation::AwaitTheFetch, fetch_state);
        return;
    }

    // 21. Let request be the result of creating a potential-CORS request given urlString, "image", and the current
    //     state of element's crossorigin content attribute.
    // 22. Set request's client to element's node document's relevant settings object.
    // 23. Set request's initiator type to "img".
    // 24. If element uses srcset or picture, set request's initiator to "imageset".
    // 25. Set request's referrer policy to the current state of element's referrerpolicy attribute.
    // 26. Set request's priority to the current state of element's fetchpriority attribute.
    // NB: C++ creates the request as it fetches the image, or as it defers fetching it.
    if uses_srcset_or_picture(main_thread, image.img) {
        fetch_state.flags |= IMAGE_CONTINUATION_INITIATOR_IS_IMAGESET;
    }

    // 28. If the will lazy load element steps given the img return true, then:
    // INTEROP: Like Blink and WebKit, only defer until the image first resumes lazy loading. Subsequent source changes
    //          must not wait for another intersection observation.
    if !image.core.has(IMAGE_HAS_RESUMED_LAZY_LOADING) && will_lazy_load_element(main_thread, image.img) {
        // 1. Set the img's lazy load resumption steps to the rest of this algorithm starting with the step labeled
        //    fetch the image.
        // NB: The image waits for the fetch only once it resumes. The shared resource request may stay unfetched, and
        //     callbacks added to it before then would keep the image alive for as long as its document lives.
        fetch_state.flags &= !IMAGE_CONTINUATION_DELAYS_LOAD_EVENT;
        image.queue(main_thread, ImageContinuation::DeferFetchingTheImage, fetch_state);

        // 2. Start intersection-observing a lazy loading element for element.
        start_intersection_observing_a_lazy_loading_element(main_thread, image.img);

        // 3. Return.
        return;
    }

    image.queue_waiting_for_fetch(main_thread, ImageContinuation::FetchTheImage, fetch_state);
}

/// Step 28.1 of "update the image data". Returns whether the Rust bindings must fetch the image.
fn lazy_load_resumption(main_thread: &mut MainThread<'_>, image: Image<'_>, state: &ImageContinuationState) -> bool {
    // NB: The image may have been adopted since the document started observing it.
    let observing_document = state
        .document
        .expect("the lazy load resumption steps have their document");
    stop_intersection_observing_a_lazy_loading_element(main_thread, observing_document, image.img);

    let resumes = !image.core.has(IMAGE_IS_RETIRING_LAZY_LOAD_CONTINUATION)
        && state.update_the_image_data_count == image.core.update_the_image_data_count.get();
    if resumes {
        image.core.set(IMAGE_HAS_RESUMED_LAZY_LOADING, true);
        // NB: The request's client is the observing document's settings object, so its fetch result belongs to that
        //     document even if the image was adopted into another one since.
        image.queue_waiting_for_fetch(main_thread, ImageContinuation::AwaitTheFetch, state.clone());
    }
    resumes
}

/// Returns whether `image` had lazy load resumption steps. Can run script.
fn invoke_lazy_load_resumption_steps(main_thread: &mut MainThread<'_>, image: Image<'_>) -> bool {
    let Some(resumption_steps) = image.core.lazy_load_resumption_steps.get() else {
        return false;
    };
    image.core.lazy_load_resumption_steps.clear();
    // SAFETY: The core kept the steps alive until now, and the stack does from here on.
    let resumed = unsafe { (image_hooks::hooks(main_thread).invoke_lazy_load_resumption_steps)(resumption_steps) };
    image.settle_decodes_waiting_for_lazy_load(main_thread, resumed);
    true
}

pub(super) fn has_lazy_load_resumption_steps(img: NodeRef) -> bool {
    image_core(&img).lazy_load_resumption_steps.get().is_some()
}

/// Can run script.
pub(super) fn resume_lazy_loading(main_thread: &mut MainThread<'_>, img: NodeRef) {
    invoke_lazy_load_resumption_steps(main_thread, image_of(img));
}

/// NB: Called when the current request is replaced or becomes broken. A continuation deferred by an earlier update of
///     the image data no longer applies, so run it now: being superseded, it stops intersection-observing the element
///     and rejects the decode() calls waiting for it, instead of making decode() calls on the new request wait for it.
fn retire_lazy_load_continuation(main_thread: &mut MainThread<'_>, image: Image<'_>) {
    // NB: Promoting the pending request does not start a newer update of the image data, so the continuation cannot
    //     tell from the update count alone that it must not fetch.
    let was_retiring = image.core.has(IMAGE_IS_RETIRING_LAZY_LOAD_CONTINUATION);
    image.core.set(IMAGE_IS_RETIRING_LAZY_LOAD_CONTINUATION, true);
    invoke_lazy_load_resumption_steps(main_thread, image);
    image.core.set(IMAGE_IS_RETIRING_LAZY_LOAD_CONTINUATION, was_retiring);
    image.settle_decodes_waiting_for_lazy_load(main_thread, false);
}

/// The steps of the task that step 11.2 of "update the image data" queues.
fn no_selected_source_task(main_thread: &mut MainThread<'_>, image: Image<'_>, state: &ImageContinuationState) {
    // AD-HOC: Bail out if the document became inactive (e.g. iframe removed or navigated) between when this task was
    //         queued and when it runs.
    if !image.is_fully_active() {
        image.core.clear_load_event_delayer();
        return;
    }

    // 1. Change the current request's current URL to the empty string.
    let current_request = image.current_request();
    current_request.current_url.replace(ak::Utf16String::default());

    // 2. If all of the following conditions are true:
    //    - element has a src attribute or it uses srcset or picture; and
    //    - maybe omit events is not set or previousURL is not the empty string
    //    then fire an event named error at element.
    // INTEROP: Like other engines, check the first condition as this task is queued, and fire no event if a later update
    //          of the image data has found a source to load, or is to fire the event itself.
    if image.core.update_that_owes_error_event.get() == state.update_the_image_data_count
        && (!state.has(IMAGE_CONTINUATION_MAYBE_OMIT_EVENTS) || !current_request.current_url().is_empty())
    {
        image.fire_error_event(main_thread);
    }
}

/// The steps of the task that step 15.4 of "update the image data" queues.
fn invalid_selected_source_task(main_thread: &mut MainThread<'_>, image: Image<'_>, state: &ImageContinuationState) {
    // AD-HOC: Bail out if the document became inactive (e.g. iframe removed or navigated) between when this task was
    //         queued and when it runs.
    if !image.is_fully_active() {
        image.core.clear_load_event_delayer();
        return;
    }

    // 1. Change the current request's current URL to selected source.
    let selected_source = &state.selected_source;
    let current_request = image.current_request();
    current_request.current_url.replace(selected_source.clone());

    // 2. If maybe omit events is not set or previousURL is not equal to selected source, then fire an event named error
    //    at element.
    // INTEROP: As in no_selected_source_task(), a later update of the image data can take the event back.
    if image.core.update_that_owes_error_event.get() == state.update_the_image_data_count
        && (!state.has(IMAGE_CONTINUATION_MAYBE_OMIT_EVENTS) || state.previous_url != *selected_source)
    {
        image.fire_error_event(main_thread);
    }
}

/// The request of the fetch whose callback continues with `state`, unless the callback is stale.
fn request_of_fetch_callback(image: Image<'_>, state: &ImageContinuationState) -> Option<Rc<ImageRequest>> {
    // AD-HOC: If this image request was aborted, or the element has since moved on to a different request, this
    //         callback is stale. Bail out to avoid corrupting the state of a newer request. Note that a newer instance
    //         of update_the_image_data may have run and left this request in place (e.g. when the src attribute is set
    //         to the same URL twice in a row); the callback is then still responsible for finishing the load.
    image
        .core
        .request_with_serial(state.image_request)
        .filter(|image_request| !image_request.was_aborted.get())
}

/// What happens once the fetch of the image succeeded, in a task of its own.
/// https://html.spec.whatwg.org/multipage/images.html#update-the-image-data
fn fetch_succeeded(main_thread: &mut MainThread<'_>, image: Image<'_>, state: &ImageContinuationState) {
    // AD-HOC: Bail out if the document became inactive (e.g. iframe removed or navigated) between when the fetch
    //         completed and when this task runs.
    if !image.is_fully_active() {
        image.core.clear_load_event_delayer();
        return;
    }

    let Some(image_request) = request_of_fetch_callback(image, state) else {
        image.core.clear_load_event_delayer();
        return;
    };

    image_request.set_image_data_from_fetch();

    // 1. If image request is the pending request, abort the image request for the current request, upgrade the pending
    //    request to the current request and prepare image request for presentation given element.
    if image
        .pending_request()
        .is_some_and(|pending_request| Rc::ptr_eq(&pending_request, &image_request))
    {
        image.unregister_with_decoded_image_data();
        abort_the_image_request(Some(&image.current_request()));
        upgrade_pending_request_to_current_request(main_thread, image);
        prepare_for_presentation(&image_request);
    }

    image.register_with_decoded_image_data();

    // 2. Set image request to the completely available state.
    image_request.set_state(IMAGE_REQUEST_STATE_COMPLETELY_AVAILABLE);

    // 3. Add the image to the list of available images using the key key, with the ignore higher-layer caching flag
    //    set.
    // NB: An image from a navigation response was not checked against the policies of the document, so other elements
    //     must not get it from this list. A deferred lazy image adds its callbacks only once it resumes, by which time
    //     the document may have pruned its finished request and fetched the URL again with a newer request, whose
    //     image this older one must not replace. So only the request the document still has for its key adds its
    //     image, as no newer request for the key exists while it does.
    let shared_resource_request = image_request.shared_resource_request();
    let originating_document = state.document.expect("a fetch has its document");
    if hooks::image_request_step(
        main_thread,
        image.img,
        ImageRequestStep::SharedResourceRequestIsTheDocumentsForItsKey,
        shared_resource_request,
        Some(originating_document),
    ) != 0
    {
        let image_data = shared_resource_request
            .and_then(SharedResourceRequestRef::image_data)
            .expect("an available image has image data");
        let key = image.available_image_key(main_thread, state.url.clone(), state.cors_setting, originating_document);
        image.with_available_images(main_thread, originating_document, |images| {
            images.add(key, image_data, true);
        });
    }
    image.prune_image_resource_caches(main_thread, originating_document);

    image.image_data_changed(main_thread);

    // 4. If maybe omit events is not set or previousURL is not equal to urlString, then fire an event named load at
    //    element.
    if !state.has(IMAGE_CONTINUATION_MAYBE_OMIT_EVENTS) || state.previous_url != state.url {
        image.fire_load_event(main_thread, &image_request);
    }

    image.core.clear_load_event_delayer();
}

/// https://html.spec.whatwg.org/multipage/images.html#prepare-an-image-for-presentation
fn prepare_for_presentation(_image_request: &ImageRequest) {
    // 1. Set req's preferred density-corrected dimensions to null.
    // NB: Nothing sets the preferred density-corrected dimensions, which stay null.

    // FIXME: 2. Let exifTagMap be the EXIF tags obtained from req's image data, as defined by the relevant codec.
    //           [EXIF]
    // FIXME: 3. Let physicalWidth and physicalHeight be the width and height obtained from req's image data, as
    //           defined by the relevant codec.
    // FIXME: 4. Let dimX be the value of exifTagMap's tag 0xA002 (PixelXDimension).
    // FIXME: 5. Let dimY be the value of exifTagMap's tag 0xA003 (PixelYDimension).
    // FIXME: 6. Let resX be the value of exifTagMap's tag 0x011A (XResolution).
    // FIXME: 7. Let resY be the value of exifTagMap's tag 0x011B (YResolution).
    // FIXME: 8. Let resUnit be the value of exifTagMap's tag 0x0128 (ResolutionUnit).
    // FIXME: 9. If all the following are true:
    //           ...
    // FIXME: 10. Update img's presentation appropriately.
}

/// What happens once the fetch of the image failed.
/// https://html.spec.whatwg.org/multipage/images.html#update-the-image-data
fn fetch_failed(main_thread: &mut MainThread<'_>, image: Image<'_>, state: &ImageContinuationState) {
    // AD-HOC: Bail out if the document became inactive (e.g. iframe removed or navigated) between when the fetch
    //         completed and when this failure callback runs.
    if !image.is_fully_active() {
        image.core.clear_load_event_delayer();
        return;
    }

    // The image data is not in a supported file format;

    let Some(image_request) = request_of_fetch_callback(image, state) else {
        image.core.clear_load_event_delayer();
        return;
    };

    // the user agent must set image request's state to broken,
    image_request.set_state(IMAGE_REQUEST_STATE_BROKEN);

    // abort the image request for the current request and the pending request,
    image.abort_current_and_pending_requests();

    // and, if image request is the pending request, upgrade the pending request to the current request, or otherwise
    // set the pending request to null.
    if image
        .pending_request()
        .is_some_and(|pending_request| Rc::ptr_eq(&pending_request, &image_request))
    {
        upgrade_pending_request_to_current_request(main_thread, image);
    } else {
        image.core.pending_request.replace(None);
    }

    // AD-HOC: The element may have been rendering as blank space while the load was pending; now that the current
    //         request is broken it renders its alt text instead.
    image.image_data_changed(main_thread);

    // Then, if maybe omit events is not set or previousURL is not equal to urlString, the user agent must queue an
    // element task on the DOM manipulation task source given element to fire an event named error at element.
    if !state.has(IMAGE_CONTINUATION_MAYBE_OMIT_EVENTS) || state.previous_url != state.url {
        image.fire_error_event(main_thread);
    }

    image.core.clear_load_event_delayer();
}

/// https://html.spec.whatwg.org/multipage/images.html#upgrade-the-pending-request-to-the-current-request
fn upgrade_pending_request_to_current_request(main_thread: &mut MainThread<'_>, image: Image<'_>) {
    // 1. Set the img element's current request to the pending request.
    let pending_request = image
        .pending_request()
        .expect("an img element upgrades its pending request");
    image.set_current_request(main_thread, pending_request);

    // 2. Set the img element's pending request to null.
    image.core.pending_request.replace(None);
}

/// Whether presenting an image from the list of available images stops delaying the load event for the img element.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LoadEventDelay {
    Keep,
    Stop,
}

/// Where the list of available images has an entry for `url_string`, the serialization of `url`, makes the current
/// request a completely available one with its image data, as step 7.5 of "update the image data" does, and answers
/// whether it did.
/// https://html.spec.whatwg.org/multipage/images.html#update-the-image-data
fn use_available_image(
    main_thread: &mut MainThread<'_>,
    image: Image<'_>,
    load_event_delay: LoadEventDelay,
    url: &Url,
    url_string: &ak::Utf16String,
    pixel_density: f64,
) -> bool {
    // 1. Set the ignore higher-layer caching flag for that entry.
    let document = image.img.document();
    let key = image.available_image_key(main_thread, url_string.clone(), image.core.cors_setting.get(), document);
    let Some(image_data) = image.with_available_images(main_thread, document, |images| {
        images.get_ignoring_higher_layer_caching(&key)
    }) else {
        return false;
    };

    // 2. Abort the image request for the current request and the pending request.
    image.abort_current_and_pending_requests();

    // 3. Set the pending request to null.
    image.core.pending_request.replace(None);
    if load_event_delay == LoadEventDelay::Stop {
        image.core.clear_load_event_delayer();
    }

    // 4. Set the current request to a new image request whose image data is that of the entry, whose state is
    //    completely available, and whose current pixel density is selected pixel density.
    let current_request = image.core.new_request();
    current_request.set_image_data(Some(image_data));
    current_request.set_state(IMAGE_REQUEST_STATE_COMPLETELY_AVAILABLE);
    current_request.set_current_pixel_density(pixel_density);
    image.core.current_request.replace(Some(Rc::clone(&current_request)));
    image.share_resource_request(main_thread, &current_request, url);
    image.register_with_decoded_image_data();
    retire_lazy_load_continuation(main_thread, image);

    // 5. Prepare the current request for presentation given element.
    prepare_for_presentation(&current_request);
    image.image_data_changed(main_thread);
    true
}

/// https://html.spec.whatwg.org/multipage/images.html#img-environment-changes
fn react_to_changes_in_the_environment(main_thread: &mut MainThread<'_>, image: Image<'_>) {
    // FIXME: 1. Await a stable state. The synchronous section consists of all the remaining steps of this algorithm
    //           until the algorithm says the synchronous section has ended. (Steps in synchronous sections are marked
    //           with ⌛.)

    // 2. ⌛ If the img element does not use srcset or picture, its node document is not fully active,
    //       FIXME: it has image data whose resource type is multipart/x-mixed-replace,
    //       or its pending request is not null, then return.
    if !uses_srcset_or_picture(main_thread, image.img) || !image.is_fully_active() {
        return;
    }
    if image.pending_request().is_some() {
        // NB: The user agent may run this algorithm at any time, so it runs again once there is no pending request.
        image.core.environment_changed_while_pending.set(true);
        return;
    }

    // 3. ⌛ Let selected be the result of selecting an image source given the img element.
    // 4. ⌛ If selected is null, then return.
    // 5. ⌛ Let selected source be selected[0] and selected pixel density be selected[1].
    let Some((selected_source, pixel_density)) = select_an_image_source(main_thread, image.img) else {
        return;
    };

    // 6. ⌛ If selected source and selected pixel density are the same as the element's last selected source and the
    //       element's current request's current pixel density, then return.
    if image.core.last_selected_source_is(&selected_source)
        && pixel_density as f32 == image.current_request().current_pixel_density()
    {
        return;
    }

    // 7. ⌛ Let urlString be the result of encoding-parsing-and-serializing a URL given selected source, relative to the
    //       element's node document.
    // 8. ⌛ If urlString is failure, then return.
    let Some(url) = image
        .img
        .document_object()
        .encoding_parse_url(selected_source.as_units())
    else {
        return;
    };
    let url_string = serialized_url(&url);

    // 9. ⌛ Let corsAttributeState be the state of the element's crossorigin content attribute.
    // 10. ⌛ Let origin be the img element's node document's origin.
    // 11. ⌛ Let client be the img element's node document's relevant settings object.
    // 12. ⌛ Let key be a tuple consisting of urlString, corsAttributeState, and, if corsAttributeState is not No CORS,
    //        origin.
    let cors_attribute_state = image.core.cors_setting.get();

    // 13. ⌛ Let image request be a new image request whose current URL is urlString and whose current pixel density
    //        is selected pixel density.
    let image_request = image.core.new_request();
    image_request.current_url.replace(url_string.clone());
    image.share_resource_request(main_thread, &image_request, &url);
    image_request.set_current_pixel_density(pixel_density);

    // 14. ⌛ Set the element's pending request to image request.
    image.core.pending_request.replace(Some(Rc::clone(&image_request)));

    // FIXME: 15. End the synchronous section, continuing the remaining steps in parallel.

    // 16. Let finishUpdate be the following steps:
    // NB: environment_image_task() is finishUpdate.
    let mut state = ImageContinuationState::new(
        image.core.update_the_image_data_count.get(),
        IMAGE_CONTINUATION_INITIATOR_IS_IMAGESET,
    );
    state.image_request = image_request.serial();
    state.shared_resource_request = image_request.shared_resource_request();
    state.document = Some(image.img.document());
    state.url = url_string.clone();
    state.selected_source = selected_source;
    state.cors_setting = cors_attribute_state;

    // 17. If the list of available images contains an entry for key:
    //     1. Set image request's image data to that of the entry.
    let document = image.img.document();
    let key = image.available_image_key(main_thread, url_string, cors_attribute_state, document);
    let image_data = image.with_available_images(main_thread, document, |images| images.get(&key));
    if image_data.is_some() {
        image_request.set_image_data(image_data);

        // 2. Queue an element task on the DOM manipulation task source given the img element and finishUpdate.
        image.queue(main_thread, ImageContinuation::EnvironmentImageTask, state);
        return;
    }

    // 18. Otherwise:
    //     1. Let request be the result of creating a potential-CORS request given urlString, "image", and
    //        corsAttributeState.
    //     2. Set request's client to client and set request's initiator to "imageset".
    //     3. Set request's initiator type to "img".
    //     4. Set request's referrer policy to the current state of the element's referrerpolicy attribute.
    //     FIXME: 5. Set request's priority to the current state of the element's fetchpriority attribute.
    //     6. Fetch request, with processResponse set to the following steps given response response:
    //        1. If any of the following are true:
    //           - response's unsafe response is a network error;
    //           - the image format is unsupported (as determined by applying the image sniffing rules, again as
    //             mentioned earlier);
    //           - the user agent is able to determine that image request's image is corrupted in some fatal way such
    //             that the image dimensions cannot be obtained; or
    //           - the resource type is multipart/x-mixed-replace,
    //           then:
    //           1. Queue an element task on the DOM manipulation task source given the img element to set the img
    //              element's pending request to null if image request is the img element's pending request.
    //           2. Return.
    // NB: The Rust bindings add the callbacks for these steps, and C++ creates the request and fetches the image. The
    //     callback for a fetch that succeeds continues with EnvironmentFetchSucceeded in a task of its own.
    image.queue_waiting_for_fetch(main_thread, ImageContinuation::FetchTheImageForEnvironment, state);
}

/// The task in which "react to changes in the environment" continues once its fetch succeeded.
/// https://html.spec.whatwg.org/multipage/images.html#img-environment-changes
fn environment_fetch_succeeded(main_thread: &mut MainThread<'_>, image: Image<'_>, state: &ImageContinuationState) {
    // 18.6.2. Otherwise, response's unsafe response is image request's image data. It can be either CORS-same-origin
    //         or CORS-cross-origin; this affects the image's interaction with other APIs (e.g., when used on a
    //         canvas).
    // NB: Only the pending request finishes the update, so a request that is no longer the img element's keeps no data.
    if let Some(image_request) = image.core.request_with_serial(state.image_request) {
        image_request.set_image_data_from_fetch();
    }

    // 18.6.3. Queue an element task on the DOM manipulation task source given the img element and finishUpdate.
    image.queue(main_thread, ImageContinuation::EnvironmentImageTask, state.clone());
}

/// The image data that is about to take the place of what `img` shows, for the continuation EnvironmentImageTask with
/// `state`, if it is to be decoded first: until a large image is decoded, there is nothing to paint for it, so the img
/// element would go blank for a frame or more. An image far from the viewport takes its place without being decoded.
/// NB: This reads the last layout rather than updating it, which each image that is replaced would otherwise do. The
///     margin around the viewport is large enough for a place that is a frame old.
pub fn replacement_to_decode_before_it_is_shown(
    cx: impl OnMainThread,
    img: &NodeCell,
    state: &ImageContinuationState,
) -> Option<DecodedImageDataRef> {
    let (main_thread, img) = main_thread_and_node(cx, img);
    let image_data = image_core(&img)
        .pending_request()
        .filter(|pending_request| pending_request.serial() == state.image_request)?
        .image_data()?;
    image_data.bitmap_image()?.still_image()?;

    let viewport = viewport_rect(img.document());
    let near_viewport = CssPixelRect::new(
        CssPixels::default(),
        CssPixels::default(),
        viewport.width,
        viewport.height,
    )
    .inflated(viewport.height, viewport.width, viewport.height, viewport.width);
    near_viewport
        .intersects(bounding_client_rect_as_last_laid_out(&main_thread, img))
        .then_some(image_data)
}

/// The finishUpdate steps of "react to changes in the environment".
/// https://html.spec.whatwg.org/multipage/images.html#img-environment-changes
fn environment_image_task(main_thread: &mut MainThread<'_>, image: Image<'_>, state: &ImageContinuationState) {
    // 1. If image request is not the img element's pending request, then return.
    let Some(image_request) = image
        .pending_request()
        .filter(|pending_request| pending_request.serial() == state.image_request)
    else {
        return;
    };

    // 2. If the img element has not experienced relevant mutations since this algorithm started, then set the img
    //    element's last selected source to selected source.
    // NB: The relevant mutations handled here update the image data, which changes its update count.
    if state.update_the_image_data_count == image.core.update_the_image_data_count.get() {
        image
            .core
            .last_selected_source
            .replace(Some(state.selected_source.clone()));
    }

    // 3. Set image request's state to completely available.
    image_request.set_state(IMAGE_REQUEST_STATE_COMPLETELY_AVAILABLE);

    // 4. Add the image to the list of available images using the key key, with the ignore higher-layer caching flag
    //    set.
    let document = image.img.document();
    let key = image.available_image_key(
        main_thread,
        state.url.clone(),
        state.cors_setting,
        state.document.expect("an environment change has its document"),
    );
    let image_data = image_request.image_data().expect("an available image has image data");
    image.with_available_images(main_thread, document, |images| images.add(key, image_data, true));
    image.prune_image_resource_caches(main_thread, document);

    // 5. Upgrade the pending request to the current request.
    upgrade_pending_request_to_current_request(main_thread, image);

    // 6. Prepare image request for presentation given the img element.
    // FIXME: This is ad-hoc, updating the layout here should probably be handled by prepare_for_presentation().
    prepare_for_presentation(&image_request);
    image.image_data_changed(main_thread);
    react_to_changes_while_pending(main_thread, image);

    // 7. Fire an event named load at the img element.
    image.fire_load_event(main_thread, &image_request);
}

/// Queues another reaction to the environment if it changed while the img element had the pending request that is done.
fn react_to_changes_while_pending(main_thread: &mut MainThread<'_>, image: Image<'_>) {
    if image.core.environment_changed_while_pending.take() {
        queue_reaction_to_changes_in_the_environment(main_thread, image.img);
    }
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-complete
pub(crate) fn complete(main_thread: &mut MainThread<'_>, img: NodeRef) -> bool {
    let image = image_of(img);
    // The IDL attribute complete must return true if any of the following conditions is true:

    // - Both the src attribute and the srcset attribute are omitted.
    let src_is_empty = {
        let element = image
            .img
            .read(main_thread)
            .as_element()
            .expect("an img element is an element");
        attribute(element, ak::fly_string_raw!("src")).map(|src| src.is_empty())
    };
    let has_srcset = element_has_attribute(main_thread, image.img, ak::fly_string_raw!("srcset"));
    if src_is_empty.is_none() && !has_srcset {
        return true;
    }

    // - The srcset attribute is omitted and the src attribute's value is the empty string.
    if !has_srcset && src_is_empty == Some(true) {
        return true;
    }

    // AD-HOC: HTML only checks the requests, but a script can read complete before the microtask starts the next load.
    if image.core.has(IMAGE_UPDATE_QUEUED) {
        return false;
    }

    // - The img element's current request's state is completely available and its pending request is null.
    // - The img element's current request's state is broken and its pending request is null.
    let state = image.current_request().state();
    (state == IMAGE_REQUEST_STATE_COMPLETELY_AVAILABLE || state == IMAGE_REQUEST_STATE_BROKEN)
        && image.pending_request().is_none()
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#allows-auto-sizes
pub(crate) fn allows_auto_sizes(main_thread: &MainThread<'_>, img: NodeRef) -> bool {
    // An img element allows auto-sizes if:
    // - its loading attribute is in the Lazy state, and
    // - its sizes attribute's value is "auto" (ASCII case-insensitive), or starts with "auto," (ASCII
    //   case-insensitive).
    if loading_attribute_is_eager(main_thread, img) {
        return false;
    }
    let element = img
        .read(main_thread)
        .as_element()
        .expect("an img element is an element");
    attribute(element, ak::fly_string_raw!("sizes")).is_some_and(|sizes| {
        let sizes = sizes.units();
        sizes.eq_ignore_ascii_case("auto")
            || (sizes.len() >= 5 && units_slice(sizes, 0, 5).eq_ignore_ascii_case("auto,"))
    })
}

/// The width of the concrete object size of `img` in CSS pixels, if it is being rendered. Updates the layout.
pub(super) fn concrete_object_size_width_if_rendered(
    main_thread: &mut MainThread<'_>,
    img: NodeRef,
) -> Option<CssPixels> {
    // FIXME: Account for object-fit, which can make the concrete object size differ from the content box.
    rendered_content_size(main_thread, img, UpdateLayoutReason::HTMLImageElementWidth).map(|size| size.width)
}

/// https://html.spec.whatwg.org/multipage/images.html#density-corrected-intrinsic-width-and-height
pub(super) fn density_corrected_natural_width_and_height(_: &MainThread<'_>, img: NodeRef) -> CssPixelSize {
    // 1. Let density be img's current request's current pixel density.
    // 2. Let dimensions be img's current request's preferred density-corrected dimensions.
    // 3. If dimensions is not null, then return a struct with its width set to dimensions's width divided by density
    //    and its height set to dimensions's height divided by density.
    // 4. Let intrinsicWidth, intrinsicHeight, and intrinsicRatio be img's intrinsic width, intrinsic height, and
    //    intrinsic aspect ratio, if any, respectively.
    // 5. If intrinsicWidth is not absent, then set intrinsicWidth to intrinsicWidth divided by density.
    // 6. If intrinsicHeight is not absent, then set intrinsicHeight to intrinsicHeight divided by density.
    // NB: The image an img element shows is corrected for the current pixel density, see shown_image_of().
    // SAFETY: The img element is live, and the caller holds the token of the main thread.
    let (_, natural_size) = unsafe { shown_image_of(img.cell()) }.expect("an img element shows an image");

    // 7. Return the result of applying the default sizing algorithm with intrinsicWidth, intrinsicHeight, and
    //    intrinsicRatio, using a default object size of 300 by 150.
    default_size_of_image(&natural_size)
}

/// The result of applying the default sizing algorithm with the natural width, natural height, and natural aspect ratio
/// of an image, if any, using a default object size of 300 by 150.
pub(super) fn default_size_of_image(natural_size: &FfiNaturalSize) -> CssPixelSize {
    run_default_sizing_algorithm(
        None,
        None,
        &SizeWithAspectRatio::from_ffi(natural_size),
        CssPixelSize::new(CssPixels::from_integer(300), CssPixels::from_integer(150)),
    )
}

#[derive(Default)]
pub(super) struct Dimensions {
    pub(super) width: f64,
    pub(super) height: f64,
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#img-dimensions
fn dimensions(main_thread: &mut MainThread<'_>, image: NodeRef, reason: UpdateLayoutReason) -> Dimensions {
    // 1. Let naturalDimensions be null.
    let mut natural_dimensions = None;

    // 2. If image is available, then set naturalDimensions to image's density-corrected natural width and height.
    if image_of(image).core.current_request_is_available() {
        natural_dimensions = Some(density_corrected_natural_width_and_height(main_thread, image));
    }

    // 3. Return the result of determining the dimensions of image given naturalDimensions.
    determine_the_dimensions(main_thread, image, natural_dimensions, reason)
}

/// The size of the content box of `element`, if it is being rendered, once the layout is up to date for `reason`.
fn rendered_content_size(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    reason: UpdateLayoutReason,
) -> Option<FfiCssPixelSize> {
    update_layout_if_needed_for_node(main_thread, element, reason);
    let host = host_of(main_thread, element)?;
    let slot = layout_node(main_thread, host, element)?;
    host.read_rows(forced_read(), false, |rows| {
        rows.paintable_row_is_populated(slot)
            .then(|| paintable_geometry::unbroken_content_size(rows, slot))
    })
}

/// https://html.spec.whatwg.org/multipage/embedded-content-other.html#determine-dimensions
pub(super) fn determine_the_dimensions(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    natural_dimensions: Option<CssPixelSize>,
    reason: UpdateLayoutReason,
) -> Dimensions {
    // 1. If element is being rendered, then return the width and height of element's content box, in CSS pixels. [CSS]
    if let Some(content_size) = rendered_content_size(main_thread, element, reason) {
        return Dimensions {
            width: content_size.width.to_double(),
            height: content_size.height.to_double(),
        };
    }

    // 2. Let width and height be 0.
    // NB: These are doubles, as attribute values can exceed the range of CSSPixels.
    let mut width = 0.0;
    let mut height = 0.0;

    // 3. If naturalDimensions is not null, then set width to naturalDimensions's width and height to
    //    naturalDimensions's height.
    if let Some(natural_dimensions) = natural_dimensions {
        width = natural_dimensions.width.to_double();
        height = natural_dimensions.height.to_double();
    }

    let element = element
        .read(main_thread)
        .as_element()
        .expect("an img or input element is an element");

    // 4. If element has a width attribute:
    if let Some(value) = attribute(element, ak::fly_string_raw!("width")) {
        // 1. Let attributeWidth be the result of parsing that attribute's value.
        let attribute_width = parse_non_negative_integer_units(value.units());

        // 2. If attributeWidth is not an error, then set width to attributeWidth.
        // AD-HOC: Like the reflection of an unsigned long, a value above 2147483647 counts as an error.
        if let Some(attribute_width) = attribute_width
            && attribute_width <= 2147483647
        {
            width = f64::from(attribute_width);
        }
    }

    // 5. If element has a height attribute:
    if let Some(value) = attribute(element, ak::fly_string_raw!("height")) {
        // 1. Let attributeHeight be the result of parsing that attribute's value.
        let attribute_height = parse_non_negative_integer_units(value.units());

        // 2. If attributeHeight is not an error, then set height to attributeHeight.
        // AD-HOC: Like the reflection of an unsigned long, a value above 2147483647 counts as an error.
        if let Some(attribute_height) = attribute_height
            && attribute_height <= 2147483647
        {
            height = f64::from(attribute_height);
        }
    }

    // 6. Return a width of width and a height of height, in CSS pixels.
    Dimensions { width, height }
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-width
pub(crate) fn width(main_thread: &mut MainThread<'_>, img: NodeRef) -> u32 {
    // The width getter steps are to return the width of this's dimensions.
    dimensions(main_thread, img, UpdateLayoutReason::HTMLImageElementWidth).width as u32
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-height
pub(crate) fn height(main_thread: &mut MainThread<'_>, img: NodeRef) -> u32 {
    // The height getter steps are to return the height of this's dimensions.
    dimensions(main_thread, img, UpdateLayoutReason::HTMLImageElementHeight).height as u32
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-naturalwidth
pub(crate) fn natural_width(main_thread: &MainThread<'_>, img: NodeRef) -> u32 {
    // 1. If the image is not available, then return 0.
    if !image_of(img).core.current_request_is_available() {
        return 0;
    }

    // 2. Return the respective component of the image's density-corrected natural width and height, in CSS pixels.
    //    [CSS]
    density_corrected_natural_width_and_height(main_thread, img)
        .width
        .to_int() as u32
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-naturalheight
pub(crate) fn natural_height(main_thread: &MainThread<'_>, img: NodeRef) -> u32 {
    // 1. If the image is not available, then return 0.
    if !image_of(img).core.current_request_is_available() {
        return 0;
    }

    // 2. Return the respective component of the image's density-corrected natural width and height, in CSS pixels.
    //    [CSS]
    density_corrected_natural_width_and_height(main_thread, img)
        .height
        .to_int() as u32
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-currentsrc
pub(crate) fn current_src(img: NodeRef) -> ak::Utf16String {
    // The currentSrc IDL attribute must return the img element's current request's current URL.
    image_of(img).core.current_src()
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-a-hash-name-reference
fn parse_a_hash_name_reference_to_a_map_element(
    main_thread: &MainThread<'_>,
    string: Utf16StringUnits<'_>,
    scope: NodeRef,
) -> Option<NodeRef> {
    // 1. If the string being parsed does not contain a U+0023 NUMBER SIGN character, or if the first such character in
    //    the string is the last character in the string, then return null.
    let length = string.len();
    let hash_offset = (0..length).find(|&position| string.code_unit_at(position) == u16::from(b'#'))?;
    if hash_offset == length - 1 {
        return None;
    }

    // 2. Let s be the string from the character immediately after the first U+0023 NUMBER SIGN character in the string
    //    being parsed up to the end of that string.
    let s = units_slice(string, hash_offset + 1, length);

    // 3. Return the first element of type type in scope's tree, in tree order, that has an id or name attribute whose
    //    value is s, or null if there is no such element.
    let root = scope.root();
    let mut node = Some(root);
    while let Some(current) = node {
        if current.class_id() == NodeClassId::HTMLMapElement {
            let element = current
                .read(main_thread)
                .as_element()
                .expect("a map element is an element");
            if element.id().is_some_and(|id| units_equal(id.units(), s))
                || attribute(element, ak::fly_string_raw!("name")).is_some_and(|name| units_equal(name.units(), s))
            {
                return Some(current);
            }
        }
        node = current.next_in_subtree(root);
    }
    None
}

/// `img`, an img element, and its core.
fn image_of(img: NodeRef) -> Image<'static> {
    // SAFETY: The core lives for as long as the element does, which the caller keeps alive while it uses the core.
    let core = unsafe { NonNull::from(image_core(&img)).as_ref() };
    Image { img, core }
}

#[inline(always)]
pub(super) fn image_core(img: &NodeRef) -> &ImageCore {
    assert_eq!(img.class_id(), NodeClassId::HTMLImageElement);
    // SAFETY: The payload of an img element is an ImageCore.
    unsafe { img.payload::<ImageCore>() }
}

/// The decoded image data of the current request of the img element `img`, or none, and the current pixel density of
/// that request, or 1 where that is not positive.
pub(crate) fn current_image_data(img: NodeRef) -> (Option<DecodedImageDataRef>, f32) {
    let request = image_core(&img).current_request.borrow();
    let Some(request) = &*request else {
        return (None, 1.0);
    };
    let density = request.current_pixel_density.get();
    (request.image_data(), if density <= 0.0 { 1.0 } else { density })
}

/// The state of the crossorigin attribute whose value is `value`, or none for an absent attribute, as C++'s
/// HTML::CORSSettingAttribute has it.
/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#cors-settings-attribute
pub fn cors_setting_attribute_from_keyword(value: Option<Utf16StringUnits<'_>>) -> u8 {
    const CORS_SETTING_ANONYMOUS: u8 = 1;
    const CORS_SETTING_USE_CREDENTIALS: u8 = 2;
    match value {
        // its missing value default is the No CORS state
        None => CORS_SETTING_NO_CORS,
        Some(value) if value.eq_ignore_ascii_case("use-credentials") => CORS_SETTING_USE_CREDENTIALS,
        // The attribute's invalid value default is the Anonymous state
        Some(_) => CORS_SETTING_ANONYMOUS,
    }
}

/// The state of the referrerpolicy attribute whose value is `value`, or none for an absent attribute, as the index of
/// its keyword, where the empty string and invalid values are the empty string state.
/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#referrer-policy-attribute
pub fn referrer_policy_attribute_state(value: Option<Utf16StringUnits<'_>>) -> usize {
    // https://w3c.github.io/webappsec-referrer-policy/#referrer-policies
    const REFERRER_POLICIES: [&str; 8] = [
        "no-referrer",
        "no-referrer-when-downgrade",
        "same-origin",
        "origin",
        "strict-origin",
        "origin-when-cross-origin",
        "strict-origin-when-cross-origin",
        "unsafe-url",
    ];
    value
        .and_then(|value| {
            REFERRER_POLICIES
                .iter()
                .position(|policy| value.eq_ignore_ascii_case(policy))
        })
        .map_or(0, |index| index + 1)
}

/// Runs "update the image data" for `image` as a relevant mutation of its img element, with the
/// IMAGE_CONTINUATION_* `flags`.
/// https://html.spec.whatwg.org/multipage/images.html#relevant-mutations
pub(super) fn update_the_image_data_for_relevant_mutation(main_thread: &mut MainThread<'_>, img: NodeRef, flags: u8) {
    // NB: Step 2 waits for a fully active document, but dimension hints follow DOM changes right away.
    update_dimension_attribute_source(main_thread, img);
    // NB: This selects a source for the viewport as it is, so only another viewport is a change in the environment.
    note_viewport_size(img);
    update_the_image_data(main_thread, image_of(img), flags);
}

/// The attribute change steps of an img element.
pub(crate) fn attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    img: NodeRef,
    name: &QualifiedNameImpl,
    old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    if name.namespace().is_some() {
        return;
    }
    let Utf16StringUnits::Ascii(local_name) = name.local_name().units() else {
        return;
    };
    let image = image_of(img);
    let old_value = old_value.as_ref().map(BorrowedString::units);

    match local_name {
        b"loading" => {
            // https://html.spec.whatwg.org/multipage/embedded-content.html#attr-img-loading
            // When the loading attribute's state is changed to the Eager state, the user agent must run these steps:
            if is_lazy(old_value)
                && !changed_attribute_value(main_thread, img, name, |value| is_lazy(Some(value.units())))
                    .unwrap_or(false)
            {
                // 1. Let resumptionSteps be the img element's lazy load resumption steps.
                // 3. Set the img's lazy load resumption steps to null.
                // 2. If resumptionSteps is null, then return.
                // 4. Invoke resumptionSteps.
                invoke_lazy_load_resumption_steps(main_thread, image);
            }
        }
        // https://html.spec.whatwg.org/multipage/images.html#relevant-mutations
        // The element's crossorigin attribute's state is changed.
        b"crossorigin" => {
            let old_cors_setting = image.core.cors_setting.get();
            let cors_setting = changed_attribute_value(main_thread, img, name, |value| {
                cors_setting_attribute_from_keyword(Some(value.units()))
            })
            .unwrap_or_else(|| cors_setting_attribute_from_keyword(None));
            image.core.cors_setting.set(cors_setting);
            if cors_setting != old_cors_setting {
                update_the_image_data_for_relevant_mutation(main_thread, img, 0);
            }
        }
        // The element's referrerpolicy attribute's state is changed.
        b"referrerpolicy" => {
            let state = changed_attribute_value(main_thread, img, name, |value| {
                referrer_policy_attribute_state(Some(value.units()))
            })
            .unwrap_or_else(|| referrer_policy_attribute_state(None));
            if referrer_policy_attribute_state(old_value) != state {
                update_the_image_data_for_relevant_mutation(main_thread, img, 0);
            }
        }
        // The element's src, srcset, or sizes attributes are set, changed, or removed.
        b"sizes" => update_the_image_data_for_relevant_mutation(main_thread, img, 0),
        b"src" | b"srcset" => {
            update_the_image_data_for_relevant_mutation(main_thread, img, IMAGE_CONTINUATION_RESTART_ANIMATIONS);
            // The attribute change can flip is_image_pending() immediately (e.g. an alt-rendering img
            // gains a source and now renders as blank space), while "update the image data" only
            // invalidates from its microtask. Refresh the alt representation now so layout queried
            // synchronously by script does not see the stale state.
            update_alt_text_shadow_tree(main_thread, img);
        }
        b"alt" => {
            update_alt_text_shadow_tree(main_thread, img);
        }
        b"decoding" => {
            if changed_attribute_value(main_thread, img, name, |value| {
                value.units().eq_ignore_ascii_case("sync")
            })
            .unwrap_or(false)
            {
                ak::dbgln!("FIXME: HTMLImageElement.decoding = 'sync' is not implemented yet");
            }
        }
        b"usemap" => {
            forget_associated_map_element(img);
            img.read(main_thread)
                .document_core()
                .set_image_map_areas_need_publication();
        }
        _ => {}
    }
}

/// Continues an algorithm of `img` at `continuation`, with `state`. Answers, for LazyLoadResumption, whether the lazy
/// load resumption steps resume fetching the image, and false otherwise. Fires events, which runs script.
pub fn continue_image(
    cx: impl OnMainThread,
    img: &NodeCell,
    continuation: ImageContinuation,
    state: &ImageContinuationState,
) -> bool {
    let (mut main_thread, img) = main_thread_and_node(cx, img);
    let image = image_of(img);
    let main_thread = &mut main_thread;
    match continuation {
        ImageContinuation::UpdateTheImageDataWhenFullyActive => {
            if state.update_the_image_data_count == image.core.update_the_image_data_count.get() {
                update_the_image_data_once_fully_active(
                    main_thread,
                    image,
                    state.flags,
                    state.update_the_image_data_count,
                );
            }
        }
        ImageContinuation::RestOfUpdateTheImageData => rest_of_update_the_image_data(main_thread, image, state),
        ImageContinuation::AvailableImageTask => available_image_task(main_thread, image, state),
        ImageContinuation::NoSelectedSourceTask => no_selected_source_task(main_thread, image, state),
        ImageContinuation::InvalidSelectedSourceTask => invalid_selected_source_task(main_thread, image, state),
        ImageContinuation::RestartTheAnimationTask => {
            image.restart_the_animation(main_thread);
        }
        ImageContinuation::LazyLoadResumption => return lazy_load_resumption(main_thread, image, state),
        ImageContinuation::FetchFinished => image.queue(main_thread, ImageContinuation::FetchSucceeded, state.clone()),
        ImageContinuation::FetchSucceeded => fetch_succeeded(main_thread, image, state),
        ImageContinuation::FetchFailed => fetch_failed(main_thread, image, state),
        ImageContinuation::FetchStopped => image.core.clear_load_event_delayer(),
        ImageContinuation::EnvironmentFetchFinished => {
            image.queue(main_thread, ImageContinuation::EnvironmentFetchSucceeded, state.clone());
        }
        ImageContinuation::EnvironmentFetchSucceeded => environment_fetch_succeeded(main_thread, image, state),
        ImageContinuation::EnvironmentImageTask => environment_image_task(main_thread, image, state),
        ImageContinuation::EnvironmentFetchFailedTask => {
            // 18.6.1.1. Queue an element task on the DOM manipulation task source given the img element to set the img
            //           element's pending request to null if image request is the img element's pending request.
            if image
                .pending_request()
                .is_some_and(|pending_request| pending_request.serial() == state.image_request)
            {
                image.core.pending_request.replace(None);
                react_to_changes_while_pending(main_thread, image);
            }
        }
        ImageContinuation::ReactToChangesInTheEnvironment => react_to_changes_in_the_environment(main_thread, image),
        ImageContinuation::FetchTheImage
        | ImageContinuation::DeferFetchingTheImage
        | ImageContinuation::AwaitTheFetch
        | ImageContinuation::FetchTheImageForEnvironment => {
            unreachable!("the Rust bindings run {continuation:?} themselves")
        }
    }
    false
}

pub(super) fn queue_reaction_to_changes_in_the_environment(main_thread: &mut MainThread<'_>, img: NodeRef) {
    image_of(img).queue(
        main_thread,
        ImageContinuation::ReactToChangesInTheEnvironment,
        ImageContinuationState::new(0, 0),
    );
}

pub(super) fn finalize(img: NodeRef) {
    image_of(img).unregister_with_decoded_image_data();
}

/// Stops what `img`, an img element, waits for as its node document stops being fully active.
pub(super) fn document_became_inactive(main_thread: &mut MainThread<'_>, img: NodeRef) {
    let image = image_of(img);
    image.core.clear_load_event_delayer();
    // NB: decode() rejects once the node document is not fully active. Its lazy load resumption steps stay in
    //     place, so the image can still resume if the document becomes active again.
    image.settle_decodes_waiting_for_lazy_load(main_thread, false);
}

/// Has the load of `img`, an img element, carry on in its node document, which it was just adopted into.
pub(super) fn continue_loading_in_new_document(main_thread: &mut MainThread<'_>, img: NodeRef) {
    let image = image_of(img);
    let document = img.document();
    if image.core.load_event_delayer.borrow().is_some() {
        image
            .core
            .load_event_delayer
            .replace(Some(DocumentLoadEventDelayer::new(document)));
    }

    // NB: decode() rejects once the node document is not fully active. A decode() waiting for the lazy load
    //     resumption steps would otherwise not notice, so reject it now.
    if !is_fully_active(document) {
        image.settle_decodes_waiting_for_lazy_load(main_thread, false);
    }

    // FIXME: The current and pending requests may still be pointing at the old document's SharedResourceRequests.
}

/// Tells paint timing of the image that `img`, an img element, shows, if that finished loading.
pub(super) fn process_shown_image_that_finished_loading(main_thread: &mut MainThread<'_>, img: NodeRef) {
    let image = image_of(img);
    if let Some(request) = image.core.current_request_if_made()
        && request.state() == IMAGE_REQUEST_STATE_COMPLETELY_AVAILABLE
    {
        image.process_an_image_that_finished_loading(main_thread, &request);
    }
}

pub struct ImageDecodeFacts {
    /// What fetches the image of the current request, if it has one.
    pub shared_resource_request: Option<SharedResourceRequestRef>,
    /// The decoded image data of the current request, if it has any.
    pub image_data: Option<DecodedImageDataRef>,
    pub node_document_is_fully_active: bool,
    pub has_lazy_load_resumption_steps: bool,
    /// An IMAGE_REQUEST_STATE_*.
    pub state: u8,
    /// Tells the current request apart from the requests the img element has after it.
    pub serial: u32,
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-decode
pub fn image_decode_facts(cx: impl OnMainThread, img: &NodeCell) -> ImageDecodeFacts {
    let (_, img) = main_thread_and_node(cx, img);
    let core = image_core(&img);
    let request = core.current_request_if_made();
    ImageDecodeFacts {
        shared_resource_request: request.as_ref().and_then(|request| request.shared_resource_request()),
        image_data: request.as_ref().and_then(|request| request.image_data()),
        node_document_is_fully_active: is_fully_active(img.document()),
        has_lazy_load_resumption_steps: has_lazy_load_resumption_steps(img),
        state: core.current_request_state(),
        serial: request.map_or(0, |request| request.serial()),
    }
}

/// Has `img` keep `waiter`, a decode() call, until its lazy load resumption steps run or are superseded, at which point
/// it settles the call with ImageHooks::settle_decode.
///
/// # Safety
///
/// `waiter` must be a live cell of the Rust bindings that settles a decode() call.
pub unsafe fn wait_for_lazy_load(cx: impl OnMainThread, img: &NodeCell, waiter: NonNull<c_void>) {
    let (_, img) = main_thread_and_node(cx, img);
    image_core(&img)
        .decodes_waiting_for_lazy_load
        .borrow_mut()
        .push_back(waiter);
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#lazy-load-resumption-steps
///
/// # Safety
///
/// `steps` must be a live cell that ImageHooks::invoke_lazy_load_resumption_steps can run.
pub unsafe fn set_lazy_load_resumption_steps(cx: impl OnMainThread, img: &NodeCell, steps: NonNull<c_void>) {
    let (_, img) = main_thread_and_node(cx, img);
    image_core(&img).lazy_load_resumption_steps.set(steps);
}

/// The C++ DOM::DocumentObserver that `img` keeps alive, which follows its node document.
pub fn image_document_observer(cx: impl OnMainThread, img: &NodeCell) -> NonNull<c_void> {
    let (mut main_thread, img) = main_thread_and_node(cx, img);
    ensure_document_observer(&mut main_thread, img)
}

/// https://html.spec.whatwg.org/multipage/images.html#img-req-state
pub fn current_request_state(cx: impl OnMainThread, img: &NodeCell) -> u8 {
    let (_, img) = main_thread_and_node(cx, img);
    image_core(&img).current_request_state()
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-currentsrc
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_image_current_src(img: EntryNode<'_>) -> usize {
    let (_, img) = img.enter();
    current_src(img).into_raw()
}

/// The state of the crossorigin attribute of `img`, as C++'s HTML::CORSSettingAttribute has it.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_image_cors_setting(img: EntryNode<'_>) -> u8 {
    let (_, img) = img.enter();
    image_core(&img).cors_setting.get()
}

/// The HTML::SharedResourceRequest of the current request of `img`, which the element keeps alive, or null.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_image_current_shared_resource_request(img: EntryNode<'_>) -> *mut c_void {
    let (_, img) = img.enter();
    image_core(&img)
        .current_request_if_made()
        .and_then(|request| request.shared_resource_request())
        .map_or(core::ptr::null_mut(), |request| request.cell().as_ptr())
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-naturalwidth
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_image_natural_width(img: EntryNode<'_>) -> u32 {
    let (main_thread, img) = img.enter();
    natural_width(&main_thread, img)
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-naturalheight
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_image_natural_height(img: EntryNode<'_>) -> u32 {
    let (main_thread, img) = img.enter();
    natural_height(&main_thread, img)
}

/// https://html.spec.whatwg.org/multipage/images.html#use-srcset-or-picture
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_image_uses_srcset_or_picture(img: EntryNode<'_>) -> bool {
    let (main_thread, img) = img.enter();
    uses_srcset_or_picture(&main_thread, img)
}

/// The map element the img element `img` is associated with, or none.
/// https://html.spec.whatwg.org/multipage/image-maps.html#image-map-processing-model
pub(crate) fn associated_map_element(main_thread: &MainThread<'_>, img: NodeRef) -> Option<NodeRef> {
    // If an img element has a usemap attribute specified, user agents must process it as follows:
    let usemap = attribute(img.read(main_thread).as_element()?, ak::fly_string_raw!("usemap"))?;

    // OPTIMIZATION: Resolving the map element walks the entire tree, so the result is cached until the DOM changes.
    let image = image_of(img);
    let version = crate::dom::tree_version::dom_tree_version(img) + 1;
    if image.core.associated_map_dom_tree_version.get() == version {
        // SAFETY: The img element traces the map element it holds, which keeps it alive.
        return image
            .core
            .associated_map
            .get()
            .map(|map| unsafe { NodeRef::from_pointer(map) });
    }

    // 1. Parse the attribute's value using the rules for parsing a hash-name reference to a map element, with the
    //    element as the context node. This will return either an element (the map) or null.
    // 2. If that returned null, then return. The image is not associated with an image map after all.
    // NB: Step 3 is performed when the image's areas are published for hit testing, and the Rust
    //     ImageMapAreaColumn::area_for_point() answers which of them a pointing device interacts with.
    let map = parse_a_hash_name_reference_to_a_map_element(main_thread, usemap.units(), img);
    image.core.associated_map.set(map.map(NodeRef::pointer));
    image.core.associated_map_dom_tree_version.set(version);
    map
}

/// Forgets the map element the img element `img` was found to be associated with, as it moves to another document.
pub(super) fn forget_associated_map_element(img: NodeRef) {
    let image = image_of(img);
    image.core.associated_map.set(None);
    image.core.associated_map_dom_tree_version.set(0);
}

/// The map element that is an ancestor of the area element `area`, if any.
fn map_of_area(area: NodeRef) -> Option<NodeRef> {
    core::iter::successors(area.parent(), |node| node.parent())
        .find(|node| node.class_id() == NodeClassId::HTMLMapElement)
}

/// The first img element after `after`, or from `root` where that is none, in tree order in the tree of `root`, that is
/// associated with the map element `map`, or none.
fn next_image_associated_with_map(
    main_thread: &MainThread<'_>,
    map: NodeRef,
    root: NodeRef,
    after: Option<NodeRef>,
) -> Option<NodeRef> {
    let mut node = match after {
        Some(after) => after.next_in_subtree(root),
        None => Some(root),
    };
    while let Some(current) = node {
        if current.class_id() == NodeClassId::HTMLImageElement
            && associated_map_element(main_thread, current) == Some(map)
        {
            return Some(current);
        }
        node = current.next_in_subtree(root);
    }
    None
}

/// The first img element in the tree of the map element that is an ancestor of the area element `area`, in tree order,
/// that is associated with that map element and for which `predicate` holds, or none.
pub(crate) fn first_image_associated_with_area(
    main_thread: &MainThread<'_>,
    area: NodeRef,
    mut predicate: impl FnMut(NodeRef) -> bool,
) -> Option<NodeRef> {
    let map = map_of_area(area)?;
    let root = map.root();
    let mut image = next_image_associated_with_map(main_thread, map, root, None);
    while let Some(current) = image {
        if predicate(current) {
            return Some(current);
        }
        image = next_image_associated_with_map(main_thread, map, root, Some(current));
    }
    None
}

/// https://html.spec.whatwg.org/multipage/interaction.html#focusable-area
pub(crate) fn area_has_rendered_associated_image(main_thread: &mut MainThread<'_>, area: NodeRef) -> bool {
    let Some(map) = map_of_area(area) else {
        return false;
    };
    let root = map.root();
    let mut image = next_image_associated_with_map(main_thread, map, root, None);
    while let Some(current) = image {
        // The shapes of area elements in an image map associated with an img element that is being rendered and is
        // not inert.
        // NB: Elements whose boxes are not visible cannot be focused, and neither can the shapes over them.
        if crate::dom::element_visibility::is_being_rendered(main_thread, current)
            && crate::html::focus::is_visible_for_focus(main_thread, current)
            && !crate::html::focus::is_inert(current)
        {
            return true;
        }
        image = next_image_associated_with_map(main_thread, map, root, Some(current));
    }
    false
}

/// No img element is associated with the map of the area element, or the document has no layout node arena.
pub const AREA_IMAGES_NONE: u8 = 0;
/// The document repaints, and records its display list again for none of the img elements.
pub const AREA_IMAGES_REPAINT_DOCUMENT: u8 = 1;
/// The document repaints, and records its paint commands and hit test list again.
pub const AREA_IMAGES_RECORD_DISPLAY_LIST: u8 = 2;

/// Marks the box of each img element associated with the map element that is an ancestor of the area element `area`
/// to paint and be hit-tested again, in the document whose layout node arena has the host `host`, and answers how the
/// document repaints for them: an AREA_IMAGES_* value.
///
/// # Safety
///
/// The area element must be live, `host` must be the host of the layout node arena of its document, and the call must
/// be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_mark_boxes_of_images_associated_with_area(
    area: EntryNode<'_>,
    host: &crate::render_state::DocumentHost,
) -> u8 {
    let (main_thread, area) = area.enter();
    let marks = crate::layout::tree_update_marks::FfiBoxMarks {
        repaint: true,
        repaint_hit_testing: true,
        ..Default::default()
    };
    let mut repaint = AREA_IMAGES_NONE;
    first_image_associated_with_area(&main_thread, area, |img| {
        // NB: An img element the style mirror has not named has no box to mark.
        let core = img.read(&main_thread).core();
        let Some(style_node) = core.style_node_id() else {
            return false;
        };
        // The node is marked whether or not the host knows of a box for it: a frame in flight may have built one.
        crate::layout::tree_update_marks::render_state_mark_node_box(host, style_node.raw(), marks);
        repaint = repaint.max(if core.has_layout_box() {
            AREA_IMAGES_RECORD_DISPLAY_LIST
        } else {
            AREA_IMAGES_REPAINT_DOCUMENT
        });
        false
    });
    repaint
}
