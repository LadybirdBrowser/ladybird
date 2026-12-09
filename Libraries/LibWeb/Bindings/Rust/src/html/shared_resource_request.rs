/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The shared resource requests of documents: the fetch of an image that the img elements, the CSS images and the
//! other users of a document that ask for the same resource share, its state, and the callbacks of its users.
//!
//! C++ names a request as HTML::SharedResourceRequest, a GC::ForeignCell, and reads the facts at the start of the
//! request without a call. It fetches the resource and decodes the image, and tells the request here how that ended.

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, ForeignCellSlot, Gc, GcRefCell, Trace, Visitor, Vm};

use libweb_rust::html::decoded_image::{SHARED_RESOURCE_REQUEST_FACTS_OFFSET, SHARED_RESOURCE_REQUEST_FACTS_SIZE};

use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::streams::cpp::CppSteps;

unsafe extern "C" {
    /// A new DOM::DocumentLoadEventDelayer, which delays the load event of the document until it is destroyed.
    fn web_html_shared_resource_request_create_load_event_delayer(document: *mut c_void) -> NonNull<c_void>;
    /// Destroys a DOM::DocumentLoadEventDelayer that web_html_shared_resource_request_create_load_event_delayer() made.
    fn web_html_shared_resource_request_destroy_load_event_delayer(delayer: NonNull<c_void>);
    /// Destroys the HTML::SharedResourceRequest::Resource that a request was created with.
    fn web_html_shared_resource_request_destroy_resource(resource: NonNull<c_void>);
    /// Ends the rendering pending operation of the request, if it has one.
    fn web_html_shared_resource_request_end_rendering_pending_operation(request: *mut c_void);
    /// Removes the request from the shared resource requests of the document, if it is the one for its key.
    fn web_html_shared_resource_request_remove_from_document(document: *mut c_void, request: *mut c_void);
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

/// The callbacks of a user that waits for the fetch.
#[derive(Trace)]
struct Callbacks {
    /// Zero once nothing waits for these callbacks anymore.
    id: u64,
    delays_load_event: bool,
    on_finish: Option<CppSteps>,
    on_fail: Option<CppSteps>,
    on_stop: Option<CppSteps>,
}

/// A DOM::DocumentLoadEventDelayer that delays the load event of the document of a request while the request has it.
struct LoadEventDelayer(NonNull<c_void>);

impl LoadEventDelayer {
    fn new(document: &CppCell) -> Self {
        // SAFETY: The document is live.
        Self(unsafe { web_html_shared_resource_request_create_load_event_delayer(document.as_ptr()) })
    }
}

impl Drop for LoadEventDelayer {
    fn drop(&mut self) {
        // SAFETY: The delayer is one that LibWeb made, which nothing else destroys.
        unsafe { web_html_shared_resource_request_destroy_load_event_delayer(self.0) };
    }
}

#[repr(C)]
struct SharedResourceRequest {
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
    load_event_delayer: core::cell::RefCell<Option<LoadEventDelayer>>,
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

type RequestRef = Gc<EmbedderCell<SharedResourceRequest>>;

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

    fn delay_load_event(&self) {
        let mut delayer = self.load_event_delayer.borrow_mut();
        if delayer.is_none() {
            *delayer = Some(LoadEventDelayer::new(&self.facts.document));
        }
    }

    fn stop_delaying_load_event(&self) {
        let delayer = self.load_event_delayer.borrow_mut().take();
        drop(delayer);
    }

    fn add_callbacks(
        &self,
        vm: &Vm,
        on_finish: Option<CppSteps>,
        on_fail: Option<CppSteps>,
        on_stop: Option<CppSteps>,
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
            steps.call();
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

    /// Ends the fetch in `state`, and calls the callbacks of the users that still wait for it that `select` picks.
    fn end_fetch(this: RequestRef, vm: &Vm, state: State, select: fn(&Callbacks) -> Option<&CppSteps>) {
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
                steps.call();
            }
            index += 1;
        }
        this.callbacks.borrow_mut(vm).clear();
    }
}

/// The request that C++ passes.
///
/// # Safety
///
/// `request` must be a live request.
unsafe fn request<'a>(request: NonNull<c_void>) -> (&'a Vm, RequestRef) {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        (
            crate::bindings::cpp_cell::vm_of_cell(request.as_ptr()),
            Gc::from_non_null(request.cast::<EmbedderCell<SharedResourceRequest>>()),
        )
    }
}

/// Steps that C++ passes, a GC::Function<void()> or null.
///
/// # Safety
///
/// `steps` must be null or a live GC::Function<void()>.
unsafe fn steps(steps: *mut c_void) -> Option<CppSteps> {
    // SAFETY: Guaranteed by the caller.
    (!steps.is_null()).then(|| CppSteps::from_lent(unsafe { &*steps.cast::<LentCppCell<cpp_class::Steps>>() }))
}

/// A new request of `document` for `resource`, an HTML::SharedResourceRequest::Resource that it takes over, which is
/// fetching already unless it can be shared.
///
/// # Safety
///
/// `document` must be a live document, and `resource` a resource that nothing else owns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_shared_resource_request_create(
    document: NonNull<c_void>,
    resource: NonNull<c_void>,
    can_be_shared: bool,
) -> NonNull<c_void> {
    // SAFETY: Guaranteed by the caller.
    let vm = unsafe { crate::bindings::cpp_cell::vm_of_cell(document.as_ptr()) };
    let request = SHARED_RESOURCE_REQUEST_CLASS.allocate(vm, |_| SharedResourceRequest {
        facts: SharedResourceRequestFacts {
            image_data: ForeignCellSlot::empty(),
            // SAFETY: Guaranteed by the caller.
            document: unsafe { CppCell::from_raw(document.as_ptr()) },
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
/// # Safety
///
/// `request` must be a live request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_shared_resource_request_touch(request: NonNull<c_void>) {
    // SAFETY: Guaranteed by the caller.
    let (_, request) = unsafe { self::request(request) };
    request.facts.cache_touch_serial.set(next_memory_cache_touch_serial());
}

/// Adds the callbacks of a user that waits for the fetch, each a GC::Function<void()> or null, and answers the id that
/// removes them, or 0 where the fetch ended already, in which case the callback for how it ended has run.
///
/// # Safety
///
/// `request` must be a live request, and the callbacks null or live GC::Function<void()>s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_shared_resource_request_add_callbacks(
    request: NonNull<c_void>,
    on_finish: *mut c_void,
    on_fail: *mut c_void,
    on_stop: *mut c_void,
    delays_load_event: bool,
) -> u64 {
    // SAFETY: Guaranteed by the caller.
    let (vm, request) = unsafe { self::request(request) };
    // SAFETY: Guaranteed by the caller.
    let (on_finish, on_fail, on_stop) = unsafe { (steps(on_finish), steps(on_fail), steps(on_stop)) };
    request.add_callbacks(vm, on_finish, on_fail, on_stop, delays_load_event)
}

/// Removes the callbacks with the id, after which the fetch no longer delays the load event for them.
///
/// # Safety
///
/// `request` must be a live request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_shared_resource_request_remove_callbacks(request: NonNull<c_void>, id: u64) {
    // SAFETY: Guaranteed by the caller.
    let (vm, request) = unsafe { self::request(request) };
    request.remove_callbacks(vm, id);
}

/// Records a user that waits for the fetch without callbacks, so that the fetch delays the load event for it.
///
/// # Safety
///
/// `request` must be a live request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_shared_resource_request_wait_without_callbacks(request: NonNull<c_void>) {
    // SAFETY: Guaranteed by the caller.
    let (_, request) = unsafe { self::request(request) };
    request.wait_without_callbacks();
}

/// Notes that C++ starts to fetch the resource of the new request.
///
/// # Safety
///
/// `request` must be a live request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_shared_resource_request_will_fetch(request: NonNull<c_void>) {
    // SAFETY: Guaranteed by the caller.
    let (_, request) = unsafe { self::request(request) };
    assert!(request.state() == State::New, "only a new request is fetched");
    request.will_fetch();
}

/// Keeps the Fetch::Infrastructure::FetchController of the fetch alive until the fetch ends.
///
/// # Safety
///
/// `request` must be a live request, and `controller` a live fetch controller.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_shared_resource_request_set_fetch_controller(
    request: NonNull<c_void>,
    controller: NonNull<c_void>,
) {
    // SAFETY: Guaranteed by the caller.
    let (vm, request) = unsafe { self::request(request) };
    // NB: A fetch that ended before fetch() returned keeps no controller.
    if request.state() != State::Fetching {
        return;
    }
    // SAFETY: Guaranteed by the caller.
    *request.fetch_controller.borrow_mut(vm) = Some(unsafe { CppCell::from_raw(controller.as_ptr()) });
}

/// Ends the fetch with `image_data`, the HTML::DecodedImageData of the resource, and calls the callbacks for a finished
/// fetch.
///
/// # Safety
///
/// `request` must be a live request, and `image_data` a live image data.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_shared_resource_request_did_load(
    request: NonNull<c_void>,
    image_data: NonNull<c_void>,
) {
    // SAFETY: Guaranteed by the caller.
    let (vm, request) = unsafe { self::request(request) };
    // SAFETY: Guaranteed by the caller.
    unsafe { request.facts.image_data.set(Some(image_data)) };
    SharedResourceRequest::end_fetch(request, vm, State::Finished, |callbacks| callbacks.on_finish.as_ref());
    // SAFETY: The document is live.
    unsafe { web_html_shared_resource_request_prune_image_resource_caches(request.facts.document.as_ptr()) };
}

/// Ends the fetch as failed, and calls the callbacks for a failed fetch.
///
/// # Safety
///
/// `request` must be a live request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_shared_resource_request_did_fail(request: NonNull<c_void>) {
    // SAFETY: Guaranteed by the caller.
    let (vm, request) = unsafe { self::request(request) };
    SharedResourceRequest::end_fetch(request, vm, State::Failed, |callbacks| callbacks.on_fail.as_ref());
}

/// Ends a fetch that was stopped, and calls the callbacks for a stopped fetch. Does nothing unless the request is
/// fetching.
///
/// NB: A stopped fetch never responds, so nothing waits on it anymore, and a later request for the URL fetches it
///     again.
///
/// # Safety
///
/// `request` must be a live request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_shared_resource_request_did_stop(request: NonNull<c_void>) {
    // SAFETY: Guaranteed by the caller.
    let (vm, request) = unsafe { self::request(request) };
    if request.state() != State::Fetching {
        return;
    }
    // SAFETY: The document and the request are live.
    unsafe {
        web_html_shared_resource_request_remove_from_document(request.facts.document.as_ptr(), request.as_ptr().cast());
    }
    SharedResourceRequest::end_fetch(request, vm, State::Stopped, |callbacks| callbacks.on_stop.as_ref());
}
