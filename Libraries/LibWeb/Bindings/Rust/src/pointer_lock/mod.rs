/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Pointer Lock, https://w3c.github.io/pointerlock/
//!
//! The user agent's pointer lock state lives here, by the id of the page it locks the pointer of. The C++ code of
//! LibWeb tells it of the input and tree changes that it follows, see Libraries/LibWeb/PointerLock/PointerLock.h.
//!
//! NB: The chrome decides who holds the pointer: a page asks it for the lock and enters the pointer lock state only once
//!     the chrome grants it. The chrome takes the lock away as the user lets go of the pointer, and hears of each lock
//!     that the page ends itself.

mod exports;
#[cfg_attr(
    not(web_idl_bindings),
    allow(dead_code, reason = "only the generated bindings use the dictionaries")
)]
pub(crate) mod pointer_lock_element_extensions;

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::HashMap;

use ak::Utf16String;
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, Realm, Trace, Vm};
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::bindings::OnMainThread;

use crate::bindings::Exception;
use crate::bindings::dom_node::DomNode;
use crate::bindings::event_target::CppEventTarget;
use crate::bindings::global_object::window_from_global_object;
use crate::bindings::interface::with_temporary_execution_context_and_callbacks;
use crate::bindings::promise::{TaskSource, queue_a_global_task};
use crate::bindings::world::on_main_thread;
use crate::bindings::world::{self, StoredPromise};
use crate::dom::document::CppDocument;
use crate::dom::event::Event;
use crate::dom::node::node_of;
use crate::html::custom_element_algorithms::document_relevant_realm;

unsafe extern "C" {
    fn gc_root_create(cell: *mut c_void) -> *mut c_void;
    fn web_pointer_lock_page_id(document: *mut c_void) -> u64;
    fn web_pointer_lock_mouse_position(
        document: *mut c_void,
        visual_viewport_x: &mut f64,
        visual_viewport_y: &mut f64,
        screen_x: &mut f64,
        screen_y: &mut f64,
    );
    fn web_pointer_lock_request(document: *mut c_void, has_transient_activation: bool);
    fn web_pointer_lock_release(document: *mut c_void, released_by_document: bool);
    fn web_pointer_lock_did_lock(document: *mut c_void);
    fn web_pointer_lock_did_unlock(document: *mut c_void);
}

/// https://w3c.github.io/pointerlock/#dfn-pointer-lock-state
#[derive(Clone, Trace)]
struct PointerLockState {
    /// https://w3c.github.io/pointerlock/#dfn-pointer-lock-target
    target: DomNode,
    /// The relevant realm of the target, whose global object the tasks of the target are queued on.
    realm: Gc<Realm>,
    /// https://w3c.github.io/pointerlock/#dfn-cursor-position
    ///
    /// When pointer lock is enabled clientX, clientY, screenX, and screenY must hold constant values as if the pointer
    /// did not move at all once pointer lock was entered.
    cursor_position: (f64, f64),
    /// Where the pointer was in the viewport of the target's document as the pointer was locked, which clientX and
    /// clientY keep reporting.
    cursor_visual_viewport_position: (f64, f64),
}

/// https://w3c.github.io/pointerlock/#dfn-lock-requests, of which a page has one at a time, which the chrome has yet to
/// answer. The requests that come in meanwhile join it.
#[derive(Trace)]
struct PendingLockRequest {
    target: DomNode,
    /// The node document of the target as it asked, which is a document of the page that the chrome answers.
    document: DomNode,
    promises: Vec<StoredPromise>,
}

#[derive(Trace)]
struct PointerLocks {
    /// The pointer lock state of each page whose pointer is locked, by the id of the page.
    locks: GcRefCell<HashMap<u64, PointerLockState>>,
    /// The lock request of each page whose request the chrome has yet to answer, by the id of the page. A page has
    /// either a pending request or a lock, never both.
    pending_requests: GcRefCell<HashMap<u64, PendingLockRequest>>,
}

static POINTER_LOCKS_CLASS: EmbedderClass<PointerLocks> = EmbedderClass::new("PointerLocks");

impl EmbedderValue for PointerLocks {
    const CLASS: &'static EmbedderClass<Self> = &POINTER_LOCKS_CLASS;
}

type PointerLocksRef = Gc<EmbedderCell<PointerLocks>>;

thread_local! {
    // NB: Keeping the root here lets the leak checker see it as reachable.
    static POINTER_LOCKS: Cell<Option<(PointerLocksRef, NonNull<c_void>)>> = const { Cell::new(None) };
}

fn pointer_locks(vm: &Vm) -> PointerLocksRef {
    if let Some((locks, _)) = POINTER_LOCKS.get() {
        return locks;
    }
    let locks = POINTER_LOCKS_CLASS.allocate(vm, |_| PointerLocks {
        locks: GcRefCell::new(HashMap::new()),
        pending_requests: GcRefCell::new(HashMap::new()),
    });
    // NB: The state lives as long as the thread, which roots its cell.
    // SAFETY: The cell is a live cell of the heap.
    let root = NonNull::new(unsafe { gc_root_create(locks.as_ptr().cast()) }).expect("a root is allocated");
    POINTER_LOCKS.set(Some((locks, root)));
    locks
}

fn pointer_lock_state(page_id: u64) -> Option<PointerLockState> {
    let (locks, _) = POINTER_LOCKS.get()?;
    locks.locks.borrow().get(&page_id).cloned()
}

/// https://w3c.github.io/pointerlock/#dfn-pointer-lock-target
pub(crate) fn pointer_lock_target(page_id: u64) -> Option<DomNode> {
    let (locks, _) = POINTER_LOCKS.get()?;
    locks.locks.borrow().get(&page_id).map(|state| state.target)
}

fn pending_request_document(page_id: u64) -> Option<DomNode> {
    let (locks, _) = POINTER_LOCKS.get()?;
    locks
        .pending_requests
        .borrow()
        .get(&page_id)
        .map(|request| request.document)
}

fn node_document(node: DomNode, cx: impl OnMainThread) -> DomNode {
    // SAFETY: The node is wrapped before anything calls into C++.
    node_of(unsafe { dom_bindings::node_document(cx, node.cell()) })
}

fn shadow_including_root(node: DomNode, cx: impl OnMainThread) -> DomNode {
    // SAFETY: The node is wrapped before anything calls into C++.
    node_of(unsafe { dom_bindings::get_root_node(cx, node.cell(), true) })
}

fn is_connected(node: DomNode, cx: impl OnMainThread) -> bool {
    dom_bindings::is_connected(cx, node.cell())
}

pub(crate) fn page_id_of_document(document: DomNode) -> u64 {
    // SAFETY: The node is a live document.
    unsafe { web_pointer_lock_page_id(document.as_ptr()) }
}

fn fire_a_pointer_lock_event(realm: Gc<Realm>, document: DomNode, event_name: &str) {
    // INTEROP: The spec fires an event that does not bubble, but most engines fire one that bubbles to the window.
    let event = Event::create(realm, event_name, true, false, false);
    // SAFETY: The node is a live document, which is an EventTarget.
    unsafe { CppEventTarget::from_raw(document.as_ptr()) }.dispatch_event(event);
}

/// The error that a lock request fails with, https://webidl.spec.whatwg.org/#dfn-error-names-table.
#[derive(Clone, Copy)]
#[repr(u32)]
enum LockRequestError {
    WrongDocument,
    NotAllowed,
    Security,
    NotSupported,
    InvalidState,
    LockRequestFailed,
}

impl LockRequestError {
    fn exception(self) -> Exception {
        let (name, message) = match self {
            Self::WrongDocument => ("WrongDocumentError", "The element is not in a focused document"),
            Self::NotAllowed => ("NotAllowedError", "Locking the pointer requires a user activation"),
            Self::Security => ("SecurityError", "The document is sandboxed from locking the pointer"),
            Self::NotSupported => ("NotSupportedError", "Unadjusted movement is not supported"),
            Self::InvalidState => ("InvalidStateError", "The pointer is locked by another document"),
            Self::LockRequestFailed => ("NotSupportedError", "The pointer could not be locked"),
        };
        Exception::Dom(name, Utf16String::from_utf8(message))
    }

    fn from_u32(value: u32) -> Self {
        [
            Self::WrongDocument,
            Self::NotAllowed,
            Self::Security,
            Self::NotSupported,
            Self::InvalidState,
            Self::LockRequestFailed,
        ][value as usize]
    }
}

/// The relevant realm of the node, which is that of its node document.
fn relevant_realm(node: DomNode, cx: impl OnMainThread) -> Gc<Realm> {
    document_relevant_realm(node_document(node, cx).as_ptr())
}

/// Queues an element task on the user interaction task source, given the element, to fire an event named
/// pointerlockerror at the element's node document and reject the promise with the error.
///
/// NB: The event goes to the element's node document as the task is queued. An element that left the document, which
///     ends its request, may be in another one by the time the task runs.
fn queue_a_task_to_fail(vm: &Vm, element: DomNode, promise: StoredPromise, error: LockRequestError) {
    let cx = on_main_thread(vm);
    let realm = relevant_realm(element, cx);
    queue_a_global_task(
        vm,
        realm.global_object(),
        TaskSource::UserInteraction,
        (node_document(element, cx), realm, promise, error as u32),
        |vm, (document, realm, promise, error)| {
            fire_a_pointer_lock_event(realm, document, "pointerlockerror");
            with_temporary_execution_context_and_callbacks(promise.realm(), || {
                promise.reject_with_exception(vm, LockRequestError::from_u32(error).exception());
            });
        },
    );
}

/// Queues an element task on the user interaction task source, given the element, to fire an event named
/// pointerlockchange at the element's node document and resolve the promise.
///
/// NB: The event goes to the element's node document as the task is queued, see queue_a_task_to_fail().
fn queue_a_task_to_succeed(vm: &Vm, element: DomNode, promise: StoredPromise) {
    let cx = on_main_thread(vm);
    let realm = relevant_realm(element, cx);
    queue_a_global_task(
        vm,
        realm.global_object(),
        TaskSource::UserInteraction,
        (node_document(element, cx), realm, promise),
        |vm, (document, realm, promise)| {
            fire_a_pointer_lock_event(realm, document, "pointerlockchange");
            with_temporary_execution_context_and_callbacks(promise.realm(), || {
                promise.resolve(vm, world::Value::UNDEFINED);
            });
        },
    );
}

/// https://w3c.github.io/pointerlock/#dom-element-requestpointerlock
pub(crate) fn request_pointer_lock(vm: &Vm, element: DomNode, promise: StoredPromise, unadjusted_movement: bool) {
    let cx = on_main_thread(vm);
    // 1. Let promise be a new promise.
    let document = node_document(element, cx);
    let cpp_document = CppDocument::from(document.downcast().expect("a node document is a document"));

    // 2. When a window is in focus, if the this's shadow-including root is the active document of a browsing context
    //    (or has an ancestor browsing context) that is not in focus:
    // NB: An element that is not connected has no document as its shadow-including root, which is no better.
    if !is_connected(element, cx) || !cpp_document.is_fully_active() || !cpp_document.has_focus() {
        // NB: A document that is not fully active runs no tasks, so the promise is rejected at once, and no event fires.
        if !cpp_document.is_fully_active() {
            with_temporary_execution_context_and_callbacks(promise.realm(), || {
                promise.reject_with_exception(vm, LockRequestError::WrongDocument.exception());
            });
            return;
        }
        // 1. Queue an element task on the user interaction task source, given this, to perform the following steps:
        //    1. Fire an event named pointerlockerror at this's node document.
        //    2. Reject promise with a "WrongDocumentError" DOMException.
        // 2. Return promise.
        return queue_a_task_to_fail(vm, element, promise, LockRequestError::WrongDocument);
    }

    // 3. If the 'relevant global object does not have transient activation and the Document has not previously
    //    released a successful pointer lock with exitPointerLock():
    //    1. Queue an element task on the user interaction task source, given this, to perform the following steps:
    //       1. Fire an event named pointerlockerror at this's node document.
    //       2. Reject promise with a "NotAllowedError" DOMException.
    //    2. Return promise.
    // 4. If this's node document's active sandboxing flag set has the sandboxed pointer lock browsing context flag set:
    //    1. Queue an element task on the user interaction task source, given this, to perform the following steps:
    //       1. Fire an event named pointerlockerror at this's node document.
    //       2. Reject promise with a "SecurityError" DOMException.
    //    2. Return promise.
    // NB: The chrome decides these as it answers the lock request, see handle_lock_request_response(), as it does not
    //     take the page's word for them. It hears whether the window has transient activation, which it may only doubt.
    let has_transient_activation = window_from_global_object(relevant_realm(element, cx).global_object())
        .is_some_and(|window| window.has_transient_activation());

    // 5. If options["unadjustedMovement"] is true and the platform does not support unadjustedMovement:
    // NB: The chrome reports the movement of the pointer as the platform adjusts it.
    if unadjusted_movement {
        // 1. Queue an element task on the user interaction task source, given this, to perform the following steps:
        //    1. Fire an event named pointerlockerror at this's node document.
        //    2. Reject promise with a "NotSupportedError" DOMException.
        // 2. Return promise.
        return queue_a_task_to_fail(vm, element, promise, LockRequestError::NotSupported);
    }

    // 6. Enqueue the following steps to the lock requests queue:
    // NB: The user agent's pointer lock state lives on the main thread, so the steps run here, in the order the
    //     requests come in.
    let page_id = page_id_of_document(document);
    let current_target = pointer_lock_target(page_id);

    // 1. If the user agent's pointer-lock target is an element whose shadow-including root is not equal to this's
    //    shadow-including root, then:
    // NB: The document of a pending request is as good as the root of the pointer-lock target, as the chrome is about to
    //     lock the pointer for it. A request of that document joins the pending one below, also when the element that
    //     asked first left the document since, which locks nothing, see handle_lock_request_response().
    let root = shadow_including_root(element, cx);
    if current_target
        .map(|node| shadow_including_root(node, cx))
        .or_else(|| pending_request_document(page_id))
        .is_some_and(|locked_root| locked_root != root)
    {
        // 1. Queue an element task on the user interaction task source, given this, to perform the following steps:
        //    1. Fire an event named pointerlockerror at this's node document.
        //    2. Reject promise with a "InvalidStateError" DOMException.
        return queue_a_task_to_fail(vm, element, promise, LockRequestError::InvalidState);
    }

    // 2. If the user agent's pointer-lock target's shadow-including root is equal to this's shadow-including root and
    //    options are equivalent to the current pointer-lock options, then:
    // NB: The pointer-lock options are always the default ones, see step 5.
    if current_target.is_some() {
        // 1. Set pointer-lock target to this.
        if let Some(state) = pointer_locks(vm).locks.borrow_mut(vm).get_mut(&page_id) {
            state.target = element;
        }

        // 2. Queue an element task on the user interaction task source, given this, to perform the following steps:
        //    1. Fire an event named pointerlockchange at this's node document.
        //    2. Resolve the promise.
        return queue_a_task_to_succeed(vm, element, promise);
    }

    // 3. If pointer-lock target is null, or options is not equivalent to the current pointer-lock options, process the
    //    lock request and handle response upon fulfillment:
    // NB: A request that comes in while the chrome has yet to answer another one of the document gets the same answer,
    //     for the element that asked last.
    if let Some(request) = pointer_locks(vm).pending_requests.borrow_mut(vm).get_mut(&page_id) {
        request.target = element;
        request.promises.push(promise);
        return;
    }
    pointer_locks(vm).pending_requests.borrow_mut(vm).insert(
        page_id,
        PendingLockRequest {
            target: element,
            document,
            promises: vec![promise],
        },
    );
    // SAFETY: The node is a live document.
    unsafe { web_pointer_lock_request(document.as_ptr(), has_transient_activation) };

    // 7. Return promise.
}

/// The chrome's responses to a lock request, those of Web::PointerLockResponse.
const GRANTED: u8 = 0;
const DENIED_WITHOUT_ACTIVATION: u8 = 1;
const DENIED_AS_SANDBOXED: u8 = 2;
const DENIED_AS_LOCKED_BY_ANOTHER_DOCUMENT: u8 = 3;

/// Handles the chrome's response to the page's lock request, continuing step 6.3 of requestPointerLock().
fn handle_lock_request_response(vm: &Vm, page_id: u64, response: u8) {
    let cx = on_main_thread(vm);
    // NB: A page has one lock request at a time, so the response is to that one. Its promises stay in the table, which
    //     the collector traces, until each has its task.
    let Some((locks, _)) = POINTER_LOCKS.get() else {
        return;
    };
    let Some((element, request_document, promise_count)) = locks
        .pending_requests
        .borrow()
        .get(&page_id)
        .map(|request| (request.target, request.document, request.promises.len()))
    else {
        return;
    };
    let promise_at = |index: usize| {
        locks
            .pending_requests
            .borrow()
            .get(&page_id)
            .map(|request| request.promises[index])
    };
    let document = node_document(element, cx);

    // NB: An element that left its document while the chrome answered locks nothing, and neither does one that is in
    //     another document by now, for which the chrome did not decide the request. The chrome locked the pointer for the
    //     page that asked already, so it hears from that page that it let go.
    let element_can_lock = is_connected(element, cx)
        && document
            .downcast()
            .is_some_and(|document| CppDocument::from(document).is_fully_active())
        && document == request_document;
    if response != GRANTED || !element_can_lock {
        if response == GRANTED {
            // SAFETY: The node is a live document.
            unsafe { web_pointer_lock_release(request_document.as_ptr(), false) };
        }
        // 1. If the lock request failed:
        //    1. Queue an element task on the user interaction task source, given this, to perform the following steps:
        //       1. Fire an event named pointerlockerror at this's node document.
        //       2. Reject promise with a "NotSupportedError" DOMException.
        // NB: See steps 3, 4 and 6.1 for the errors of what the chrome decides.
        let error = match response {
            DENIED_WITHOUT_ACTIVATION => LockRequestError::NotAllowed,
            DENIED_AS_SANDBOXED => LockRequestError::Security,
            DENIED_AS_LOCKED_BY_ANOTHER_DOCUMENT => LockRequestError::InvalidState,
            _ => LockRequestError::LockRequestFailed,
        };
        for promise in (0..promise_count).filter_map(promise_at) {
            queue_a_task_to_fail(vm, element, promise, error);
        }
        forget_pending_request(vm, page_id);
        return;
    }

    // 2. If the lock request succeed:
    //    1. Enter pointer lock state by performing the following:
    //       1. Set the user agent's pointer-lock target to this.
    //       2. Set the user agent's cursor position to the current system mouse location.
    //       3. Set the pointer-lock options to options.
    let (mut visual_viewport_x, mut visual_viewport_y, mut screen_x, mut screen_y) = (0.0, 0.0, 0.0, 0.0);
    // SAFETY: The node is a live document, whose node navigable is not null as it is fully active.
    unsafe {
        web_pointer_lock_mouse_position(
            document.as_ptr(),
            &mut visual_viewport_x,
            &mut visual_viewport_y,
            &mut screen_x,
            &mut screen_y,
        );
    }
    pointer_locks(vm).locks.borrow_mut(vm).insert(
        page_id,
        PointerLockState {
            target: element,
            realm: relevant_realm(element, cx),
            cursor_position: (screen_x, screen_y),
            cursor_visual_viewport_position: (visual_viewport_x, visual_viewport_y),
        },
    );
    //    2. Queue an element task on the user interaction task source, given this, to perform the following steps:
    //       1. Fire an event named pointerlockchange at this's node document.
    //       2. Resolve the promise.
    for promise in (0..promise_count).filter_map(promise_at) {
        queue_a_task_to_succeed(vm, element, promise);
    }
    forget_pending_request(vm, page_id);

    // NB: A pointer capture ends as the pointer is locked.
    // SAFETY: The node is a live document.
    unsafe { web_pointer_lock_did_lock(document.as_ptr()) };
}

fn forget_pending_request(vm: &Vm, page_id: u64) {
    if let Some((locks, _)) = POINTER_LOCKS.get() {
        locks.pending_requests.borrow_mut(vm).remove(&page_id);
    }
}

/// How the pointer lock of a page ends, which the chrome hears of unless it ended the lock itself.
#[derive(Clone, Copy, PartialEq)]
enum LockEnd {
    /// The document released the lock with exitPointerLock().
    ReleasedByDocument,
    /// The page ended the lock otherwise, as its target left the document.
    Released,
    /// The chrome took the lock away, as the user let go of the pointer.
    Lost,
}

/// https://w3c.github.io/pointerlock/#dfn-exit-pointer-lock, given the user agent's pointer-lock target.
fn exit_pointer_lock(vm: &Vm, page_id: u64, end: LockEnd) {
    let cx = on_main_thread(vm);
    let Some(state) = POINTER_LOCKS
        .get()
        .and_then(|(locks, _)| locks.locks.borrow_mut(vm).remove(&page_id))
    else {
        return;
    };
    let document = node_document(state.target, cx);

    // 1. The system mouse cursor must be displayed again and positioned at cursor position.
    // NB: The chrome shows the cursor again as it lets go of the pointer.
    if end != LockEnd::Lost {
        // SAFETY: The node is a live document.
        unsafe { web_pointer_lock_release(document.as_ptr(), end == LockEnd::ReleasedByDocument) };
    }
    // NB: The hover catches up with where the pointer rests, which it did not follow while the pointer was locked.
    // SAFETY: The node is a live document.
    unsafe { web_pointer_lock_did_unlock(document.as_ptr()) };

    // 2. Queue an element task on the user interaction task source to fire an event named pointerlockchange at the
    //    given element's node document.
    // NB: That is the document the element was in as the lock ended, which an element that left it for another document
    //     no longer is by the time the task runs.
    queue_a_global_task(
        vm,
        state.realm.global_object(),
        TaskSource::UserInteraction,
        (document, state.realm),
        |_, (document, realm)| fire_a_pointer_lock_event(realm, document, "pointerlockchange"),
    );

    // 3. Exit the pointer lock state by setting pointer-lock target, pointer-lock options, and cursor position to null.
    // NB: The state left the table above.
}

/// https://w3c.github.io/pointerlock/#dom-document-exitpointerlock
pub(crate) fn exit_pointer_lock_of_document(vm: &Vm, document: DomNode) {
    let cx = on_main_thread(vm);
    let page_id = page_id_of_document(document);

    // 1. If the user agent's pointer-lock target is null, then return.
    let Some(target) = pointer_lock_target(page_id) else {
        return;
    };

    // 2. If pointer-lock target's shadow-including root is not equal to this's node document, return.
    if shadow_including_root(target, cx) != document {
        return;
    }

    // 3. Exit pointer lock with the user agent's pointer-lock target.
    exit_pointer_lock(vm, page_id, LockEnd::ReleasedByDocument);
}

/// https://w3c.github.io/pointerlock/#dom-documentorshadowroot-pointerlockelement
pub(crate) fn pointer_lock_element(document_or_shadow_root: DomNode, cx: impl OnMainThread) -> Option<DomNode> {
    // Returns null if lock is pending or if pointer is unlocked.
    // NB: A page whose lock request is pending has no pointer-lock target yet.
    let target = pointer_lock_target(page_id_of_document(node_document(document_or_shadow_root, cx)))?;
    // SAFETY: The node is wrapped before anything calls into C++.
    unsafe { dom_bindings::pointer_lock_element(cx, document_or_shadow_root.cell(), target.cell()) }.map(node_of)
}

/// Pointer lock must be exited if the pointer-lock target becomes disconnected.
///
/// NB: The target of a pending request is looked at as the chrome answers, see handle_lock_request_response().
fn removing_steps(vm: &Vm, page_id: u64) {
    let cx = on_main_thread(vm);
    if pointer_lock_target(page_id).is_some_and(|target| !is_connected(target, cx)) {
        exit_pointer_lock(vm, page_id, LockEnd::Released);
    }
}

/// The pointer-lock target of an unloaded document is no longer on the screen.
///
/// NB: Nor does an unloaded document keep its pending lock request. The chrome hears that it let go of it.
fn unloading_cleanup_steps(vm: &Vm, page_id: u64, document: DomNode) {
    let cx = on_main_thread(vm);
    if pending_request_document(page_id) == Some(document) {
        forget_pending_request(vm, page_id);
        // SAFETY: The node is a live document.
        unsafe { web_pointer_lock_release(document.as_ptr(), false) };
    }
    if pointer_lock_target(page_id).is_some_and(|target| node_document(target, cx) == document) {
        exit_pointer_lock(vm, page_id, LockEnd::Released);
    }
}

/// The page ends its pointer lock as it closes, and forgets its pending lock request, so that neither keeps a node of
/// the page alive.
fn release_pointer_lock(vm: &Vm, page_id: u64) {
    // NB: The chrome hears that the page let go of the lock it asked for.
    if let Some(document) = pending_request_document(page_id) {
        forget_pending_request(vm, page_id);
        // SAFETY: The node is a live document.
        unsafe { web_pointer_lock_release(document.as_ptr(), false) };
    }
    exit_pointer_lock(vm, page_id, LockEnd::Released);
}

/// The chrome took the pointer lock of the page away.
fn lose_pointer_lock(vm: &Vm, page_id: u64) {
    exit_pointer_lock(vm, page_id, LockEnd::Lost);
}
