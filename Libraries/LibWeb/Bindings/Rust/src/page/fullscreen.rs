/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The requests to enter and to exit fullscreen, https://fullscreen.spec.whatwg.org/, whose steps that run in parallel
//! the page takes one request at a time, as they wait for the window and for the other processes of the tab. The
//! fullscreen state of the documents and elements is in dom/fullscreen.rs of libweb_rust.

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::VecDeque;

use libjs_rust::api::{GcRefCell, Trace, Value, Vm};
use libweb_rust::dom::fullscreen::{self, FullscreenRequestType};
use libweb_rust::dom::node::NodeCell;
use libwebcommon_rust::html::cross_process_id::CrossProcessId;

use super::page_client::FullscreenClientRequest;
use super::state::{PageState, PageStateRef};
use crate::bindings::Exception;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::with_temporary_execution_context_and_callbacks;
use crate::bindings::promise::{deferred_invoke, promise_from_abi};
use crate::bindings::world::{StoredPromise, on_main_thread};
use crate::dom::document::{CppDocument, document_from, document_of};
use crate::permissions_policy::permissions_policy::PolicyControlledFeature;

unsafe extern "C" {
    /// Writes the ID of the navigable of the document, if another process holds the container of that.
    fn web_page_hosted_root_of(document: *mut c_void, id: &mut CrossProcessId) -> bool;
    /// Runs step 15 of exiting fullscreen the document.
    fn web_page_unfullscreen_descendant_documents(document: *mut c_void);
    /// Has the traversable of the page take a viewport size that it holds back for a rendering update in flight.
    fn web_page_take_held_viewport_size(page: *mut c_void);
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FullscreenRequester {
    Bindings,
    WebDriver,
}

/// Why a request to enter fullscreen fails.
#[derive(Clone, Copy)]
enum RequestError {
    ElementReadyCheckFailed,
    UnsupportedElement,
    NoTransientUserActivation,
    ElementNodeDocIsNotPendingDoc,
}

impl RequestError {
    fn exception(self) -> Exception {
        Exception::type_error(match self {
            Self::ElementReadyCheckFailed => "Element ready check failed",
            Self::UnsupportedElement => "Not supported element",
            Self::NoTransientUserActivation => "No transient user activation available to consume",
            Self::ElementNodeDocIsNotPendingDoc => "Element's node document is not pending doc",
        })
    }
}

/// Where a request is with the containers above its document. One can be held by another process, along with the
/// containers above it, which then does the rest of the work and tells when it is done.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ContainerChain {
    NotStarted,
    /// The container of the navigable with the ID is in another process.
    InAnotherProcess(CrossProcessId),
    Complete,
}

#[derive(Clone, Trace)]
struct Enter {
    element: DomNode,
    pending_document: CppDocument,
    #[gc(untraced = "it holds no GC cells")]
    error: Option<RequestError>,
    promise: Option<StoredPromise>,
    #[gc(untraced = "it holds no GC cells")]
    request_type: FullscreenRequestType,
    #[gc(untraced = "it holds no GC cells")]
    container_chain: ContainerChain,
}

#[derive(Clone, Trace)]
struct Exit {
    document: CppDocument,
    resize: bool,
    promise: Option<StoredPromise>,
    /// The navigable, of a document that another process holds, whose exit this one continues.
    #[gc(untraced = "it holds no GC cells")]
    requesting_navigable: Option<CrossProcessId>,
    #[gc(untraced = "it holds no GC cells")]
    container_chain: ContainerChain,
}

#[derive(Clone, Trace)]
enum Operation {
    Enter(Enter),
    Exit(Exit),
}

impl Operation {
    fn container_chain(&mut self) -> &mut ContainerChain {
        match self {
            Self::Enter(enter) => &mut enter.container_chain,
            Self::Exit(exit) => &mut exit.container_chain,
        }
    }
}

#[derive(Default, Trace)]
pub(super) struct Fullscreen {
    /// The operations in the order that they were asked for. The first one is under way.
    operations: GcRefCell<VecDeque<Operation>>,
    viewport_is_fullscreen: Cell<bool>,
    /// Whether the UI process was asked to make the window fullscreen, or the other way around, and has not yet.
    is_window_changing: Cell<bool>,
    is_processing: Cell<bool>,
}

fn hosted_root_of(document: &CppDocument) -> Option<CrossProcessId> {
    let mut id = CrossProcessId::default();
    // SAFETY: The document is live.
    unsafe { web_page_hosted_root_of(document.as_ptr(), &mut id) }.then_some(id)
}

/// https://fullscreen.spec.whatwg.org/#fullscreen-element-ready-check
fn is_ready_for_fullscreen(vm: &Vm, element: DomNode) -> bool {
    // A fullscreen element ready check for an element element returns true if all of the following are true, and false
    // otherwise:
    // * element is connected.
    // * element namespace is not the HTML namespace or element’s popover visibility state is hidden.
    fullscreen::is_connected_and_no_popover(on_main_thread(vm), element.cell())
        // * element’s node document is allowed to use the "fullscreen" feature.
        && document_of(vm, element.cell()).is_allowed_to_use_feature(PolicyControlledFeature::Fullscreen)
}

/// Steps 11 to 13 of requesting fullscreen for the element. The walk stops at the navigable whose container another
/// process holds, whose ID this answers. That process runs the steps for the container and the containers above it.
/// https://fullscreen.spec.whatwg.org/#dom-element-requestfullscreen
fn fullscreen_element_and_its_containers(
    vm: &Vm,
    element: &NodeCell,
    request_type: FullscreenRequestType,
    is_requested_element: bool,
) -> Option<CrossProcessId> {
    let cx = on_main_thread(vm);
    let last = fullscreen::fullscreen_element_and_its_containers(cx, element, request_type, is_requested_element);
    hosted_root_of(&document_from(last))
}

/// https://fullscreen.spec.whatwg.org/#dom-element-requestfullscreen
pub(crate) fn request_fullscreen(
    vm: &Vm,
    element: DomNode,
    promise: Option<StoredPromise>,
    requester: FullscreenRequester,
    request_type: FullscreenRequestType,
) {
    // 1. Let pendingDoc be this’s node document.
    let pending_document = document_of(vm, element.cell());

    // 3. If pendingDoc is not fully active, then reject promise with a TypeError exception and return promise.
    if !pending_document.is_fully_active() {
        if let Some(promise) = promise {
            promise.reject_with_exception(vm, Exception::type_error("Document not fully active."));
        }
        return;
    }

    // 4. Let error be false.
    // 5. If any of the following conditions are false, then set error to true:
    let window = pending_document.window();
    let error = {
        // * This’s namespace is the HTML namespace or this is an SVG svg or MathML math element. [SVG] [MATHML]
        // * This is not a dialog element.
        if !fullscreen::is_supported_element(on_main_thread(vm), element.cell()) {
            Some(RequestError::UnsupportedElement)
        }
        // * The fullscreen element ready check for this returns true.
        else if !is_ready_for_fullscreen(vm, element) {
            Some(RequestError::ElementReadyCheckFailed)
        }
        // FIXME: * Fullscreen is supported.
        // * This’s relevant global object has transient activation or the algorithm is triggered by a user generated
        //   orientation change.
        // FIXME: Handle user generated orientation changes.
        // FIXME: Spec issue: We don't require transient activations for WebDriver.
        //        https://github.com/w3c/webdriver/issues/1888
        else if requester != FullscreenRequester::WebDriver
            && !window.as_ref().is_some_and(|window| window.has_transient_activation())
        {
            Some(RequestError::NoTransientUserActivation)
        } else {
            None
        }
    };

    // 6. If error is false, then consume user activation given pendingDoc’s relevant global object.
    if let Some(window) = window.filter(|_| error.is_none()) {
        window.consume_user_activation();
    }

    // 7. Return promise, and run the remaining steps in parallel.
    let page = PageState::of_document(&pending_document);
    let fullscreen = &page.fullscreen;
    fullscreen.operations.borrow_mut(vm).push_back(Operation::Enter(Enter {
        element,
        pending_document,
        error,
        promise,
        request_type,
        container_chain: ContainerChain::NotStarted,
    }));
    // NB: If this request is first in line and must wait for the UI process, we can send it while the caller's script is
    //     still running. Processing stops at step 8 until the UI process answers.
    if fullscreen.operations.borrow().len() == 1 && error.is_none() && !fullscreen.viewport_is_fullscreen.get() {
        process_operations(vm, page);
    } else {
        // NB: Otherwise defer processing so we don't settle the promise synchronously.
        deferred_invoke(vm, page, process_operations);
    }
}

/// https://fullscreen.spec.whatwg.org/#exit-fullscreen
pub(crate) fn exit_fullscreen(
    vm: &Vm,
    document: &CppDocument,
    promise: Option<StoredPromise>,
    requesting_navigable: Option<CrossProcessId>,
) {
    let Some((document, resize)) = fullscreen::exit_fullscreen(on_main_thread(vm), document.cell()) else {
        if let Some(promise) = promise {
            let message = "Document not fully active or no fullscreen element.";
            promise.reject_with_exception(vm, Exception::type_error(message));
        }
        return;
    };

    // 8. Return promise, and run the remaining steps in parallel.
    enqueue_exit(vm, document_from(document), resize, promise, requesting_navigable);
}

fn enqueue_exit(
    vm: &Vm,
    document: CppDocument,
    resize: bool,
    promise: Option<StoredPromise>,
    requesting_navigable: Option<CrossProcessId>,
) {
    let page = PageState::of_document(&document);
    page.fullscreen
        .operations
        .borrow_mut(vm)
        .push_back(Operation::Exit(Exit {
            document,
            resize,
            promise,
            requesting_navigable,
            container_chain: ContainerChain::NotStarted,
        }));
    // NOTE: Processing is deferred because the spec says "run the remaining steps in parallel", meaning the caller's
    //       synchronous JS should complete before we process the operation.
    deferred_invoke(vm, page, process_operations);
}

/// Runs script.
fn process_operations(vm: &Vm, page: PageStateRef) {
    // NOTE: Resolving/rejecting promises during processing may trigger JS microtasks that re-enter this function (e.g.,
    //       JS calls exitFullscreen() after a requestFullscreen() promise resolves). The outer call's loop will pick up
    //       newly enqueued items.
    if page.fullscreen.is_processing.replace(true) {
        return;
    }
    loop {
        let Some(front) = page.fullscreen.operations.borrow().front().cloned() else {
            break;
        };
        let document = match &front {
            Operation::Enter(enter) => &enter.pending_document,
            Operation::Exit(exit) => &exit.document,
        };
        let realm = document.relevant_settings_object().realm();
        let is_processed = with_temporary_execution_context_and_callbacks(realm, || match &front {
            Operation::Enter(enter) => page.process_enter(vm, enter),
            Operation::Exit(exit) => page.process_exit(vm, exit),
        });
        if !is_processed {
            break;
        }
        page.fullscreen.operations.borrow_mut(vm).pop_front();
    }
    page.fullscreen.is_processing.set(false);
}

impl PageState {
    /// Whether the window is fullscreen, or not, as `is_fullscreen` says. If not, the UI process is asked to change that,
    /// and the operation under way waits for it.
    fn ensure_window_is_fullscreen(&self, is_fullscreen: bool) -> bool {
        if self.fullscreen.viewport_is_fullscreen.get() == is_fullscreen {
            return true;
        }
        if !self.fullscreen.is_window_changing.replace(true) {
            self.client.request_fullscreen(if is_fullscreen {
                FullscreenClientRequest::EnterWindow
            } else {
                FullscreenClientRequest::ExitWindow
            });
        }
        false
    }

    /// Has the operation under way wait for the process that holds the container of the navigable with the ID.
    fn wait_for_containers(&self, vm: &Vm, hosted_root: CrossProcessId, request: FullscreenClientRequest) {
        if let Some(operation) = self.fullscreen.operations.borrow_mut(vm).front_mut() {
            *operation.container_chain() = ContainerChain::InAnotherProcess(hosted_root);
        }
        self.client.request_fullscreen(request);
    }

    /// The steps that run in parallel of a request to enter fullscreen. Answers whether they are done.
    /// https://fullscreen.spec.whatwg.org/#dom-element-requestfullscreen
    fn process_enter(&self, vm: &Vm, enter: &Enter) -> bool {
        // NB: The process holding the container above this one runs steps 12 and 13 for the rest of the chain, and the
        //     promise waits for it.
        if matches!(enter.container_chain, ContainerChain::InAnotherProcess(_)) {
            return false;
        }

        if enter.container_chain == ContainerChain::NotStarted {
            let mut error = enter.error;
            // 8. If error is false, then resize pendingDoc's node navigable's top-level traversable's active document's
            //    viewport's dimensions, optionally taking into account options["navigationUI"]:
            if error.is_none() {
                if !self.ensure_window_is_fullscreen(true) {
                    return false;
                }

                // 9. If any of the following conditions are false, then set error to true:
                //    * This's node document is pendingDoc.
                //    * The fullscreen element ready check for this returns true.
                if document_of(vm, enter.element.cell()).as_ptr() != enter.pending_document.as_ptr() {
                    error = Some(RequestError::ElementNodeDocIsNotPendingDoc);
                } else if !is_ready_for_fullscreen(vm, enter.element) {
                    error = Some(RequestError::ElementReadyCheckFailed);
                }
            }

            // 10. If error is true:
            if let Some(error) = error {
                // 1. Append (fullscreenerror, this) to pendingDoc's list of pending fullscreen events.
                fullscreen::append_fullscreen_error(
                    on_main_thread(vm),
                    enter.pending_document.cell(),
                    enter.element.cell(),
                    enter.request_type,
                );

                // 2. Reject promise with a TypeError exception and terminate these steps.
                if let Some(promise) = enter.promise {
                    promise.reject_with_exception(vm, error.exception());
                }
                return true;
            }

            // 11 to 13.
            let hosted_root = fullscreen_element_and_its_containers(vm, enter.element.cell(), enter.request_type, true);
            if let Some(hosted_root) = hosted_root {
                let request = FullscreenClientRequest::EnterContainer(hosted_root, enter.request_type);
                self.wait_for_containers(vm, hosted_root, request);
                return false;
            }
        }

        // 14. Resolve promise with undefined.
        if let Some(promise) = enter.promise {
            promise.resolve(vm, Value::UNDEFINED);
        }
        true
    }

    /// The steps that run in parallel of a request to exit fullscreen. Answers whether they are done.
    /// https://fullscreen.spec.whatwg.org/#exit-fullscreen
    fn process_exit(&self, vm: &Vm, exit: &Exit) -> bool {
        let cx = on_main_thread(vm);
        // Resolves the promise, and where the exit continues one of a document that another process holds, tells that
        // process that the documents above it have left fullscreen.
        let finish = || {
            if let Some(promise) = exit.promise {
                promise.resolve(vm, Value::UNDEFINED);
            }
            if let Some(navigable) = exit.requesting_navigable {
                self.client
                    .request_fullscreen(FullscreenClientRequest::DidExitContainer(navigable));
            }
            true
        };

        // FIXME: 9. Run the fully unlock the screen orientation steps with doc.

        // 10. If resize is true, resize doc's viewport to its "normal" dimensions.
        if exit.resize && !self.ensure_window_is_fullscreen(false) {
            return false;
        }

        // 11. If doc's fullscreen element is null, then resolve promise with undefined and terminate these steps.
        // 12. Let exitDocs be the result of collecting documents to unfullscreen given doc.
        let Some(last_exit_document) = fullscreen::last_document_to_unfullscreen(cx, exit.document.cell()) else {
            return finish();
        };

        // NB: The collection stops at the document whose container another process holds. That process continues it from
        //     the container, and this exit waits for it: the resize the process holding the top-level traversable decides
        //     on comes before any document leaves fullscreen.
        match exit.container_chain {
            ContainerChain::NotStarted => {
                if last_exit_document.is_simple
                    && let Some(hosted_root) = hosted_root_of(&document_from(last_exit_document.document))
                {
                    let request = FullscreenClientRequest::ExitContainer(hosted_root);
                    self.wait_for_containers(vm, hosted_root, request);
                    return false;
                }
            }
            ContainerChain::InAnotherProcess(_) => return false,
            ContainerChain::Complete => {}
        }

        // 13. Let descendantDocs be an ordered set consisting of doc's descendant navigables' active documents whose
        //     fullscreen element is non-null, if any, in tree order.
        // 14. For each exitDoc in exitDocs:
        fullscreen::unfullscreen_documents(cx, exit.document.cell(), exit.resize);

        // 15. For each descendantDoc in descendantDocs:
        // SAFETY: The document is live.
        unsafe { web_page_unfullscreen_descendant_documents(exit.document.as_ptr()) };

        // 16. Resolve promise with undefined.
        finish()
    }

    /// Goes on with the operation under way, as the process that holds the container of the navigable with the ID is done.
    fn did_complete_containers(page: PageStateRef, hosted_root: CrossProcessId, enters: bool) {
        let vm = Vm::of_this_thread();
        {
            let mut operations = page.fullscreen.operations.borrow_mut(vm);
            let Some(operation) = operations.front_mut() else {
                return;
            };
            if matches!(operation, Operation::Enter(_)) != enters
                || *operation.container_chain() != ContainerChain::InAnotherProcess(hosted_root)
            {
                return;
            }
            *operation.container_chain() = ContainerChain::Complete;
        }
        process_operations(vm, page);
    }
}

/// See [`request_fullscreen`].
pub(super) fn request_fullscreen_without_promise(element: &NodeCell) {
    request_fullscreen(
        Vm::of_this_thread(),
        DomNode::from(element),
        None,
        FullscreenRequester::Bindings,
        FullscreenRequestType::Standard,
    );
}

/// See [`request_fullscreen`], for WebDriver, which does not need the user to have activated the page.
///
/// # Safety
///
/// The promise must be a live WebIDL::Promise. Runs script.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_page_request_fullscreen_for_webdriver(element: &NodeCell, promise: NonNull<c_void>) {
    request_fullscreen(
        Vm::of_this_thread(),
        DomNode::from(element),
        // SAFETY: Guaranteed by the caller.
        Some(StoredPromise::from(unsafe { promise_from_abi(promise.as_ptr()) })),
        FullscreenRequester::WebDriver,
        FullscreenRequestType::Standard,
    );
}

/// See [`exit_fullscreen`].
#[unsafe(no_mangle)]
pub extern "C" fn web_page_exit_fullscreen(
    document: &LentCppCell<cpp_class::Document>,
    requesting_navigable: &CrossProcessId,
) {
    let document = CppDocument::from_lent(document);
    exit_fullscreen(Vm::of_this_thread(), &document, None, Some(*requesting_navigable));
}

/// Runs the steps of exiting fullscreen that run in parallel, for the document, without a promise.
pub(super) fn run_remaining_exit_fullscreen_steps(document: &NodeCell, resize: bool) {
    let vm = Vm::of_this_thread();
    enqueue_exit(vm, document_of(vm, document), resize, None, None);
}

/// Makes the container of a navigable that another process holds fullscreen, with the containers above it. Answers whether
/// yet another process holds one of those, with the ID of the navigable that it contains.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_fullscreen_container(
    container: &NodeCell,
    request_type: FullscreenRequestType,
    hosted_root: &mut CrossProcessId,
) -> bool {
    let vm = Vm::of_this_thread();
    let result = fullscreen_element_and_its_containers(vm, container, request_type, false);
    *hosted_root = result.unwrap_or_default();
    result.is_some()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_page_set_viewport_is_fullscreen(page: PageStateRef, is_fullscreen: bool) {
    let fullscreen = &page.fullscreen;
    if fullscreen.viewport_is_fullscreen.get() == is_fullscreen {
        return;
    }

    // NB: Resolving a fullscreen promise can run script that reads the new viewport dimensions immediately.
    // SAFETY: The page is live.
    unsafe { web_page_take_held_viewport_size(page.page()) };

    fullscreen.viewport_is_fullscreen.set(is_fullscreen);
    fullscreen.is_window_changing.set(false);
    process_operations(Vm::of_this_thread(), page);
}

// AD-HOC: The UI process makes the window fullscreen only for user activation from input it delivered. A request it
//         refuses fails as one without transient activation does, instead of waiting for the window forever.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_did_deny_fullscreen_window(page: PageStateRef) {
    let vm = Vm::of_this_thread();
    let fullscreen = &page.fullscreen;
    if !fullscreen.is_window_changing.get() || fullscreen.viewport_is_fullscreen.get() {
        return;
    }
    match fullscreen.operations.borrow_mut(vm).front_mut() {
        Some(Operation::Enter(enter))
            if enter.container_chain == ContainerChain::NotStarted && enter.error.is_none() =>
        {
            enter.error = Some(RequestError::NoTransientUserActivation);
        }
        _ => return,
    }
    fullscreen.is_window_changing.set(false);
    process_operations(vm, page);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_page_container_fullscreen_complete(page: PageStateRef, hosted_root: &CrossProcessId) {
    PageState::did_complete_containers(page, *hosted_root, true);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_page_container_unfullscreen_complete(page: PageStateRef, hosted_root: &CrossProcessId) {
    PageState::did_complete_containers(page, *hosted_root, false);
}
