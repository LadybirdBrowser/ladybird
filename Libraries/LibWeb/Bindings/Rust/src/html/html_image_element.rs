/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The legacy factory function and the decode() method of HTMLImageElement, which the Rust bindings of the interface
//! run, https://html.spec.whatwg.org/multipage/embedded-content.html#htmlimageelement

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, Object, Trace, Value, Vm};
use libweb_rust::dom::bindings as dom_bindings;

use crate::bindings::cpp_cell::CppCell;
use crate::bindings::dom_node::{
    DomNode, LegacyFactoryFunctionElement, create_element_for_legacy_factory_function,
    current_global_object_associated_document, set_an_attribute_value,
};
use crate::bindings::interface::with_temporary_execution_context_and_callbacks;
use crate::bindings::promise::{
    TaskSource, WebIdlPromise, pending_steps, promise_realm, queue_a_global_task, queue_a_microtask,
    reject_promise_with_exception, resolve_promise, run_pending_steps,
};
use crate::bindings::{CallContext, Exception, WebIdlResult};
use crate::dom::node::node_of;
use crate::html::custom_element_algorithms::document_relevant_realm;

/// The state of an image request: https://html.spec.whatwg.org/multipage/images.html#img-req-state
const IMAGE_REQUEST_STATE_COMPLETELY_AVAILABLE: u8 = 2;
const IMAGE_REQUEST_STATE_BROKEN: u8 = 3;

/// What decode() reads of an img element and its current request.
#[repr(C)]
struct ImageDecodeFacts {
    node_document_is_fully_active: bool,
    has_lazy_load_resumption_steps: bool,
    has_shared_resource_request: bool,
    /// An IMAGE_REQUEST_STATE_*.
    state: u8,
    /// Tells the current request apart from the requests the img element has after it.
    serial: u32,
}

unsafe extern "C" {
    /// What decode() reads of the img element and its current request.
    fn web_html_image_element_decode_facts(image: *mut c_void) -> ImageDecodeFacts;

    /// Has the img element wait for the fetch of the shared resource request of its current request, without delaying
    /// the load event: `steps` runs `on_finish` in a task of its own once the fetch finished, or runs `on_fail` once it
    /// failed. Either may run before this returns.
    fn web_html_image_element_wait_for_fetch(
        image: *mut c_void,
        on_finish: *mut c_void,
        on_fail: *mut c_void,
        steps: unsafe extern "C" fn(*mut c_void),
    );

    /// Has the img element keep `waiter` until its lazy load resumption steps run or are superseded, at which point it
    /// calls web_rust_html_image_element_settle_decode() with it.
    fn web_html_image_element_wait_for_lazy_load(image: *mut c_void, waiter: *mut c_void);
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-image
pub(crate) fn image(cx: &mut CallContext, width: Option<u32>, height: Option<u32>) -> WebIdlResult<DomNode> {
    // 1. Let document be the current global object's associated Document.
    let document = current_global_object_associated_document(cx);

    // 2. Let img be the result of creating an element given document, "img", and the HTML namespace.
    let img = create_element_for_legacy_factory_function(document, LegacyFactoryFunctionElement::Image);

    // 3. If width is given, then set an attribute value for img using "width" and width.
    if let Some(width) = width {
        set_an_attribute_value(img, "width", Utf16String::from_utf8(&width.to_string()));
    }

    // 4. If height is given, then set an attribute value for img using "height" and height.
    if let Some(height) = height {
        set_an_attribute_value(img, "height", Utf16String::from_utf8(&height.to_string()));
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
        Exception::Dom("EncodingError", Utf16String::from_utf8(message))
    }

    fn from_u8(value: u8) -> Self {
        [
            Self::NodeDocumentNotFullyActive,
            Self::CurrentRequestBroken,
            Self::CurrentRequestChanged,
        ][usize::from(value)]
    }
}

fn decode_facts(image: DomNode) -> ImageDecodeFacts {
    // SAFETY: The node is a live img element.
    unsafe { web_html_image_element_decode_facts(image.as_ptr()) }
}

/// A decode() call that waits for the current request of its img element.
#[derive(Clone, Trace)]
struct DecodeWaiter {
    /// NB: The call keeps the img element alive while it waits, as the old callbacks of the fetch did, so that a
    ///     detached img element that nothing else refers to still settles it.
    image: CppCell,
    /// The serial of the current request that the call waits for.
    expected_request: u32,
    promise: WebIdlPromise,
    /// The relevant global object of the img element as the call started waiting.
    global: Gc<Object>,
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

    /// Queues a global task on the DOM manipulation task source given global to resolve the promise.
    fn queue_resolve_task(&self, vm: &Vm) {
        queue_a_global_task(
            vm,
            self.global,
            TaskSource::DOMManipulation,
            self.promise,
            |vm, promise| {
                with_temporary_execution_context_and_callbacks(promise_realm(promise), || {
                    resolve_promise(vm, promise, Value::UNDEFINED);
                });
            },
        );
    }

    /// Queues a global task on the DOM manipulation task source given global to reject the promise with an
    /// "EncodingError" DOMException.
    fn queue_reject_task(&self, vm: &Vm, error: DecodeError) {
        queue_a_global_task(
            vm,
            self.global,
            TaskSource::DOMManipulation,
            (self.promise, error as u8),
            |vm, (promise, error)| reject_now(vm, promise, DecodeError::from_u8(error)),
        );
    }
}

fn reject_now(vm: &Vm, promise: WebIdlPromise, error: DecodeError) {
    with_temporary_execution_context_and_callbacks(promise_realm(promise), || {
        reject_promise_with_exception(vm, promise, error.exception());
    });
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-decode
pub(crate) fn decode(this: &DomNode, _: &mut CallContext, promise: WebIdlPromise) -> WebIdlResult<()> {
    // 1. Let promise be a new promise.

    // 2. Queue a microtask to perform the following steps:
    // NB: The microtask runs in the realm of the promise, which is that of the call.
    let vm = Vm::of_this_thread();
    queue_a_microtask(vm, promise_realm(promise), (*this, promise), |vm, (image, promise)| {
        // 1. Let global be this's relevant global object.
        // NB: The relevant settings object of the node document only names the global object that tasks are queued
        //     for, and the promise settles in its own realm.
        // SAFETY: The node is live, and the bindings run on the main thread.
        let document = node_of(unsafe { dom_bindings::node_document(image.cell()) });
        let global = document_relevant_realm(document.as_ptr()).global_object();

        // 2. If any of the following are true:
        //    - this's node document is not fully active;
        //    - or this's current request's state is broken,
        //    then reject promise with an "EncodingError" DOMException.
        let facts = decode_facts(image);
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
            global,
        };

        // 3. Otherwise, in parallel wait for one of the following cases to occur, and perform the corresponding
        //    actions:
        if facts.state == IMAGE_REQUEST_STATE_COMPLETELY_AVAILABLE {
            return waiter.queue_resolve_task(vm);
        }
        if !facts.has_shared_resource_request {
            return waiter.queue_reject_task(vm, DecodeError::CurrentRequestChanged);
        }

        // NB: A deferred lazy image only adds its own callbacks to the shared request once it resumes. Waiting on the
        //     request before then could resolve the promise when another image completes the same fetch, while this
        //     image's request is still unavailable.
        if facts.has_lazy_load_resumption_steps {
            let waiter = DECODE_WAITER_CLASS.allocate(vm, |_| waiter);
            // SAFETY: The node is a live img element, and the waiter is a live cell, which the img element keeps.
            unsafe { web_html_image_element_wait_for_lazy_load(image.as_ptr(), waiter.as_ptr().cast()) };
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
    let facts = decode_facts(image);
    if facts.serial != waiter.expected_request || !facts.has_shared_resource_request {
        return waiter.queue_reject_task(vm, DecodeError::CurrentRequestChanged);
    }

    // AD-HOC: The fetch finishing queues a task to preserve ordering relative to update_the_image_data's step 16,
    //         which is queued the same way. Otherwise decode() can resolve before the current request transitions to
    //         CompletelyAvailable, leaving the image dimensions at zero when callers inspect them.
    let on_finish = pending_steps(vm, waiter.clone(), |vm, waiter| {
        let facts = decode_facts(waiter.image());
        if let Some(error) = waiter.error_once_fetched(&facts) {
            return waiter.queue_reject_task(vm, error);
        }
        if facts.state == IMAGE_REQUEST_STATE_BROKEN {
            return waiter.queue_reject_task(vm, DecodeError::CurrentRequestBroken);
        }
        waiter.queue_resolve_task(vm);
    });
    let on_fail = pending_steps(vm, waiter, |vm, waiter| {
        let facts = decode_facts(waiter.image());
        let error = waiter
            .error_once_fetched(&facts)
            .unwrap_or(DecodeError::CurrentRequestBroken);
        waiter.queue_reject_task(vm, error);
    });
    // SAFETY: The node is a live img element whose current request has a shared resource request, and the steps are
    //         live cells.
    unsafe { web_html_image_element_wait_for_fetch(image.as_ptr(), on_finish, on_fail, run_pending_steps) };
}

/// Settles a decode() call that waited for the lazy load resumption steps of its img element: if those resumed the
/// fetch, the call waits for it, and otherwise it rejects.
///
/// # Safety
///
/// `waiter` must be a live cell that web_html_image_element_wait_for_lazy_load() was given.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_html_image_element_settle_decode(waiter: NonNull<c_void>, resumed: bool) {
    let vm = Vm::of_this_thread();
    // SAFETY: Guaranteed by the caller.
    let waiter = unsafe { Gc::<EmbedderCell<DecodeWaiter>>::from_non_null(waiter.cast()) };
    let waiter = DecodeWaiter::clone(&waiter);
    if !resumed {
        return waiter.queue_reject_task(vm, DecodeError::CurrentRequestChanged);
    }
    wait_for_fetch(vm, waiter);
}
