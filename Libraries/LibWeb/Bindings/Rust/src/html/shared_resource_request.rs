/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The shared resource requests of documents: the fetch of an image that the img elements, the CSS images and the
//! other users of a document that ask for the same resource share, its state, and the callbacks of its users.
//!
//! C++ names a request as HTML::SharedResourceRequest, a GC::ForeignCell, and reads the facts at the start of the
//! request without a call. It fetches the resource, and decodes an SVG image, and tells the request here how that ended.

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use libcore_rust::anonymous_buffer::AnonymousBuffer;
use libimagedecoderclient_rust::client::{DecodeFailure, DecodedImage, share_encoded_data};
use libimagedecoderclient_rust::image::IntSize;
use libjs_rust::api::{
    CellRoot, EmbedderCell, EmbedderClass, EmbedderValue, ForeignCellSlot, Gc, GcRefCell, Trace, Visitor, Vm,
};

use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::document_load_event_delayer::DocumentLoadEventDelayer;
use libweb_rust::html::bitmap_image::MINIMUM_DISCARDABLE_FRAME_SIZE;
use libweb_rust::html::decoded_image::{
    SHARED_RESOURCE_REQUEST_FACTS_OFFSET, SHARED_RESOURCE_REQUEST_FACTS_SIZE, facts_of,
};
use libweb_rust::html::image_provider::SharedResourceRequestRef;
use libweb_rust::image_decoder;

use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::dom_node::DomNode;
use crate::bindings::promise::OnceSteps;
use crate::bindings::world::on_main_thread;
use crate::dom::document::CppDocument;
use crate::html::decoded_image_data::create_from_decoded_image;
use crate::streams::cpp::CppSteps;

unsafe extern "C" {
    /// Destroys the HTML::SharedResourceRequest::Resource that a request was created with.
    fn web_html_shared_resource_request_destroy_resource(resource: NonNull<c_void>);
    /// Ends the rendering pending operation of the request, if it has one.
    fn web_html_shared_resource_request_end_rendering_pending_operation(request: *mut c_void);
    /// Removes the request from the shared resource requests of the document, if it is the one for its key.
    fn web_html_shared_resource_request_remove_from_document(document: *mut c_void, request: *mut c_void);
    /// Writes the size of the viewport of the document in device pixels, and answers whether it has one that is not empty.
    fn web_html_shared_resource_request_viewport_size(document: *mut c_void, size: &mut IntSize) -> bool;
    /// Prunes the image resource caches of the document.
    fn web_html_shared_resource_request_prune_image_resource_caches(document: *mut c_void);
}

/// The state of a request, as HTML::SharedResourceRequest::State has it.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum State {
    New = 0,
    Fetching = 1,
    Finished = 2,
    Failed = 3,
    Stopped = 4,
}

/// What C++ reads of a request without a call, at the start of it: see HTML::SharedResourceRequest::Facts.
#[repr(C)]
struct SharedResourceRequestFacts {
    /// The HTML::DecodedImageData of the resource, once it is decoded.
    image_data: ForeignCellSlot,
    /// The DOM::Document of the request.
    document: CppCell,
    /// The HTML::SharedResourceRequest::Resource that C++ created the request with, which the request owns.
    resource: NonNull<c_void>,
    /// The serial of the last use of the request, which tells which request the document used least recently.
    cache_touch_serial: Cell<u64>,
    state: Cell<State>,
    /// Whether the request is in the shared resource requests of its document, which a request that decodes an image
    /// from the body of a response is not.
    can_be_shared: bool,
}

const _: () = assert!(
    EmbedderCell::<SharedResourceRequest>::VALUE_OFFSET + core::mem::offset_of!(SharedResourceRequest, facts)
        == SHARED_RESOURCE_REQUEST_FACTS_OFFSET
);
const _: () = assert!(core::mem::size_of::<SharedResourceRequestFacts>() == SHARED_RESOURCE_REQUEST_FACTS_SIZE);

/// The steps of a callback of a user that waits for the fetch, of C++ or of Rust.
#[derive(Clone, Trace)]
pub(crate) enum FetchSteps {
    Cpp(CppSteps),
    Rust(OnceSteps),
}

impl FetchSteps {
    fn call(self, vm: &Vm) {
        match self {
            Self::Cpp(steps) => steps.call(),
            // NB: The fetch ends once, and only one of the callbacks of a user runs then.
            Self::Rust(steps) => steps.run(vm),
        }
    }
}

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
    on_finish: Option<FetchSteps>,
    on_fail: Option<FetchSteps>,
    on_stop: Option<FetchSteps>,
}

#[repr(C)]
pub(crate) struct SharedResourceRequest {
    // NB: The first field, at SHARED_RESOURCE_REQUEST_FACTS_OFFSET, so that C++ reads it.
    facts: SharedResourceRequestFacts,
    fetch_controller: GcRefCell<Option<CppCell>>,
    callbacks: GcRefCell<Vec<Callbacks>>,
    next_callbacks_id: Cell<u64>,
    /// Set once a user waits for the fetch without callbacks.
    fetch_has_user_without_callbacks: Cell<bool>,
    /// Released as the request is destroyed, after the collector cleared the weak pointer of the delayer to its
    /// document if the document died with the request. While the request is in the shared resource requests of
    /// its document, the document keeps it alive, so the document may be finalized already as the request is.
    load_event_delayer: core::cell::RefCell<Option<DocumentLoadEventDelayer>>,
}

// SAFETY: Visits every cell that the request keeps alive: its image data, its document, its fetch controller and the
//         callbacks of its users.
unsafe impl Trace for SharedResourceRequest {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.facts.image_data.trace(visitor);
        self.facts.document.trace(visitor);
        self.fetch_controller.trace(visitor);
        self.callbacks.trace(visitor);
    }
}

impl Drop for SharedResourceRequest {
    fn drop(&mut self) {
        // SAFETY: The request owns its resource, which nothing reads after this.
        unsafe { web_html_shared_resource_request_destroy_resource(self.facts.resource) };
    }
}

unsafe extern "C" fn finalize(cell: *mut c_void) {
    // SAFETY: LibGC passes a request that it found dead, while it is still intact.
    unsafe { web_html_shared_resource_request_end_rendering_pending_operation(cell) };
}

static SHARED_RESOURCE_REQUEST_CLASS: EmbedderClass<SharedResourceRequest> =
    EmbedderClass::new("SharedResourceRequest").with_finalize(finalize);

impl EmbedderValue for SharedResourceRequest {
    const CLASS: &'static EmbedderClass<Self> = &SHARED_RESOURCE_REQUEST_CLASS;
}

pub(crate) type RequestRef = Gc<EmbedderCell<SharedResourceRequest>>;

thread_local! {
    static NEXT_MEMORY_CACHE_TOUCH_SERIAL: Cell<u64> = const { Cell::new(0) };
}

fn next_memory_cache_touch_serial() -> u64 {
    NEXT_MEMORY_CACHE_TOUCH_SERIAL.with(|serial| {
        serial.set(serial.get() + 1);
        serial.get()
    })
}

impl SharedResourceRequest {
    fn state(&self) -> State {
        self.facts.state.get()
    }

    /// Whether the fetch of the request was stopped, so that it never loads the resource.
    pub(crate) fn is_stopped(&self) -> bool {
        self.state() == State::Stopped
    }

    /// The HTML::DecodedImageData of the resource, once it is decoded.
    pub(crate) fn image_data(&self) -> Option<NonNull<c_void>> {
        self.facts.image_data.get()
    }

    fn delay_load_event(&self) {
        let mut delayer = self.load_event_delayer.borrow_mut();
        if delayer.is_none() {
            // SAFETY: The request keeps its document alive.
            let load_event_delayer =
                unsafe { DocumentLoadEventDelayer::for_document_cell(self.facts.document.non_null().cast()) };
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
        on_finish: Option<FetchSteps>,
        on_fail: Option<FetchSteps>,
        on_stop: Option<FetchSteps>,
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
            steps.call(vm);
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

    fn wait_without_callbacks(&self) {
        self.fetch_has_user_without_callbacks.set(true);
        if self.state() == State::Fetching {
            self.delay_load_event();
        }
    }

    fn will_fetch(&self) {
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

    /// Has a raster image decoded from the encoded data, which a still image keeps, so that it can be decoded again.
    fn decode_image(this: RequestRef, vm: &Vm, encoded_data: AnonymousBuffer, is_cors_cross_origin: bool) {
        // SAFETY: The document is live.
        let document = unsafe { CppDocument::from_raw(this.facts.document.as_ptr()) };
        // NB: The images of the document of an SVG image are decoded at full size, see create_from_decoded_image(). Others are
        //     decoded for the viewport at first, which a raster image is seldom drawn larger than. The draws of an image have it
        //     decoded at a larger size where they need one.
        let is_decoded_svg = document.is_decoded_svg();
        let ideal_size = (!is_decoded_svg).then(|| viewport_size_of(&document)).flatten();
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
            // SAFETY: The document is live.
            let document = unsafe { CppDocument::from_raw(this.facts.document.as_ptr()) };
            let image_data = image
                .ok()
                .and_then(|image| create_from_decoded_image(vm, &document, image, encoded_data, ideal_size));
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

    fn did_load(this: RequestRef, vm: &Vm, image_data: NonNull<c_void>, is_cors_cross_origin: bool) {
        // SAFETY: The callers pass live image data.
        unsafe {
            facts_of(image_data).is_cors_cross_origin.set(is_cors_cross_origin);
            this.facts.image_data.set(Some(image_data));
        }
        Self::end_fetch(this, vm, State::Finished, |callbacks| callbacks.on_finish.as_ref());
        // SAFETY: The document is live.
        unsafe { web_html_shared_resource_request_prune_image_resource_caches(this.facts.document.as_ptr()) };
    }

    fn did_fail(this: RequestRef, vm: &Vm) {
        Self::end_fetch(this, vm, State::Failed, |callbacks| callbacks.on_fail.as_ref());
    }

    /// Ends the fetch in `state`, and calls the callbacks of the users that still wait for it that `select` picks.
    fn end_fetch(this: RequestRef, vm: &Vm, state: State, select: fn(&Callbacks) -> Option<&FetchSteps>) {
        // SAFETY: The cell is a live request.
        unsafe { web_html_shared_resource_request_end_rendering_pending_operation(this.as_ptr().cast()) };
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
                (callbacks.id != 0).then(|| select(callbacks).cloned()).flatten()
            };
            if let Some(steps) = steps {
                steps.call(vm);
            }
            index += 1;
        }
        this.callbacks.borrow_mut(vm).clear();
    }
}

fn viewport_size_of(document: &CppDocument) -> Option<IntSize> {
    let mut size = IntSize::default();
    // SAFETY: The document is live.
    let has_size = unsafe { web_html_shared_resource_request_viewport_size(document.as_ptr(), &mut size) };
    has_size.then_some(size)
}

/// A request that C++ lends for the length of a call, and the VM whose heap it lives in.
fn lent(request: &EmbedderCell<SharedResourceRequest>) -> (&Vm, RequestRef) {
    // SAFETY: The reference is to a live cell, which lives in the heap of its VM.
    let vm = unsafe { crate::bindings::cpp_cell::vm_of_cell(core::ptr::from_ref(request).cast()) };
    (vm, Gc::from_ref(request))
}

/// Steps that C++ lends, a GC::Function<void()>, or none.
fn steps(steps: Option<&LentCppCell<cpp_class::Steps>>) -> Option<FetchSteps> {
    steps.map(|steps| FetchSteps::Cpp(CppSteps::from_lent(steps)))
}

/// The request whose cell C++ names as an HTML::SharedResourceRequest.
///
/// # Safety
///
/// `request` must be a live HTML::SharedResourceRequest.
pub(crate) unsafe fn request_from_cell(request: NonNull<c_void>) -> RequestRef {
    // SAFETY: Guaranteed by the caller.
    unsafe { Gc::from_non_null(request.cast()) }
}

pub(crate) fn request_from_ref(request: SharedResourceRequestRef) -> RequestRef {
    // SAFETY: The reference is to a live request.
    unsafe { request_from_cell(request.cell()) }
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
    request.add_callbacks(
        vm,
        on_finish.map(FetchSteps::Rust),
        on_fail.map(FetchSteps::Rust),
        on_stop.map(FetchSteps::Rust),
        pixel_use,
        delays_load_event,
    )
}

/// A new request of `document` for `resource`, an HTML::SharedResourceRequest::Resource that it takes over, which is
/// fetching already unless it can be shared.
///
/// # Safety
///
/// `resource` must be a resource that nothing else owns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_shared_resource_request_create(
    document: &LentCppCell<cpp_class::Document>,
    resource: NonNull<c_void>,
    can_be_shared: bool,
) -> NonNull<c_void> {
    let vm = document.vm();
    let request = SHARED_RESOURCE_REQUEST_CLASS.allocate(vm, |_| SharedResourceRequest {
        facts: SharedResourceRequestFacts {
            image_data: ForeignCellSlot::empty(),
            document: CppCell::from_lent(document),
            resource,
            cache_touch_serial: Cell::new(next_memory_cache_touch_serial()),
            state: Cell::new(if can_be_shared { State::New } else { State::Fetching }),
            can_be_shared,
        },
        fetch_controller: GcRefCell::new(None),
        callbacks: GcRefCell::new(Vec::new()),
        next_callbacks_id: Cell::new(1),
        fetch_has_user_without_callbacks: Cell::new(false),
        load_event_delayer: core::cell::RefCell::new(None),
    });
    // NB: The element that presents an image decoded from the body of a response may start to wait for it only after
    //     the body has been read.
    if !can_be_shared {
        request.delay_load_event();
    }
    NonNull::new(request.as_ptr().cast()).expect("a cell is not null")
}

/// Counts a use of the request, which the document then prunes later than the requests it used before.
///
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_shared_resource_request_touch(request: &EmbedderCell<SharedResourceRequest>) {
    let (_, request) = lent(request);
    request.facts.cache_touch_serial.set(next_memory_cache_touch_serial());
}

/// Adds the callbacks of a user that waits for the fetch, each a GC::Function<void()> or null, and answers the id that
/// removes them, or 0 where the fetch ended already, in which case the callback for how it ended has run.
///
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_shared_resource_request_add_callbacks(
    request: &EmbedderCell<SharedResourceRequest>,
    on_finish: Option<&LentCppCell<cpp_class::Steps>>,
    on_fail: Option<&LentCppCell<cpp_class::Steps>>,
    on_stop: Option<&LentCppCell<cpp_class::Steps>>,
    reads_pixels: bool,
    delays_load_event: bool,
) -> u64 {
    let (vm, request) = lent(request);
    let (on_finish, on_fail, on_stop) = (steps(on_finish), steps(on_fail), steps(on_stop));
    let pixel_use = if reads_pixels { PixelUse::Read } else { PixelUse::Drawn };
    request.add_callbacks(vm, on_finish, on_fail, on_stop, pixel_use, delays_load_event)
}

/// Removes the callbacks with the id, after which the fetch no longer delays the load event for them.
///
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_shared_resource_request_remove_callbacks(
    request: &EmbedderCell<SharedResourceRequest>,
    id: u64,
) {
    let (vm, request) = lent(request);
    request.remove_callbacks(vm, id);
}

/// Records a user that waits for the fetch without callbacks, so that the fetch delays the load event for it.
///
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_shared_resource_request_wait_without_callbacks(
    request: &EmbedderCell<SharedResourceRequest>,
) {
    let (_, request) = lent(request);
    request.wait_without_callbacks();
}

/// Notes that C++ starts to fetch the resource of the new request.
///
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_shared_resource_request_will_fetch(request: &EmbedderCell<SharedResourceRequest>) {
    let (_, request) = lent(request);
    assert!(request.state() == State::New, "only a new request is fetched");
    request.will_fetch();
}

/// Keeps the Fetch::Infrastructure::FetchController of the fetch alive until the fetch ends.
///
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_shared_resource_request_set_fetch_controller(
    request: &EmbedderCell<SharedResourceRequest>,
    controller: &LentCppCell<cpp_class::FetchController>,
) {
    let (vm, request) = lent(request);
    // NB: A fetch that ended before fetch() returned keeps no controller.
    if request.state() != State::Fetching {
        return;
    }
    *request.fetch_controller.borrow_mut(vm) = Some(CppCell::from_lent(controller));
}

/// Ends the fetch with `image_data`, the HTML::DecodedImageData of the resource, and calls the callbacks for a finished
/// fetch.
///
/// # Safety
///
/// `image_data` must be a live image data.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_shared_resource_request_did_load(
    request: &EmbedderCell<SharedResourceRequest>,
    image_data: NonNull<c_void>,
    is_cors_cross_origin: bool,
) {
    let (vm, request) = lent(request);
    SharedResourceRequest::did_load(request, vm, image_data, is_cors_cross_origin);
}

/// Has the raster image whose file has the bytes decoded, and ends the fetch with it.
///
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_shared_resource_request_decode_image(
    request: &EmbedderCell<SharedResourceRequest>,
    bytes: ak::Span<'_, u8>,
    is_cors_cross_origin: bool,
) {
    let (vm, request) = lent(request);
    SharedResourceRequest::decode_image(request, vm, share_encoded_data(bytes.as_slice()), is_cors_cross_origin);
}

/// Ends the fetch as failed, and calls the callbacks for a failed fetch.
///
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_shared_resource_request_did_fail(request: &EmbedderCell<SharedResourceRequest>) {
    let (vm, request) = lent(request);
    SharedResourceRequest::did_fail(request, vm);
}

/// Ends a fetch that was stopped, and calls the callbacks for a stopped fetch. Does nothing unless the request is
/// fetching.
///
/// NB: A stopped fetch never responds, so nothing waits on it anymore, and a later request for the URL fetches it
///     again.
///
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_shared_resource_request_did_stop(request: &EmbedderCell<SharedResourceRequest>) {
    let (vm, request) = lent(request);
    if request.state() != State::Fetching {
        return;
    }
    // SAFETY: The document and the request are live.
    unsafe {
        web_html_shared_resource_request_remove_from_document(request.facts.document.as_ptr(), request.as_ptr().cast());
    }
    SharedResourceRequest::end_fetch(request, vm, State::Stopped, |callbacks| callbacks.on_stop.as_ref());
}
