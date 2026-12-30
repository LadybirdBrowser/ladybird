/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The shared resource requests of documents: the fetch of an image that the img elements, the CSS images and the
//! other users of a document that ask for the same resource share, its state, and the callbacks of its users.
//!
//! The document keeps the requests that can be shared, by what a fetch needs to have in common with another to share
//! its resource. C++ decodes an SVG image, and tells the request here how that ended.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::HashMap;
use std::rc::Rc;

use ak::Utf16String;
use libcore_rust::anonymous_buffer::AnonymousBuffer;
use libfetch_rust::infrastructure::http::request::{CredentialsMode, Mode, ServiceWorkersMode};
use libimagedecoderclient_rust::client::{DecodeFailure, DecodedImage, share_encoded_data};
use libimagedecoderclient_rust::image::IntSize;
use libjs_rust::api::{
    CellRoot, EmbedderCell, EmbedderClass, EmbedderValue, ForeignCellSlot, Gc, GcRefCell, GcWeak, Trace, Value,
    Visitor, Vm,
};
use liburl_rust::url::percent_decode_bytes;
use liburl_rust::{RustUrl, Url};
use libwebcommon_rust::fetch::mime::extract_mime_type;
use libwebcommon_rust::mime_sniff::resource::{SniffingContext, sniff};
use libwebcommon_rust::referrer_policy::ReferrerPolicy;

use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::document_load_event_delayer::DocumentLoadEventDelayer;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_class::NodeClassId;
use libweb_rust::dom::node_core::DocumentCell;
use libweb_rust::html::available_images::{next_cache_touch_serial, prune_available_images, prune_images_to_limits};
use libweb_rust::html::bitmap_image::MINIMUM_DISCARDABLE_FRAME_SIZE;
use libweb_rust::html::decoded_image::{
    DecodedImageDataRef, SHARED_RESOURCE_REQUEST_FACTS_OFFSET, SHARED_RESOURCE_REQUEST_FACTS_STATE_OFFSET,
    SHARED_RESOURCE_REQUEST_STATE_FETCHING, SHARED_RESOURCE_REQUEST_STATE_NEW,
};
use libweb_rust::html::image::{CORS_SETTING_ANONYMOUS, CORS_SETTING_NO_CORS, image_decode_facts};
use libweb_rust::html::image_hooks::{ImageElementFetchEnd, SharedResourceRequestHooks};
use libweb_rust::html::image_provider::{SharedResourceRequestRef, image_fetch_ended};
use libweb_rust::image_decoder;

use crate::bindings::cpp_cell::{CppCell, LentCppCell, WeakCppCell, cpp_class};
use crate::bindings::dom_node::DomNode;
use crate::bindings::promise::OnceSteps;
use crate::bindings::world::on_main_thread;
use crate::css::image_resources::image_data_shown_by_css;
use crate::dom::document::{CppDocument, document_of};
use crate::dom::element::CppElement;
use crate::fetch::body::{ProcessBody, fully_read};
use crate::fetch::fetching::{
    BodyIntent, FetchAlgorithms, ProcessResponse, ProcessResponseSteps, UseParallelQueue, fetch,
};
use crate::fetch::infrastructure::fetch_controller::CppFetchController;
use crate::fetch::infrastructure::http::bodies::CppBody;
use crate::fetch::infrastructure::http::requests::{
    CppRequest, Destination, InfrastructureRequest, InitiatorType, materialize,
};
use crate::fetch::infrastructure::http::response_view::{CppResponseView, ResponseFields};
use crate::html::cors_setting_attribute::CORSSettingAttribute;
use crate::html::decoded_image_data::create_from_decoded_image;
use crate::html::fetch_client::FetchClient;
use crate::html::fetching::create_a_potential_cors_request;

unsafe extern "C" {
    fn web_resource_loader_is_initialized() -> bool;
    /// Begins the rendering pending operation of the decode of the image of the request.
    fn web_page_begin_rendering_pending_image_decode(request: *mut c_void, document: *mut c_void);
    /// Ends the rendering pending operation of the request, if it has one.
    fn web_page_end_rendering_pending_operation(request: *mut c_void);
    /// Writes the size of the viewport of the document in device pixels, and answers whether it has one that is not empty.
    fn web_html_document_viewport_size_in_device_pixels(document: *mut c_void, size: &mut IntSize) -> bool;
    /// Decodes the SVG image at `url` whose file has the bytes, and calls
    /// web_rust_shared_resource_request_svg_decoded() once it did, unless the request was collected by then.
    fn web_svg_decode_image_of_shared_resource_request(
        request: *mut c_void,
        document: *mut c_void,
        url: &RustUrl,
        bytes: ak::Span<'_, u8>,
        is_cors_cross_origin: bool,
    );
}

/// How much decoded image data without clients a document keeps in its shared resource requests and in its list of
/// available images each, in bytes and in images.
const DECODED_IMAGE_CACHE_LIMIT: usize = 8 * 1024 * 1024;
const DECODED_IMAGE_CACHE_COUNT_LIMIT: usize = 96;

/// What tells the shared resource requests of a document apart.
// NB: Only requests with the same mode, credentials mode, integrity metadata and referrer policy share a resource. The
//     origin is the same for every request of a document.
#[derive(PartialEq, Eq, Hash)]
struct Key {
    url: Url,
    mode: Mode,
    credentials_mode: CredentialsMode,
    integrity_metadata: Utf16String,
    referrer_policy: ReferrerPolicy,
}

impl Key {
    fn new(url: Url, mode: Mode, credentials_mode: CredentialsMode) -> Self {
        Self {
            url,
            mode,
            credentials_mode,
            integrity_metadata: Utf16String::default(),
            referrer_policy: ReferrerPolicy::EmptyString,
        }
    }
}

/// The state of a request.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum State {
    New = SHARED_RESOURCE_REQUEST_STATE_NEW,
    Fetching = SHARED_RESOURCE_REQUEST_STATE_FETCHING,
    Finished,
    Failed,
    Stopped,
}

/// What libweb_rust reads of a request, at the start of it: see SharedResourceRequestRef.
#[repr(C)]
struct SharedResourceRequestFacts {
    /// The HTML::DecodedImageData of the resource, once it is decoded.
    image_data: ForeignCellSlot,
    state: Cell<State>,
}

const _: () = assert!(
    EmbedderCell::<SharedResourceRequest>::VALUE_OFFSET + core::mem::offset_of!(SharedResourceRequest, facts)
        == SHARED_RESOURCE_REQUEST_FACTS_OFFSET
);
const _: () =
    assert!(core::mem::offset_of!(SharedResourceRequestFacts, state) == SHARED_RESOURCE_REQUEST_FACTS_STATE_OFFSET);

/// What a user does with the pixels of the image that it waits for. A large still image is only decoded before its users
/// learn that it loaded if one of them reads its pixels, which it may do right then. Otherwise, the image is decoded once
/// a recording draws it, as it does near the viewport.
#[derive(Clone, Copy, Trace)]
pub(crate) enum PixelUse {
    Drawn,
    Read,
    /// The user is an img element. Script loads an image into one outside of a document to read its pixels, or to show
    /// them the moment it inserts the element.
    ReadUnlessConnected(DomNode),
}

/// The callbacks of a user that waits for the fetch.
#[derive(Trace)]
struct Callbacks {
    /// Zero once nothing waits for these callbacks anymore.
    id: u64,
    pixel_use: PixelUse,
    delays_load_event: bool,
    on_finish: Option<OnceSteps>,
    on_fail: Option<OnceSteps>,
    on_stop: Option<OnceSteps>,
}

#[repr(C)]
pub(crate) struct SharedResourceRequest {
    // NB: The first field, at SHARED_RESOURCE_REQUEST_FACTS_OFFSET, so that libweb_rust reads it.
    facts: SharedResourceRequestFacts,
    document: CppDocument,
    key: Rc<Key>,
    /// The essence of the MIME type of the image, once it is known.
    image_mime_type: RefCell<Option<String>>,
    /// The serial of the last use of the request, which tells which request the document used least recently.
    cache_touch_serial: Cell<u64>,
    fetch_controller: GcRefCell<Option<CppFetchController>>,
    callbacks: GcRefCell<Vec<Callbacks>>,
    next_callbacks_id: Cell<u64>,
    /// Set once a user waits for the fetch without callbacks.
    fetch_has_user_without_callbacks: Cell<bool>,
    /// Released as the request is destroyed, after the collector cleared the weak pointer of the delayer to its
    /// document if the document died with the request. While the request is in the shared resource requests of
    /// its document, the document keeps it alive, so the document may be finalized already as the request is.
    load_event_delayer: RefCell<Option<DocumentLoadEventDelayer>>,
}

// SAFETY: Visits every cell that the request keeps alive: its image data, its document, its fetch controller and the
//         callbacks of its users.
unsafe impl Trace for SharedResourceRequest {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.facts.image_data.trace(visitor);
        self.document.trace(visitor);
        self.fetch_controller.trace(visitor);
        self.callbacks.trace(visitor);
    }
}

unsafe extern "C" fn finalize(cell: *mut c_void) {
    // SAFETY: LibGC passes a request that it found dead, while it is still intact.
    unsafe { web_page_end_rendering_pending_operation(cell) };
}

static SHARED_RESOURCE_REQUEST_CLASS: EmbedderClass<SharedResourceRequest> =
    EmbedderClass::new("SharedResourceRequest").with_finalize(finalize);

impl EmbedderValue for SharedResourceRequest {
    const CLASS: &'static EmbedderClass<Self> = &SHARED_RESOURCE_REQUEST_CLASS;
}

pub(crate) type RequestRef = Gc<EmbedderCell<SharedResourceRequest>>;

/// The shared resource requests of a document, which the document holds.
// NB: The page picks the URLs, so the hasher is seeded.
#[derive(Default)]
struct RequestsByKey(HashMap<Rc<Key>, RequestRef, foldhash::quality::RandomState>);

// SAFETY: Visits every request. The keys hold no cells.
unsafe impl Trace for RequestsByKey {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        for request in self.0.values() {
            request.trace(visitor);
        }
    }
}

#[derive(Trace)]
struct SharedResourceRequests(GcRefCell<RequestsByKey>);

static SHARED_RESOURCE_REQUESTS_CLASS: EmbedderClass<SharedResourceRequests> =
    EmbedderClass::new("SharedResourceRequests");

impl EmbedderValue for SharedResourceRequests {
    const CLASS: &'static EmbedderClass<Self> = &SHARED_RESOURCE_REQUESTS_CLASS;
}

/// The requests of the document, unless it never had one.
fn requests_of(document: &CppDocument) -> Option<Gc<EmbedderCell<SharedResourceRequests>>> {
    // SAFETY: The cell is of the class.
    unsafe { document.embedder_cell(DocumentCell::SharedResourceRequests) }
}

fn ensure_requests_of(vm: &Vm, document: &CppDocument) -> Gc<EmbedderCell<SharedResourceRequests>> {
    requests_of(document).unwrap_or_else(|| {
        let requests = SHARED_RESOURCE_REQUESTS_CLASS
            .allocate(vm, |_| SharedResourceRequests(GcRefCell::new(RequestsByKey::default())));
        // SAFETY: The cell is of the class.
        unsafe { document.set_embedder_cell(DocumentCell::SharedResourceRequests, requests) };
        requests
    })
}

/// Calls `callback` for each of the shared resource requests of the document, in no particular order. It must not add or
/// remove requests.
pub(crate) fn for_each_shared_resource_request_of(document: &CppDocument, mut callback: impl FnMut(RequestRef)) {
    if let Some(requests) = requests_of(document) {
        for &request in requests.0.borrow().0.values() {
            callback(request);
        }
    }
}

/// The request of the document for the key, which is made if the document has none.
fn get_or_create(vm: &Vm, document: &CppDocument, key: Key) -> RequestRef {
    let requests = ensure_requests_of(vm, document);
    if let Some(&request) = requests.0.borrow().0.get(&key) {
        request.cache_touch_serial.set(next_cache_touch_serial());
        return request;
    }
    let key = Rc::new(key);
    let request = SharedResourceRequest::create(vm, document, key.clone());
    requests.0.borrow_mut(vm).0.insert(key, request);
    request
}

/// The request of the document for the resource that `request` fetches, which is made if the document has none.
pub(crate) fn get_or_create_for_request(
    vm: &Vm,
    document: &CppDocument,
    request: &InfrastructureRequest,
) -> RequestRef {
    let key = Key {
        integrity_metadata: request.integrity_metadata.clone(),
        referrer_policy: request.referrer_policy,
        ..Key::new(request.url().clone(), request.mode, request.credentials_mode)
    };
    get_or_create(vm, document, key)
}

/// The request of the document for `url` with the crossorigin state `cors_setting`, which is made if the document has
/// none.
fn shared_resource_request_for_url(document: &NodeCell, url: &Url, cors_setting: u8) -> SharedResourceRequestRef {
    let vm = Vm::of_this_thread();
    let mode = if cors_setting == CORS_SETTING_NO_CORS {
        Mode::NoCors
    } else {
        Mode::Cors
    };
    let credentials_mode = if cors_setting == CORS_SETTING_ANONYMOUS {
        CredentialsMode::SameOrigin
    } else {
        CredentialsMode::Include
    };
    let key = Key::new(url.clone(), mode, credentials_mode);
    ref_to_request(get_or_create(vm, &document_of(vm, document), key))
}

/// Whether the document still has `request` as the one for its key, which a request that decodes an image from the body
/// of a response never is.
fn is_shared_resource_request_of_document(document: &NodeCell, request: SharedResourceRequestRef) -> bool {
    let request = request_from_ref(request);
    requests_of(&document_of(Vm::of_this_thread(), document))
        .is_some_and(|requests| requests.0.borrow().0.get(&request.key) == Some(&request))
}

/// Removes the least recently used images without clients from the shared resource requests of the document and from
/// its list of available images, until what is left fits the limits.
pub(crate) fn prune_image_caches(vm: &Vm, document: &CppDocument) {
    if let Some(requests) = requests_of(document) {
        // NB: The image data the CSS image resources show is collected once, for every request the prune asks about.
        let shown_by_css = image_data_shown_by_css(document);
        prune_images_to_limits(
            &mut requests.0.borrow_mut(vm).0,
            DECODED_IMAGE_CACHE_LIMIT,
            DECODED_IMAGE_CACHE_COUNT_LIMIT,
            |request| {
                request
                    .image_data()
                    .filter(|image_data| !shown_by_css.contains(&image_data.cell()))
            },
            |request| request.cache_touch_serial.get(),
        );
    }
    prune_available_images(
        on_main_thread(vm),
        document.cell(),
        DECODED_IMAGE_CACHE_LIMIT,
        DECODED_IMAGE_CACHE_COUNT_LIMIT,
    );
}

fn prune_image_caches_of(document: &NodeCell) {
    let vm = Vm::of_this_thread();
    prune_image_caches(vm, &document_of(vm, document));
}

impl SharedResourceRequest {
    fn create(vm: &Vm, document: &CppDocument, key: Rc<Key>) -> RequestRef {
        SHARED_RESOURCE_REQUEST_CLASS.allocate(vm, |_| Self {
            facts: SharedResourceRequestFacts {
                image_data: ForeignCellSlot::empty(),
                state: Cell::new(State::New),
            },
            document: document.clone(),
            key,
            image_mime_type: RefCell::new(None),
            cache_touch_serial: Cell::new(next_cache_touch_serial()),
            fetch_controller: GcRefCell::new(None),
            callbacks: GcRefCell::new(Vec::new()),
            next_callbacks_id: Cell::new(1),
            fetch_has_user_without_callbacks: Cell::new(false),
            load_event_delayer: RefCell::new(None),
        })
    }

    pub(crate) fn url(&self) -> &Url {
        &self.key.url
    }

    fn state(&self) -> State {
        self.facts.state.get()
    }

    pub(crate) fn needs_fetching(&self) -> bool {
        self.state() == State::New
    }

    pub(crate) fn is_fetching(&self) -> bool {
        self.state() == State::Fetching
    }

    /// Whether the fetch of the request was stopped, so that it never loads the resource.
    pub(crate) fn is_stopped(&self) -> bool {
        self.state() == State::Stopped
    }

    /// The image data of the resource, once it is decoded.
    pub(crate) fn image_data(&self) -> Option<DecodedImageDataRef> {
        // SAFETY: The request keeps its image data alive.
        self.facts
            .image_data
            .get()
            .map(|image_data| unsafe { DecodedImageDataRef::from_cell(image_data) })
    }

    fn delay_load_event(&self) {
        let mut delayer = self.load_event_delayer.borrow_mut();
        if delayer.is_none() {
            // SAFETY: The request keeps its document alive.
            let load_event_delayer =
                unsafe { DocumentLoadEventDelayer::for_document_cell(NonNull::from(self.document.cell()).cast()) };
            *delayer = Some(load_event_delayer);
        }
    }

    fn stop_delaying_load_event(&self) {
        let delayer = self.load_event_delayer.borrow_mut().take();
        drop(delayer);
    }

    fn add_callbacks(
        &self,
        vm: &Vm,
        on_finish: Option<OnceSteps>,
        on_fail: Option<OnceSteps>,
        on_stop: Option<OnceSteps>,
        pixel_use: PixelUse,
        delays_load_event: bool,
    ) -> u64 {
        let steps = match self.state() {
            State::Finished => on_finish,
            State::Failed => on_fail,
            State::Stopped => on_stop,
            State::New | State::Fetching => {
                let id = self.next_callbacks_id.get();
                self.next_callbacks_id.set(id + 1);
                self.callbacks.borrow_mut(vm).push(Callbacks {
                    id,
                    pixel_use,
                    delays_load_event,
                    on_finish,
                    on_fail,
                    on_stop,
                });

                // NB: The fetch may have stopped delaying the load event because nothing waited for it, but now
                //     something does.
                if self.state() == State::Fetching && delays_load_event {
                    self.delay_load_event();
                }
                return id;
            }
        };
        if let Some(steps) = steps {
            steps.run(vm);
        }
        0
    }

    fn remove_callbacks(&self, vm: &Vm, id: u64) {
        // NB: The callbacks are only invoked once the request is no longer new or fetching. A callback that is being
        //     invoked can get here, and the invocation goes on over the callbacks, so then only mark the entry as no
        //     longer waiting, and skip it when invoking the callbacks.
        {
            let mut callbacks = self.callbacks.borrow_mut(vm);
            if matches!(self.state(), State::New | State::Fetching) {
                if let Some(index) = callbacks.iter().position(|callbacks| callbacks.id == id) {
                    callbacks.remove(index);
                }
            } else {
                for callbacks in callbacks.iter_mut().filter(|callbacks| callbacks.id == id) {
                    callbacks.id = 0;
                }
            }
        }

        // NB: The fetch keeps going so that its result can still be cached, but once nothing waits for it anymore, it
        //     must not keep delaying the load event of the document.
        let nothing_waits = self
            .callbacks
            .borrow()
            .iter()
            .all(|callbacks| callbacks.id == 0 || !callbacks.delays_load_event);
        if self.state() == State::Fetching && nothing_waits && !self.fetch_has_user_without_callbacks.get() {
            self.stop_delaying_load_event();
        }
    }

    /// Whether a user that waits for the fetch reads the pixels of the image.
    fn has_user_that_reads_pixels(&self, vm: &Vm) -> bool {
        self.callbacks
            .borrow()
            .iter()
            .filter(|callbacks| callbacks.id != 0)
            .any(|callbacks| match callbacks.pixel_use {
                PixelUse::Drawn => false,
                PixelUse::Read => true,
                PixelUse::ReadUnlessConnected(image) => !dom_bindings::is_connected(on_main_thread(vm), image.cell()),
            })
    }

    /// Records a user that waits for the fetch without callbacks, so that the fetch delays the load event for it.
    pub(crate) fn wait_without_callbacks(&self) {
        self.fetch_has_user_without_callbacks.set(true);
        if self.state() == State::Fetching {
            self.delay_load_event();
        }
    }

    fn will_fetch(&self) {
        assert!(self.state() == State::New, "only a new request is fetched");
        self.facts.state.set(State::Fetching);
        // NB: A user that waits for the fetch decides if the fetch delays the load event; a lazy image's callbacks
        //     don't.
        let some_waiter_delays = self
            .callbacks
            .borrow()
            .iter()
            .any(|callbacks| callbacks.id != 0 && callbacks.delays_load_event);
        if self.fetch_has_user_without_callbacks.get() || some_waiter_delays {
            self.delay_load_event();
        }
    }

    /// Fetches the resource of the new request with `fetch_request`.
    pub(crate) fn fetch_resource(this: RequestRef, vm: &Vm, fetch_request: &CppRequest) {
        // NB: A utility that parses a document without a resource loader has nothing to fetch with.
        // SAFETY: This only reads whether the process has a resource loader.
        if !unsafe { web_resource_loader_is_initialized() } {
            Self::did_fail(this, vm);
            return;
        }

        let settings = this.document.relevant_settings_object();
        let weak_this = GcWeak::new(vm.heap(), this);
        let process_response = ProcessImageResponse {
            request: weak_this.clone(),
            url: fetch_request.parsed_url(),
        };
        this.will_fetch();
        let algorithms = FetchAlgorithms {
            body_intent: BodyIntent::DeliverStreamToConsumerAgent,
            process_response: Some(ProcessResponseSteps::new(vm, process_response)),
            process_response_consume_body: None,
        };
        let controller = fetch(&settings, fetch_request, &algorithms, UseParallelQueue::No);
        controller.set_stop_steps(vm, weak_this, |vm, request| {
            if let Some(request) = request.get() {
                Self::did_stop(request, vm);
            }
        });
        // NB: A fetch that ended before fetch() returned keeps no controller.
        if this.is_fetching() {
            *this.fetch_controller.borrow_mut(vm) = Some(controller);
        }
    }

    /// Decodes the image whose file, which was fetched from `url`, has the bytes, and ends the fetch with it.
    fn did_fetch(this: RequestRef, vm: &Vm, url: &Url, is_svg_image: bool, data: &[u8], is_cors_cross_origin: bool) {
        // SAFETY: The request and its document are live.
        unsafe { web_page_begin_rendering_pending_image_decode(this.as_ptr().cast(), this.document.as_ptr()) };
        // AD-HOC: At this point, things gets very ad-hoc.
        // FIXME: Bring this closer to spec.

        if is_svg_image {
            *this.image_mime_type.borrow_mut() = Some("image/svg+xml".to_owned());
            // SAFETY: The request and its document are live, and the URL and the bytes are lent for the call.
            unsafe {
                web_svg_decode_image_of_shared_resource_request(
                    this.as_ptr().cast(),
                    this.document.as_ptr(),
                    &RustUrl::from_url(url),
                    ak::Span::new(data),
                    is_cors_cross_origin,
                );
            }
            return;
        }

        // NB: The image's own bytes are a better source than the server's claim, which is often missing or wrong.
        //     Formats that sniffing does not know keep the claimed type.
        let sniffed_type = sniff(data, SniffingContext::Image, "", None, false);
        if sniffed_type.essence().is_image() {
            *this.image_mime_type.borrow_mut() = Some(sniffed_type.essence().to_string());
        }

        Self::decode_image(this, vm, share_encoded_data(data), is_cors_cross_origin);
    }

    /// Has a raster image decoded from the encoded data, which a still image keeps, so that it can be decoded again.
    fn decode_image(this: RequestRef, vm: &Vm, encoded_data: AnonymousBuffer, is_cors_cross_origin: bool) {
        let document = &this.document;
        // NB: The images of the document of an SVG image are decoded at full size, see create_from_decoded_image(). Others are
        //     decoded for the viewport at first, which a raster image is seldom drawn larger than. The draws of an image have it
        //     decoded at a larger size where they need one.
        let is_decoded_svg = document.is_decoded_svg();
        let ideal_size = (!is_decoded_svg).then(|| viewport_size_of(document)).flatten();
        // NB: A large still image that is only drawn is decoded once a recording draws it, as it does near the viewport. Nothing
        //     tells how the document of an SVG image draws its images, though.
        let leaves_out_large_frame = !is_decoded_svg && !this.has_user_that_reads_pixels(vm);
        let still_frame_byte_limit = leaves_out_large_frame.then_some(MINIMUM_DISCARDABLE_FRAME_SIZE as u64);

        let encoded_data_for_decoder = encoded_data.share();
        let request = CellRoot::new(this);
        let on_decoded = move |image: Result<DecodedImage, DecodeFailure>| {
            let vm = Vm::of_this_thread();
            let this = request.cell();
            // NB: Script can have taken the image out of its document meanwhile, and may read its pixels once it loads.
            if image.as_ref().is_ok_and(|image| image.first_frame.is_none()) && this.has_user_that_reads_pixels(vm) {
                Self::decode_image(this, vm, encoded_data, is_cors_cross_origin);
                return;
            }
            let image_data = image
                .ok()
                .and_then(|image| create_from_decoded_image(vm, &this.document, image, encoded_data, ideal_size));
            match image_data {
                Some(image_data) => Self::did_load(this, vm, image_data, is_cors_cross_origin),
                None => Self::did_fail(this, vm),
            }
        };
        image_decoder::decode_image(
            encoded_data_for_decoder,
            ideal_size,
            still_frame_byte_limit,
            true,
            on_decoded,
        );
    }

    fn did_load(this: RequestRef, vm: &Vm, image_data: DecodedImageDataRef, is_cors_cross_origin: bool) {
        image_data.facts().is_cors_cross_origin.set(is_cors_cross_origin);
        // SAFETY: The image data is live.
        unsafe { this.facts.image_data.set(Some(image_data.cell())) };
        Self::end_fetch(this, vm, State::Finished, |callbacks| callbacks.on_finish.as_ref());
        prune_image_caches(vm, &this.document);
    }

    fn did_fail(this: RequestRef, vm: &Vm) {
        Self::end_fetch(this, vm, State::Failed, |callbacks| callbacks.on_fail.as_ref());
    }

    /// Ends a fetch that was stopped. Does nothing unless the request is fetching.
    ///
    /// NB: A stopped fetch never responds, so nothing waits on it anymore, and a later request for the URL fetches it
    ///     again.
    fn did_stop(this: RequestRef, vm: &Vm) {
        if !this.is_fetching() {
            return;
        }
        if let Some(requests) = requests_of(&this.document) {
            let requests = &mut requests.0.borrow_mut(vm).0;
            if requests.get(&this.key) == Some(&this) {
                requests.remove(&this.key);
            }
        }
        Self::end_fetch(this, vm, State::Stopped, |callbacks| callbacks.on_stop.as_ref());
    }

    /// Ends the fetch in `state`, and calls the callbacks of the users that still wait for it that `select` picks.
    fn end_fetch(this: RequestRef, vm: &Vm, state: State, select: fn(&Callbacks) -> Option<&OnceSteps>) {
        // SAFETY: The cell is a live request.
        unsafe { web_page_end_rendering_pending_operation(this.as_ptr().cast()) };
        this.facts.state.set(state);
        this.stop_delaying_load_event();
        this.fetch_controller.borrow_mut(vm).take();

        // NB: A callback can mark the callbacks after it as no longer waiting, so each is looked at as it is reached.
        let mut index = 0;
        loop {
            let steps = {
                let callbacks = this.callbacks.borrow();
                let Some(callbacks) = callbacks.get(index) else {
                    break;
                };
                (callbacks.id != 0).then(|| select(callbacks).copied()).flatten()
            };
            if let Some(steps) = steps {
                steps.run(vm);
            }
            index += 1;
        }
        this.callbacks.borrow_mut(vm).clear();
    }
}

fn viewport_size_of(document: &CppDocument) -> Option<IntSize> {
    let mut size = IntSize::default();
    // SAFETY: The document is live.
    let has_size = unsafe { web_html_document_viewport_size_in_device_pixels(document.as_ptr(), &mut size) };
    has_size.then_some(size)
}

/// What processes the response of the fetch of a request.
#[derive(Trace)]
struct ProcessImageResponse {
    request: GcWeak<EmbedderCell<SharedResourceRequest>>,
    /// The URL of the request that was fetched.
    #[gc(untraced)]
    url: Url,
}

impl ProcessResponse for ProcessImageResponse {
    fn process_response(&self, vm: &Vm, response: &CppResponseView) {
        let Some(request) = self.request.get() else {
            return;
        };
        let is_cors_cross_origin = response.describe_without_body().is_cors_cross_origin();

        // FIXME: If the response is CORS cross-origin, we must use its internal response to query any of its data. See:
        //        https://github.com/whatwg/html/issues/9355
        let response = response.unsafe_response();
        let Some(body) = response.body() else {
            return SharedResourceRequest::did_fail(request, vm);
        };
        let steps = ProcessImageBody {
            request: self.request.clone(),
            request_url: self.url.clone(),
            response: response.describe_without_body(),
            is_cors_cross_origin,
        };
        let realm = request.document.relevant_settings_object().realm();
        fully_read(vm, realm, &body, steps, realm);
    }
}

/// What processes the body of the response of the fetch of a request.
#[derive(Trace)]
struct ProcessImageBody {
    request: GcWeak<EmbedderCell<SharedResourceRequest>>,
    #[gc(untraced)]
    request_url: Url,
    #[gc(untraced)]
    response: ResponseFields,
    is_cors_cross_origin: bool,
}

impl ProcessBody for ProcessImageBody {
    fn process_body(&self, vm: &Vm, data: Vec<u8>) {
        let Some(request) = self.request.get() else {
            return;
        };
        let mime_type = extract_mime_type(&*self.response.header_list.borrow());
        let is_svg_image = match &mime_type {
            Some(mime_type) => mime_type.essence().is("image/svg+xml"),
            None => file_name_ends_with(&self.request_url, b".svg"),
        };
        if let Some(mime_type) = mime_type {
            *request.image_mime_type.borrow_mut() = Some(mime_type.essence().to_string());
        }
        let url = self.response.url().unwrap_or(&self.request_url);
        SharedResourceRequest::did_fetch(request, vm, url, is_svg_image, &data, self.is_cors_cross_origin);
    }

    fn process_body_error(&self, vm: &Vm, _: Value) {
        if let Some(request) = self.request.get() {
            SharedResourceRequest::did_fail(request, vm);
        }
    }
}

fn file_name_ends_with(url: &Url, suffix: &[u8]) -> bool {
    url.path_segments()
        .last()
        .is_some_and(|name| percent_decode_bytes(name.as_bytes()).ends_with(suffix))
}

/// What processes the body of a response that an element presents as an image without fetching it.
#[derive(Trace)]
struct ProcessImageResponseBody {
    request: GcWeak<EmbedderCell<SharedResourceRequest>>,
    is_cors_cross_origin: bool,
    /// What runs once reading the body has ended, whether or not that succeeded.
    on_body_read: Option<OnceSteps>,
}

impl ProcessBody for ProcessImageResponseBody {
    fn process_body(&self, vm: &Vm, data: Vec<u8>) {
        // NB: A document for an SVG image is an XML document, so this is never an SVG image.
        if let Some(request) = self.request.get() {
            SharedResourceRequest::did_fetch(request, vm, request.url(), false, &data, self.is_cors_cross_origin);
        }
        if let Some(steps) = self.on_body_read {
            steps.run(vm);
        }
    }

    fn process_body_error(&self, vm: &Vm, _: Value) {
        if let Some(request) = self.request.get() {
            SharedResourceRequest::did_fail(request, vm);
        }
        if let Some(steps) = self.on_body_read {
            steps.run(vm);
        }
    }
}

/// A private request that decodes a raster image from the body of a response, instead of fetching it. No fetch checks
/// this resource against the policies of the document, so it is only for the element that presents it, and
/// get_or_create() never returns it.
pub(crate) fn create_from_image_response_body(
    vm: &Vm,
    document: &CppDocument,
    url: Url,
    body: &CppBody,
    is_cors_cross_origin: bool,
    on_body_read: Option<OnceSteps>,
) -> SharedResourceRequestRef {
    let key = Rc::new(Key::new(url, Mode::NoCors, CredentialsMode::Include));
    let request = SharedResourceRequest::create(vm, document, key);
    // NB: The element that presents the image may start to wait for it only after the body has been read, so the
    //     request delays the load event from the start.
    request.facts.state.set(State::Fetching);
    request.delay_load_event();

    let steps = ProcessImageResponseBody {
        request: GcWeak::new(vm.heap(), request),
        is_cors_cross_origin,
        on_body_read,
    };
    let realm = document.relevant_settings_object().realm();
    fully_read(vm, realm, body, steps, realm);
    ref_to_request(request)
}

/// A request that decodes the image that `embed` presents from the body of `response`, or none if the cross-origin
/// resource policy of the response blocks it.
///
/// # Safety
///
/// `response` must be the live Fetch::Infrastructure::ResponseView of a response with a URL and a body.
unsafe fn create_request_from_embed_response(
    embed: &NodeCell,
    response: NonNull<c_void>,
) -> Option<SharedResourceRequestRef> {
    let vm = Vm::of_this_thread();
    let document = document_of(vm, embed);
    // SAFETY: Guaranteed by the caller.
    let response = unsafe { CppResponseView::from_raw(response.as_ptr()) };
    let fields = response.describe_without_body();
    let url = fields.url().expect("the response has a URL").clone();

    // NB: The setup fetch uses navigation mode, but the raster response is consumed as an image subresource, so it
    //     gets the cross-origin resource policy check of one.
    // https://fetch.spec.whatwg.org/#cross-origin-resource-policy-check
    if matches!(url.scheme(), "http" | "https")
        && response.is_blocked_by_cross_origin_resource_policy(&document.relevant_settings_object())
    {
        return None;
    }

    let body = response.body().expect("the response has a body");
    let is_cors_cross_origin = !document.origin().is_same_origin(&url.origin());
    let request = create_from_image_response_body(vm, &document, url, &body, is_cors_cross_origin, None);
    Some(request)
}

/// Ends a request created from a response body whose fetch was stopped or is no longer wanted, as that body will never
/// be read to its end. Does nothing once the request has finished.
fn stop_response_body_fetch(request: SharedResourceRequestRef) {
    SharedResourceRequest::did_stop(request_from_ref(request), Vm::of_this_thread());
}

/// Waits for the fetch of the image of `request` for `element`, which image_fetch_ended() then tells how it ended, and
/// starts the fetch if nothing has yet.
fn fetch_image(element: &NodeCell, request: SharedResourceRequestRef, fetch_id: u64) {
    let vm = Vm::of_this_thread();
    let request = request_from_ref(request);
    let class = DomNode::from(element).class_id();
    let is_video = class == NodeClassId::HTMLVideoElement;
    let steps_for = |fetch_end: ImageElementFetchEnd| {
        // NB: The request may outlive the interest of a video element in it, so its callbacks must not keep the element
        //     alive.
        let steps = if is_video {
            let element = WeakCppCell::new(vm, &CppCell::of_node(element));
            OnceSteps::new(
                vm,
                (element, (fetch_id, fetch_end)),
                |vm, (element, (fetch_id, fetch_end))| {
                    // SAFETY: A cell that the weak reference still has is the live element.
                    let element = element
                        .get()
                        .and_then(|element| unsafe { DomNode::from_ptr(element.as_ptr()) });
                    if let Some(element) = element {
                        image_fetch_ended(on_main_thread(vm), element.cell(), fetch_id, fetch_end);
                    }
                },
            )
        } else {
            let element = DomNode::from(element);
            OnceSteps::new(
                vm,
                (element, (fetch_id, fetch_end)),
                |vm, (element, (fetch_id, fetch_end))| {
                    image_fetch_ended(on_main_thread(vm), element.cell(), fetch_id, fetch_end);
                },
            )
        };
        Some(steps)
    };
    let pixel_use = if class == NodeClassId::SVGFEImageElement {
        PixelUse::Read
    } else {
        PixelUse::Drawn
    };
    // NB: A video element delays the load event itself, for as long as it waits for its poster frame.
    let delays_load_event = !is_video;
    add_callbacks(
        vm,
        request,
        steps_for(ImageElementFetchEnd::Loaded),
        steps_for(ImageElementFetchEnd::Failed),
        steps_for(ImageElementFetchEnd::Stopped),
        pixel_use,
        delays_load_event,
    );

    if !request.needs_fetching() {
        return;
    }
    let mut fetch_request =
        create_a_potential_cors_request(request.url(), Some(Destination::Image), CORSSettingAttribute::NoCORS);
    let settings = document_of(vm, element).relevant_settings_object();
    fetch_request.client = Some(FetchClient::SettingsObject(settings));
    match class {
        NodeClassId::HTMLInputElement => fetch_request.initiator_type = Some(InitiatorType::Input),
        NodeClassId::HTMLVideoElement => fetch_request.initiator_type = Some(InitiatorType::Video),
        NodeClassId::HTMLObjectElement => {
            // https://w3c.github.io/ServiceWorker/#handle-fetch
            // 8. If request's destination is either "embed" or "object", then:
            //    1. Return null.
            // NB: This request stands in for the element's own request, whose destination is "object", so no service
            //     worker handles it either.
            fetch_request.service_workers_mode = ServiceWorkersMode::None;
        }
        _ => {}
    }
    SharedResourceRequest::fetch_resource(request, vm, &materialize(&fetch_request));
}

pub(crate) fn request_from_ref(request: SharedResourceRequestRef) -> RequestRef {
    // SAFETY: The reference is to a live request.
    unsafe { Gc::from_non_null(request.cell().cast()) }
}

fn ref_to_request(request: RequestRef) -> SharedResourceRequestRef {
    // SAFETY: The cell is a live request.
    unsafe { SharedResourceRequestRef::from_cell(request.as_non_null().cast()) }
}

/// Removes the callbacks that add_callbacks() answered `id` for, after which the fetch no longer delays the load event
/// for them.
pub(crate) fn remove_callbacks(request: SharedResourceRequestRef, id: u64) {
    request_from_ref(request).remove_callbacks(Vm::of_this_thread(), id);
}

/// Adds the callbacks of a user that waits for the fetch of `request`, and answers the id that removes them, or 0 where
/// the fetch ended already, in which case the callback for how it ended has run.
pub(crate) fn add_callbacks(
    vm: &Vm,
    request: RequestRef,
    on_finish: Option<OnceSteps>,
    on_fail: Option<OnceSteps>,
    on_stop: Option<OnceSteps>,
    pixel_use: PixelUse,
    delays_load_event: bool,
) -> u64 {
    request.add_callbacks(vm, on_finish, on_fail, on_stop, pixel_use, delays_load_event)
}

/// What the elements that show the image of a shared resource request ask of it.
pub(crate) const HOOKS: SharedResourceRequestHooks = SharedResourceRequestHooks {
    for_url: shared_resource_request_for_url,
    is_of_document: is_shared_resource_request_of_document,
    fetch_image,
    remove_fetch_callbacks: remove_callbacks,
    create_from_embed_response: create_request_from_embed_response,
    stop_response_body_fetch,
    prune_image_caches: prune_image_caches_of,
};

/// Ends the fetch of the request with the decoded SVG image, or as failed where `image_data` is none.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_shared_resource_request_svg_decoded(
    request: &EmbedderCell<SharedResourceRequest>,
    image_data: Option<DecodedImageDataRef>,
    is_cors_cross_origin: bool,
) {
    let vm = Vm::of_this_thread();
    let request = Gc::from_ref(request);
    match image_data {
        Some(image_data) => SharedResourceRequest::did_load(request, vm, image_data, is_cors_cross_origin),
        None => SharedResourceRequest::did_fail(request, vm),
    }
}

/// The number of shared resource requests that the document has.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_shared_resource_requests_count(document: &LentCppCell<cpp_class::Document>) -> usize {
    requests_of(&CppDocument::from_lent(document)).map_or(0, |requests| requests.0.borrow().0.len())
}

/// Calls `steps` with `context`, and the URL and the MIME type, or an empty one while it is not known, of the image of
/// the current request of `image`, an img element, if it has one.
///
/// # Safety
///
/// `steps` must take `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_lend_current_image_resource(
    image: &LentCppCell<cpp_class::Element>,
    context: *mut c_void,
    steps: unsafe extern "C" fn(*mut c_void, &RustUrl, ak::Span<'_, u8>),
) {
    let image = CppElement::from_lent(image);
    let facts = image_decode_facts(image.on_main_thread(), image.cell());
    if let Some(request) = facts.shared_resource_request.map(request_from_ref) {
        let mime_type = request.image_mime_type.borrow();
        let mime_type = mime_type.as_deref().unwrap_or_default().as_bytes();
        // SAFETY: Guaranteed by the caller.
        unsafe { steps(context, &RustUrl::from_url(request.url()), ak::Span::new(mime_type)) };
    }
}
