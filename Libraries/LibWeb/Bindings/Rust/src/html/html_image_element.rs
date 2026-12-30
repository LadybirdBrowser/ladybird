/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The legacy factory function, the decode() method and the attributes of HTMLImageElement, which the Rust bindings of
//! the interface run, https://html.spec.whatwg.org/multipage/embedded-content.html#htmlimageelement

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, Realm, Trace, Value, Vm};
use libweb_rust::dom::bindings::{self as dom_bindings, ReflectedAttribute};
use libweb_rust::dom::cssom_view::LayoutMetric;
use libweb_rust::dom::hooks::{IMAGE_REQUEST_STATE_BROKEN, IMAGE_REQUEST_STATE_COMPLETELY_AVAILABLE};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::html::decoded_image::DecodedImageDataRef;
use libweb_rust::html::image::{
    ImageDecodeFacts, continue_image, image_decode_facts, image_document_observer,
    replacement_to_decode_before_it_is_shown, set_lazy_load_resumption_steps, wait_for_lazy_load,
};
use libweb_rust::html::image_hooks::{
    IMAGE_CONTINUATION_DELAYS_LOAD_EVENT, ImageContinuation, ImageContinuationState, ImageHooks,
};

use crate::bindings::conversions::UsvString;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::dom_node::{
    DomNode, HTMLElementLocalName, create_an_html_element, current_global_object_associated_document,
    set_an_attribute_value,
};
use crate::bindings::interface::{realm_of_node_document, with_temporary_execution_context_and_callbacks};
use crate::bindings::promise::{
    OnceSteps, TaskSource, pending_steps, queue_a_global_task, queue_a_microtask, queue_an_element_task,
    run_pending_steps,
};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::StoredPromise;
use crate::bindings::world::on_main_thread;
use crate::bindings::{Exception, WebIdlResult};
use crate::css::image_resources;
use crate::dom::element::long_layout_metric;
use crate::dom::node::node_of;
use crate::html::decoded_image_data;
use crate::html::shared_resource_request::{self, PixelUse, RequestRef, add_callbacks, request_from_ref};
use crate::html::speculative_html_parser;
use crate::paint_timing::paint_timing;
use crate::streams::cpp::CppSteps;

unsafe extern "C" {
    /// Once the document that the DOM::DocumentObserver of an img element follows becomes fully active, runs the steps
    /// with the cell, each time it does.
    fn web_html_image_element_when_fully_active(
        document_observer: NonNull<c_void>,
        cell: *mut c_void,
        steps: unsafe extern "C" fn(*mut c_void),
    );

    /// Queues a microtask with the node document of the img element, which runs the steps with the cell.
    fn web_html_image_element_queue_microtask(
        image: *mut c_void,
        cell: *mut c_void,
        steps: unsafe extern "C" fn(*mut c_void),
    );

    /// Queues a task on the DOM manipulation task source of the main thread event loop with the document, a
    /// DOM::Document or null, if it is fully active or a decoded SVG document, and with no document otherwise. The task
    /// runs the steps with the cell even if the document goes away first.
    fn web_html_image_element_queue_task(
        document: *mut c_void,
        cell: *mut c_void,
        steps: unsafe extern "C" fn(*mut c_void),
    );

    /// Creates the request that fetches the image of `selected_source`, a live string, with the IMAGE_CONTINUATION_*
    /// `flags`, for "react to changes in the environment" if `for_environment` is set, and has the shared resource
    /// request fetch it if it is new.
    fn web_html_image_element_fetch(
        image: *mut c_void,
        shared_resource_request: NonNull<c_void>,
        selected_source: usize,
        flags: u8,
        for_environment: bool,
    );

    /// Returns a new GC::Function<void()> that fetches the image if nothing else did by then.
    fn web_html_image_element_create_deferred_fetch(
        image: *mut c_void,
        shared_resource_request: NonNull<c_void>,
        selected_source: usize,
        flags: u8,
    ) -> NonNull<c_void>;
}

/// What the algorithms of img elements ask of the bindings.
pub(crate) const HOOKS: ImageHooks = ImageHooks {
    queue_continuation,
    remove_fetch_callbacks: shared_resource_request::remove_callbacks,
    invoke_lazy_load_resumption_steps,
    settle_decode,
    restart_the_animation: decoded_image_data::restart_the_animation,
    vector_image_natural_size: decoded_image_data::vector_image_natural_size,
    render_vector_image: decoded_image_data::render_vector_image,
    process_an_image_that_finished_loading: paint_timing::process_an_image_that_finished_loading,
    issue_speculative_fetch: speculative_html_parser::issue_speculative_fetch_for,
    register_client: decoded_image_data::register_element,
    unregister_client: decoded_image_data::unregister_element,
    create_image_client_set: image_resources::create_client_set,
    drop_image_client_set: image_resources::drop_client_set,
};

/// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-image
pub(crate) fn image(cx: &BrandedCallContext<'_>, width: Option<u32>, height: Option<u32>) -> WebIdlResult<DomNode> {
    // 1. Let document be the current global object's associated Document.
    let document = current_global_object_associated_document(cx);

    // 2. Let img be the result of creating an element given document, "img", and the HTML namespace.
    let img = create_an_html_element(document, HTMLElementLocalName::Image);

    // 3. If width is given, then set an attribute value for img using "width" and width.
    if let Some(width) = width {
        set_an_attribute_value(img, cx, "width", Utf16String::from_utf8(&width.to_string()));
    }

    // 4. If height is given, then set an attribute value for img using "height" and height.
    if let Some(height) = height {
        set_an_attribute_value(img, cx, "height", Utf16String::from_utf8(&height.to_string()));
    }

    // 5. Return img.
    Ok(img)
}

/// Why decode() rejects its promise with an "EncodingError" DOMException.
#[derive(Clone, Copy)]
#[repr(u8)]
enum DecodeError {
    NodeDocumentNotFullyActive,
    CurrentRequestBroken,
    CurrentRequestChanged,
}

impl DecodeError {
    fn exception(self) -> Exception {
        let message = match self {
            Self::NodeDocumentNotFullyActive => "Node document not fully active",
            Self::CurrentRequestBroken => "Current request state is broken",
            Self::CurrentRequestChanged => "Current request changed or was mutated",
        };
        Exception::dom("EncodingError", message)
    }

    fn from_u8(value: u8) -> Self {
        [
            Self::NodeDocumentNotFullyActive,
            Self::CurrentRequestBroken,
            Self::CurrentRequestChanged,
        ][usize::from(value)]
    }
}

/// A decode() call that waits for the current request of its img element.
#[derive(Clone, Trace)]
struct DecodeWaiter {
    /// NB: The call keeps the img element alive while it waits, as the old callbacks of the fetch did, so that a
    ///     detached img element that nothing else refers to still settles it.
    image: CppCell,
    /// The serial of the current request that the call waits for.
    expected_request: u32,
    promise: StoredPromise,
    /// The realm of the relevant global object of the img element as the call started waiting.
    global_realm: Gc<Realm>,
}

static DECODE_WAITER_CLASS: EmbedderClass<DecodeWaiter> = EmbedderClass::new("DecodeWaiter");

impl EmbedderValue for DecodeWaiter {
    const CLASS: &'static EmbedderClass<Self> = &DECODE_WAITER_CLASS;
}

impl DecodeWaiter {
    /// The img element, which the call keeps alive.
    fn image(&self) -> DomNode {
        // SAFETY: The cell is a live img element, which the call keeps alive.
        unsafe { DomNode::from_ptr(self.image.as_ptr()) }.expect("a live cell is not null")
    }

    /// Why the call rejects as its wait for the fetch ends, given the facts of its img element, if it does.
    fn error_once_fetched(&self, facts: &ImageDecodeFacts) -> Option<DecodeError> {
        if !facts.node_document_is_fully_active {
            return Some(DecodeError::NodeDocumentNotFullyActive);
        }
        if facts.serial != self.expected_request {
            return Some(DecodeError::CurrentRequestChanged);
        }
        None
    }

    /// Resolves the promise once the image of the current request, which has loaded, is decoded, or rejects it if the image
    /// cannot be decoded.
    fn settle_once_decoded(&self, vm: &Vm, facts: &ImageDecodeFacts) {
        let Some(image) = facts.image_data.as_ref().and_then(DecodedImageDataRef::bitmap_image) else {
            return self.queue_resolve_task(vm);
        };
        let settle_once_decoded = |is_decoded: bool| {
            pending_steps(vm, (self.clone(), is_decoded), |vm, (waiter, is_decoded)| {
                if let Some(error) =
                    waiter.error_once_fetched(&image_decode_facts(on_main_thread(vm), waiter.image().cell()))
                {
                    waiter.queue_reject_task(vm, error);
                } else if is_decoded {
                    waiter.queue_resolve_task(vm);
                } else {
                    waiter.queue_reject_task(vm, DecodeError::CurrentRequestBroken);
                }
            })
        };
        let decoded = settle_once_decoded(true);
        let failed = settle_once_decoded(false);
        // SAFETY: The img element and the cells are live, and the decode keeps the cells alive until it runs the steps.
        if unsafe { image.decode_for_element(self.image().as_ptr(), decoded, failed, run_pending_steps) } {
            return;
        }
        if image.is_available() {
            self.queue_resolve_task(vm);
        } else {
            self.queue_reject_task(vm, DecodeError::CurrentRequestBroken);
        }
    }

    /// Queues a global task on the DOM manipulation task source given global to resolve the promise.
    fn queue_resolve_task(&self, vm: &Vm) {
        queue_a_global_task(
            vm,
            self.global_realm.global_object(),
            TaskSource::DOMManipulation,
            self.promise,
            |vm, promise| {
                with_temporary_execution_context_and_callbacks(promise.realm(), || {
                    promise.resolve(vm, Value::UNDEFINED);
                });
            },
        );
    }

    /// Queues a global task on the DOM manipulation task source given global to reject the promise with an
    /// "EncodingError" DOMException.
    fn queue_reject_task(&self, vm: &Vm, error: DecodeError) {
        queue_a_global_task(
            vm,
            self.global_realm.global_object(),
            TaskSource::DOMManipulation,
            (self.promise, error as u8),
            |vm, (promise, error)| reject_now(vm, promise, DecodeError::from_u8(error)),
        );
    }
}

fn reject_now(vm: &Vm, promise: StoredPromise, error: DecodeError) {
    with_temporary_execution_context_and_callbacks(promise.realm(), || {
        promise.reject_with_exception(vm, error.exception());
    });
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-decode
pub(crate) fn decode(this: &DomNode, _: &BrandedCallContext<'_>, promise: StoredPromise) -> WebIdlResult<()> {
    // 1. Let promise be a new promise.

    // 2. Queue a microtask to perform the following steps:
    // NB: The microtask runs in the realm of the promise, which is that of the call.
    let vm = Vm::of_this_thread();
    queue_a_microtask(vm, promise.realm(), (*this, promise), |vm, (image, promise)| {
        // 1. Let global be this's relevant global object.
        // NB: The relevant settings object of the node document only names the global object that tasks are queued
        //     for, and the promise settles in its own realm.
        let global_realm = realm_of_node_document(image.cell());

        // 2. If any of the following are true:
        //    - this's node document is not fully active;
        //    - or this's current request's state is broken,
        //    then reject promise with an "EncodingError" DOMException.
        let facts = image_decode_facts(on_main_thread(vm), image.cell());
        if !facts.node_document_is_fully_active {
            return reject_now(vm, promise, DecodeError::NodeDocumentNotFullyActive);
        }
        if facts.state == IMAGE_REQUEST_STATE_BROKEN {
            return reject_now(vm, promise, DecodeError::CurrentRequestBroken);
        }

        // SAFETY: The node is a live cell of LibWeb's C++ code.
        let image_cell = unsafe { CppCell::from_raw(image.as_ptr()) };
        let waiter = DecodeWaiter {
            image: image_cell,
            expected_request: facts.serial,
            promise,
            global_realm,
        };

        // 3. Otherwise, in parallel wait for one of the following cases to occur, and perform the corresponding
        //    actions:
        if facts.state == IMAGE_REQUEST_STATE_COMPLETELY_AVAILABLE {
            return waiter.settle_once_decoded(vm, &facts);
        }
        if facts.shared_resource_request.is_none() {
            return waiter.queue_reject_task(vm, DecodeError::CurrentRequestChanged);
        }

        // NB: A deferred lazy image only adds its own callbacks to the shared request once it resumes. Waiting on the
        //     request before then could resolve the promise when another image completes the same fetch, while this
        //     image's request is still unavailable.
        if facts.has_lazy_load_resumption_steps {
            let waiter = DECODE_WAITER_CLASS.allocate(vm, |_| waiter);
            // SAFETY: The waiter is a live cell, which settle_decode() settles.
            unsafe { wait_for_lazy_load(on_main_thread(vm), image.cell(), waiter.as_non_null().cast()) };
            return;
        }

        wait_for_fetch(vm, waiter);
    });

    // 3. Return promise.
    Ok(())
}

/// Waits for the fetch of the current request, if it is still the one that the call waits for.
fn wait_for_fetch(vm: &Vm, waiter: DecodeWaiter) {
    // NB: A deferred lazy image runs this when it resumes, or when a newer update of its image data retires the
    //     deferred continuation, after which the current request may already have changed.
    let image = waiter.image();
    let facts = image_decode_facts(on_main_thread(vm), image.cell());
    let Some(shared_resource_request) = facts
        .shared_resource_request
        .filter(|_| facts.serial == waiter.expected_request)
    else {
        return waiter.queue_reject_task(vm, DecodeError::CurrentRequestChanged);
    };

    // AD-HOC: The fetch finishing queues a task to preserve ordering relative to update_the_image_data's step 16,
    //         which is queued the same way. Otherwise decode() can resolve before the current request transitions to
    //         CompletelyAvailable, leaving the image dimensions at zero when callers inspect them.
    let on_finish = OnceSteps::new(vm, waiter.clone(), |vm, waiter| {
        let image = waiter.image();
        let document = node_of(dom_bindings::node_document(on_main_thread(vm), image.cell())).as_ptr();
        let cell = pending_steps(vm, waiter, |vm, waiter| {
            let facts = image_decode_facts(on_main_thread(vm), waiter.image().cell());
            if let Some(error) = waiter.error_once_fetched(&facts) {
                return waiter.queue_reject_task(vm, error);
            }
            if facts.state == IMAGE_REQUEST_STATE_BROKEN {
                return waiter.queue_reject_task(vm, DecodeError::CurrentRequestBroken);
            }
            waiter.settle_once_decoded(vm, &facts);
        });
        // SAFETY: The document and the cell are live.
        unsafe { web_html_image_element_queue_task(document, cell, run_pending_steps) };
    });
    let on_fail = OnceSteps::new(vm, waiter, |vm, waiter| {
        let facts = image_decode_facts(on_main_thread(vm), waiter.image().cell());
        let error = waiter
            .error_once_fetched(&facts)
            .unwrap_or(DecodeError::CurrentRequestBroken);
        waiter.queue_reject_task(vm, error);
    });
    add_callbacks(
        vm,
        request_from_ref(shared_resource_request),
        Some(on_finish),
        Some(on_fail),
        None,
        PixelUse::Read,
        false,
    );
}

/// Settles a decode() call that waited for the lazy load resumption steps of its img element: if those resumed the
/// fetch, the call waits for it, and otherwise it rejects.
///
/// # Safety
///
/// `waiter` must be a live cell that wait_for_lazy_load() was given.
unsafe fn settle_decode(waiter: NonNull<c_void>, resumed: bool) {
    let vm = Vm::of_this_thread();
    // SAFETY: Guaranteed by the caller.
    let waiter = unsafe { Gc::<EmbedderCell<DecodeWaiter>>::from_non_null(waiter.cast()) };
    let waiter = DecodeWaiter::clone(&waiter);
    if !resumed {
        return waiter.queue_reject_task(vm, DecodeError::CurrentRequestChanged);
    }
    wait_for_fetch(vm, waiter);
}

/// What an algorithm of an img element continues with at an ImageContinuation.
#[derive(Clone, Trace)]
struct ImageContinuationCaptures {
    image: DomNode,
    #[gc(untraced = "a continuation holds no cells")]
    continuation: ImageContinuation,
    state: ImageContinuationState,
}

impl ImageContinuationCaptures {
    /// The same captures, to continue at another continuation.
    fn at(&self, continuation: ImageContinuation) -> Self {
        Self {
            continuation,
            ..self.clone()
        }
    }

    fn shared_resource_request(&self) -> RequestRef {
        self.state
            .shared_resource_request
            .map(request_from_ref)
            .expect("a continuation that fetches has its shared resource request")
    }

    /// Continues the algorithm, and answers what continue_image() answers.
    fn run(&self) -> bool {
        let cx = on_main_thread(Vm::of_this_thread());
        continue_image(cx, self.image.cell(), self.continuation, &self.state)
    }

    /// A cell of steps that continue the algorithm once.
    fn once(self, vm: &Vm) -> OnceSteps {
        OnceSteps::new(vm, self, |_, captures| {
            captures.run();
        })
    }
}

static IMAGE_CONTINUATION_CLASS: EmbedderClass<ImageContinuationCaptures> = EmbedderClass::new("ImageContinuation");

impl EmbedderValue for ImageContinuationCaptures {
    const CLASS: &'static EmbedderClass<Self> = &IMAGE_CONTINUATION_CLASS;
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#lazy-load-resumption-steps
#[derive(Trace)]
struct LazyLoadResumptionSteps {
    captures: ImageContinuationCaptures,
    fetch_the_image: CppSteps,
}

static LAZY_LOAD_RESUMPTION_STEPS_CLASS: EmbedderClass<LazyLoadResumptionSteps> =
    EmbedderClass::new("LazyLoadResumptionSteps");

impl EmbedderValue for LazyLoadResumptionSteps {
    const CLASS: &'static EmbedderClass<Self> = &LAZY_LOAD_RESUMPTION_STEPS_CLASS;
}

/// Returns whether `steps` resumed fetching the image.
///
/// # Safety
///
/// `steps` must be the live cell of the lazy load resumption steps of an img element.
unsafe fn invoke_lazy_load_resumption_steps(steps: NonNull<c_void>) -> bool {
    // SAFETY: Guaranteed by the caller.
    let steps = unsafe { Gc::<EmbedderCell<LazyLoadResumptionSteps>>::from_non_null(steps.cast()) };
    let resumes = steps.captures.run();
    if resumes {
        steps.fetch_the_image.call();
    }
    resumes
}

/// Queues a microtask with the node document of the img element that continues with the captures.
fn queue_image_microtask(vm: &Vm, captures: ImageContinuationCaptures) {
    let image = captures.image;
    let cell = pending_steps(vm, captures, |_, captures| {
        captures.run();
    });
    // SAFETY: The img element and the cell are live.
    unsafe { web_html_image_element_queue_microtask(image.as_ptr(), cell, run_pending_steps) };
}

/// Queues a task on the DOM manipulation task source with the node document of the img element that continues with the
/// captures, see web_html_image_element_queue_task().
// NB: The steps of an image that finished loading run as a task of their own, in the order the images finished. An image
//     can finish loading in a document that is not fully active, where a task of the document would never run. The steps
//     run even if the document goes away first, as they end what delays a load event and may belong to another document
//     by then.
fn queue_image_task(vm: &Vm, captures: ImageContinuationCaptures) {
    let cx = on_main_thread(vm);
    let document = node_of(dom_bindings::node_document(cx, captures.image.cell()));
    let cell = pending_steps(vm, captures, |_, captures| {
        captures.run();
    });
    // SAFETY: The document and the cell are live.
    unsafe { web_html_image_element_queue_task(document.as_ptr(), cell, run_pending_steps) };
}

/// Queues an element task on the DOM manipulation task source given the img element that continues with the captures.
fn queue_image_element_task(vm: &Vm, captures: ImageContinuationCaptures) {
    let image = captures.image;
    queue_an_element_task(vm, &image, TaskSource::DOMManipulation, captures, |_, captures| {
        captures.run();
    });
}

/// Queues the element task that replaces what the img element shows as its environment changed, once the image that
/// takes its place is decoded, or cannot be.
fn queue_environment_image_task(vm: &Vm, captures: ImageContinuationCaptures) {
    let image = captures.image;
    let replacement = replacement_to_decode_before_it_is_shown(on_main_thread(vm), image.cell(), &captures.state);
    if let Some(bitmap_image) = replacement.as_ref().and_then(DecodedImageDataRef::bitmap_image) {
        let steps = pending_steps(vm, captures.clone(), queue_image_element_task);
        // SAFETY: The img element and the cell are live, and the decode keeps the cell alive until it runs the steps.
        if unsafe { bitmap_image.decode_for_element(image.as_ptr(), steps, steps, run_pending_steps) } {
            return;
        }
    }
    queue_image_element_task(vm, captures);
}

/// Queues `continuation` of an algorithm of `img`, with `state`, for libweb_rust. Answers, for a continuation that adds
/// removable callbacks for the fetch of the image, the id that removes them from the shared resource request, and 0
/// otherwise.
fn queue_continuation(img: &NodeCell, continuation: ImageContinuation, state: ImageContinuationState) -> u64 {
    let vm = Vm::of_this_thread();
    let image = DomNode::from(img);
    let captures = ImageContinuationCaptures {
        image,
        continuation,
        state,
    };
    match continuation {
        ImageContinuation::UpdateTheImageDataWhenFullyActive => {
            unsafe extern "C" fn queue(cell: *mut c_void) {
                // SAFETY: The img element passes the cell it was given, which it keeps alive.
                let (vm, captures) = unsafe {
                    (
                        crate::bindings::cpp_cell::vm_of_cell(cell),
                        Gc::<EmbedderCell<ImageContinuationCaptures>>::from_non_null(NonNull::new_unchecked(
                            cell.cast(),
                        )),
                    )
                };
                // 4. Queue a microtask to continue this algorithm.
                queue_image_microtask(vm, ImageContinuationCaptures::clone(&captures));
            }
            // NB: The node document can become fully active more than once, and each time queues a microtask.
            let cell = IMAGE_CONTINUATION_CLASS.allocate(vm, |_| captures);
            let document_observer = image_document_observer(on_main_thread(vm), image.cell());
            // SAFETY: The document observer and the cell are live.
            unsafe { web_html_image_element_when_fully_active(document_observer, cell.as_ptr().cast(), queue) };
            0
        }
        ImageContinuation::RestOfUpdateTheImageData => {
            queue_image_microtask(vm, captures);
            0
        }
        ImageContinuation::AvailableImageTask
        | ImageContinuation::NoSelectedSourceTask
        | ImageContinuation::InvalidSelectedSourceTask
        | ImageContinuation::RestartTheAnimationTask => {
            queue_image_element_task(vm, captures);
            0
        }
        ImageContinuation::EnvironmentImageTask => {
            queue_environment_image_task(vm, captures);
            0
        }
        ImageContinuation::FetchSucceeded
        | ImageContinuation::EnvironmentFetchSucceeded
        | ImageContinuation::ReactToChangesInTheEnvironment => {
            queue_image_task(vm, captures);
            0
        }
        ImageContinuation::AwaitTheFetch => await_the_fetch(vm, &captures),
        ImageContinuation::FetchTheImage => {
            let id = await_the_fetch(vm, &captures);
            // SAFETY: The img element, the shared resource request and the string are live.
            unsafe {
                web_html_image_element_fetch(
                    image.as_ptr(),
                    captures.shared_resource_request().as_non_null().cast(),
                    captures.state.selected_source.raw_identity(),
                    captures.state.flags,
                    false,
                );
            }
            id
        }
        ImageContinuation::DeferFetchingTheImage => {
            // SAFETY: The img element, the shared resource request and the string are live.
            let fetch_the_image = unsafe {
                CppSteps::from_raw(web_html_image_element_create_deferred_fetch(
                    image.as_ptr(),
                    captures.shared_resource_request().as_non_null().cast(),
                    captures.state.selected_source.raw_identity(),
                    captures.state.flags,
                ))
            };
            let mut captures = captures.at(ImageContinuation::LazyLoadResumption);
            captures.state.selected_source = Utf16String::default();
            let steps = LAZY_LOAD_RESUMPTION_STEPS_CLASS.allocate(vm, |_| LazyLoadResumptionSteps {
                captures,
                fetch_the_image,
            });
            // SAFETY: The steps are a live cell, which invoke_lazy_load_resumption_steps() runs.
            unsafe { set_lazy_load_resumption_steps(on_main_thread(vm), image.cell(), steps.as_non_null().cast()) };
            0
        }
        ImageContinuation::FetchTheImageForEnvironment => {
            let on_finish = captures.at(ImageContinuation::EnvironmentFetchFinished).once(vm);
            let on_fail = OnceSteps::new(
                vm,
                captures.at(ImageContinuation::EnvironmentFetchFailedTask),
                |vm, captures| {
                    let image = captures.image;
                    queue_an_element_task(vm, &image, TaskSource::DOMManipulation, captures, |_, captures| {
                        captures.run();
                    });
                },
            );
            let id = add_callbacks(
                vm,
                captures.shared_resource_request(),
                Some(on_finish),
                Some(on_fail),
                None,
                PixelUse::ReadUnlessConnected(image),
                true,
            );
            // SAFETY: The img element, the shared resource request and the string are live.
            unsafe {
                web_html_image_element_fetch(
                    image.as_ptr(),
                    captures.shared_resource_request().as_non_null().cast(),
                    captures.state.selected_source.raw_identity(),
                    captures.state.flags,
                    true,
                );
            }
            id
        }
        ImageContinuation::LazyLoadResumption
        | ImageContinuation::FetchFinished
        | ImageContinuation::FetchFailed
        | ImageContinuation::FetchStopped
        | ImageContinuation::EnvironmentFetchFinished
        | ImageContinuation::EnvironmentFetchFailedTask => {
            unreachable!("{continuation:?} is never queued by itself")
        }
    }
}

/// Adds callbacks for the fetch of the shared resource request of the captures, which continue with FetchFinished,
/// FetchFailed and FetchStopped, and answers the id that removes them, or 0 where they ran already.
fn await_the_fetch(vm: &Vm, captures: &ImageContinuationCaptures) -> u64 {
    add_callbacks(
        vm,
        captures.shared_resource_request(),
        Some(captures.at(ImageContinuation::FetchFinished).once(vm)),
        Some(captures.at(ImageContinuation::FetchFailed).once(vm)),
        Some(captures.at(ImageContinuation::FetchStopped).once(vm)),
        PixelUse::ReadUnlessConnected(captures.image),
        captures.state.flags & IMAGE_CONTINUATION_DELAYS_LOAD_EVENT != 0,
    )
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-width
pub(crate) fn width(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
    Ok(dom_bindings::image_width(cx, this.cell()))
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-width
pub(crate) fn set_width(this: &DomNode, cx: &BrandedCallContext<'_>, value: u32) -> WebIdlResult<()> {
    const WIDTH: ReflectedAttribute = ReflectedAttribute::new("width");

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#xattr-reflectsetter
    // NB: width is [ReflectSetter], whose setter steps are those of a reflected unsigned long.
    let value = if value > 2147483647 { 0 } else { value };
    dom_bindings::set_reflected_attribute(cx, this.cell(), WIDTH, Utf16String::from_utf8(&value.to_string()));
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-height
pub(crate) fn height(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
    Ok(dom_bindings::image_height(cx, this.cell()))
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-height
pub(crate) fn set_height(this: &DomNode, cx: &BrandedCallContext<'_>, value: u32) -> WebIdlResult<()> {
    const HEIGHT: ReflectedAttribute = ReflectedAttribute::new("height");

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#xattr-reflectsetter
    // NB: height is [ReflectSetter], whose setter steps are those of a reflected unsigned long.
    let value = if value > 2147483647 { 0 } else { value };
    dom_bindings::set_reflected_attribute(cx, this.cell(), HEIGHT, Utf16String::from_utf8(&value.to_string()));
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-naturalwidth
pub(crate) fn natural_width(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
    Ok(dom_bindings::image_natural_width(cx, this.cell()))
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-naturalheight
pub(crate) fn natural_height(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
    Ok(dom_bindings::image_natural_height(cx, this.cell()))
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-complete
pub(crate) fn complete(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    Ok(dom_bindings::image_complete(cx, this.cell()))
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-currentsrc
pub(crate) fn current_src(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
    Ok(UsvString::from_utf16_string(&dom_bindings::image_current_src(
        cx,
        this.cell(),
    )))
}

/// https://drafts.csswg.org/cssom-view/#dom-htmlimageelement-x
pub(crate) fn x(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    long_layout_metric(this, cx, LayoutMetric::HTMLImageElementX)
}

/// https://drafts.csswg.org/cssom-view/#dom-htmlimageelement-y
pub(crate) fn y(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    long_layout_metric(this, cx, LayoutMetric::HTMLImageElementY)
}
