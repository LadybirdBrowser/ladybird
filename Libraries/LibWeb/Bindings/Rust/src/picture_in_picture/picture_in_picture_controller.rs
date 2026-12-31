/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Runs the steps that the spec enqueues to a traversable navigable's picture-in-picture parallel queue, and tracks the
//! window that the UI process shows for this page. The UI shows a single window, so a page has at most one open.

use core::cell::Cell;
use std::collections::VecDeque;

use ak::Utf16String;
use libgfx_rust::IntSize;
use libjs_rust::api::{GcRefCell, Trace, Vm};
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::fullscreen;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::html::picture_in_picture_player;

use super::picture_in_picture_event::fire_a_picture_in_picture_event;
use super::picture_in_picture_window::{PictureInPictureWindow, window_of_video};
use crate::bindings::Exception;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{
    Ref, interface_object_ref, settings_object_of_node_document, with_temporary_execution_context_and_callbacks,
};
use crate::bindings::promise::{TaskSource, queue_a_global_task};
use crate::bindings::world::{StoredPromise, on_main_thread};
use crate::dom::document::{CppDocument, document_of};
use crate::html::html_media_element::queue_a_global_task_on_the_media_element_event_task_source as queue_a_media_global_task;
use crate::html::navigable::CppNavigable;
use crate::page::state::{PageState, PageStateRef};
use crate::permissions_policy::permissions_policy::PolicyControlledFeature;

#[derive(Clone, Copy, Trace)]
struct Request {
    video: DomNode,
    promise: StoredPromise,
}

#[derive(Clone, Trace)]
enum Operation {
    Request(Request),
    Exit(CppDocument, Option<StoredPromise>),
    CloseWindow(Ref<PictureInPictureWindow>),
    UserInterfaceClosedWindow(Ref<PictureInPictureWindow>),
}

#[derive(Clone, Trace)]
struct WindowAwaitingOpen {
    request: Request,
    traversable: CppNavigable,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WindowIsOpenInUserInterface {
    No,
    Yes,
}

#[derive(Default, Trace)]
pub(crate) struct PictureInPictureController {
    is_supported: Cell<bool>,
    pending_operations: GcRefCell<VecDeque<Operation>>,
    window_awaiting_open: GcRefCell<Option<WindowAwaitingOpen>>,
    open_window: GcRefCell<Option<Ref<PictureInPictureWindow>>>,
}

fn resolve_with_window(vm: &Vm, promise: StoredPromise, window: Option<Ref<PictureInPictureWindow>>) {
    with_temporary_execution_context_and_callbacks(promise.realm(), || match window {
        Some(window) => promise.resolve(vm, window),
        None => promise.resolve(vm, ()),
    });
}

fn reject_promise_with_invalid_state_error(vm: &Vm, promise: StoredPromise, message: &str) {
    with_temporary_execution_context_and_callbacks(promise.realm(), || {
        promise.reject_with_exception(vm, Exception::dom("InvalidStateError", message));
    });
}

fn picture_in_picture_element(vm: &Vm, document: &CppDocument) -> Option<DomNode> {
    dom_bindings::picture_in_picture_element_of_document(on_main_thread(vm), document.cell()).map(DomNode::from)
}

fn is_picture_in_picture_element(vm: &Vm, video: DomNode) -> bool {
    picture_in_picture_element(vm, &document_of(vm, video.cell())) == Some(video)
}

fn set_picture_in_picture_element(vm: &Vm, document: &CppDocument, element: Option<DomNode>) {
    let element = element.as_ref().map(DomNode::cell);
    dom_bindings::set_picture_in_picture_element(on_main_thread(vm), document.cell(), element);
}

/// Removes the promise from the pending ones of requestPictureInPicture() of the video. Answers whether it was one, which
/// it is not once the disable Picture-in-Picture steps rejected it.
fn take_pending_promise(vm: &Vm, request: &Request) -> bool {
    let Request { video, promise } = request;
    dom_bindings::take_pending_picture_in_picture_promise(on_main_thread(vm), video.cell(), (*promise).into())
}

/// Whether script of the document can have a video enter Picture-in-Picture.
/// https://w3c.github.io/picture-in-picture/#dom-document-pictureinpictureenabled
pub(crate) fn picture_in_picture_enabled(document: &CppDocument) -> bool {
    // The pictureInPictureEnabled attribute's getter must return true if Picture-in-Picture support is true and this
    // is allowed to use the feature indicated by attribute name picture-in-picture, and false otherwise.
    has_picture_in_picture_support(document)
        && document.is_allowed_to_use_feature(PolicyControlledFeature::PictureInPicture)
}

pub(crate) fn has_picture_in_picture_support(document: &CppDocument) -> bool {
    PageState::of_document(document).picture_in_picture.is_supported.get()
}

/// https://w3c.github.io/picture-in-picture/#dom-document-exitpictureinpicture
// AD-HOC: This follows the overhaul proposed in https://github.com/w3c/picture-in-picture/pull/260, since the current
//         text mutates the DOM from its parallel steps.
// NB: The bindings create the promise in the realm of the call, which is that of the world of the caller.
pub(crate) fn exit_picture_in_picture(vm: &Vm, document: CppDocument, promise: StoredPromise) {
    // 1. If this's Picture-in-Picture element is null or this is not fully active, return a promise rejected with
    //    InvalidStateError DOMException.
    if picture_in_picture_element(vm, &document).is_none() || !document.is_fully_active() {
        let message = "There is no Picture-in-Picture element to exit";
        promise.reject_with_exception(vm, Exception::dom("InvalidStateError", message));
        return;
    }

    // 2. Let p be a new promise created in this's relevant realm.

    // 3. Return p, and enqueue the following steps to this's picture-in-picture parallel queue:
    enqueue(
        vm,
        PageState::of_document(&document),
        Operation::Exit(document, Some(promise)),
    );
}

/// Enqueues the steps of requestPictureInPicture() that run in parallel.
pub(crate) fn enqueue_request(vm: &Vm, video: DomNode, promise: StoredPromise) {
    let page = PageState::of_document(&document_of(vm, video.cell()));
    enqueue(vm, page, Operation::Request(Request { video, promise }));
}

/// Enqueues the exit Picture-in-Picture algorithm for the document, without a promise.
pub(crate) fn exit_picture_in_picture_without_promise(document: &NodeCell) {
    let vm = Vm::of_this_thread();
    let document = document_of(vm, document);
    enqueue(vm, PageState::of_document(&document), Operation::Exit(document, None));
}

/// The window keeps the aspect ratio of its video, including while it opens.
pub(crate) fn video_size_did_change(video: &NodeCell, width: u32, height: u32) {
    let page = PageState::of_document(&document_of(Vm::of_this_thread(), video));
    let video = DomNode::from(video);
    let controller = &page.picture_in_picture;
    let is_open_window_video = controller.open_window().is_some_and(|window| window.video() == video);
    let is_opening_window_video =
        matches!(&*controller.window_awaiting_open.borrow(), Some(window) if window.request.video == video);
    if is_open_window_video || is_opening_window_video {
        page.client
            .page_did_change_picture_in_picture_video_size(size_of_video(width, height));
    }
}

fn size_of_video(width: u32, height: u32) -> IntSize {
    IntSize {
        width: width.cast_signed(),
        height: height.cast_signed(),
    }
}

fn enqueue(vm: &Vm, page: PageStateRef, operation: Operation) {
    page.picture_in_picture
        .pending_operations
        .borrow_mut(vm)
        .push_back(operation);
    process_pending_operations(vm, page);
}

fn process_pending_operations(vm: &Vm, page: PageStateRef) {
    // A request suspends the queue until the UI process has opened the window for it.
    while !page.picture_in_picture.is_waiting_for_window_to_open() {
        let Some(operation) = page.picture_in_picture.pending_operations.borrow_mut(vm).pop_front() else {
            return;
        };
        match operation {
            Operation::Request(request) => run_request_steps(vm, page, request),
            Operation::Exit(document, promise) => {
                // https://w3c.github.io/picture-in-picture/#dom-document-exitpictureinpicture
                // AD-HOC: These are the parallel steps of exitPictureInPicture() in the overhaul proposed in
                //         https://github.com/w3c/picture-in-picture/pull/260.
                // 1. If this's Picture-in-Picture element is null:
                let Some(element) = picture_in_picture_element(vm, &document) else {
                    // 1. Queue a global task on the media element event task source given this's relevant global
                    //    object to resolve p.
                    // AD-HOC: There is no media element to take the task source from, so this uses the DOM
                    //         manipulation task source. The promise is rejected, as the overhaul's reviewers asked.
                    if let Some(promise) = promise {
                        let global = document.relevant_settings_object().global_object();
                        queue_a_global_task(vm, global, TaskSource::DOMManipulation, promise, |vm, promise| {
                            let message = "There is no Picture-in-Picture element to exit";
                            reject_promise_with_invalid_state_error(vm, promise, message);
                        });
                    }

                    // 2. Return.
                    continue;
                };

                // 2. Run the exit Picture-in-Picture algorithm given this and p.
                run_exit_steps(vm, page, &document, element, promise, WindowIsOpenInUserInterface::Yes);
            }
            Operation::CloseWindow(window) => {
                // https://w3c.github.io/picture-in-picture/#unloading-steps
                // 1. Run the close window algorithm with window.
                close_window(vm, page, window, WindowIsOpenInUserInterface::Yes);
            }
            Operation::UserInterfaceClosedWindow(window) => {
                if window.is_open() {
                    leave_closed_window(vm, page, window);
                }
            }
        }
    }
}

/// Has the page leave the window, which the UI process closed.
fn leave_closed_window(vm: &Vm, page: PageStateRef, window: Ref<PictureInPictureWindow>) {
    // AD-HOC: The spec leaves closing the window to the user agent. When the user closes it, or the UI process gives it
    //         to another page, run the exit algorithm for the document it belongs to.
    let video = window.video();
    if is_picture_in_picture_element(vm, video) {
        let document = document_of(vm, video.cell());
        run_exit_steps(vm, page, &document, video, None, WindowIsOpenInUserInterface::No);
    } else {
        close_window(vm, page, window, WindowIsOpenInUserInterface::No);
    }
}

/// https://w3c.github.io/picture-in-picture/#request-picture-in-picture
fn run_request_steps(vm: &Vm, page: PageStateRef, request: Request) {
    let Request { video, promise } = request;
    let cx = || on_main_thread(vm);

    // NB: Nothing is left to do for a request whose promise the disable Picture-in-Picture steps rejected.
    if !dom_bindings::has_pending_picture_in_picture_promise(cx(), video.cell(), promise.into()) {
        return;
    }
    let settings = settings_object_of_node_document(video.cell());

    // 1. If this is doc's Picture-in-Picture element:
    if is_picture_in_picture_element(vm, video) {
        // 1. Queue a global task on the media element event task source given global to resolve p with the
        //    Picture-in-Picture window associated with this.
        queue_a_media_global_task(vm, &video, &settings, request, |vm, request| {
            if take_pending_promise(vm, &request) {
                resolve_with_window(vm, request.promise, window_of_video(&request.video));
            }
        });

        // 2. Abort these steps.
        return;
    }

    // 2. Attempt to associate a Picture-in-Picture window with this.
    // NB: The window shows a page of its own, which the UI process creates along with the window. The UI process lets a
    //     document replace its open window without user activation, as step 7 does, so it is told doc's navigable.
    let traversable = document_of(vm, video.cell()).navigable().and_then(|navigable| {
        let width = dom_bindings::video_width(cx(), video.cell());
        let height = dom_bindings::video_height(cx(), video.cell());
        navigable.open_picture_in_picture_window(size_of_video(width, height))
    });

    // 3. If the previous step failed:
    let Some(traversable) = traversable else {
        // 1. Queue a global task on the media element event task source given global to reject p with
        //    InvalidStateError DOMException.
        queue_a_media_global_task(vm, &video, &settings, request, |vm, request| {
            if take_pending_promise(vm, &request) {
                let message = "Unable to open a Picture-in-Picture window";
                reject_promise_with_invalid_state_error(vm, request.promise, message);
            }
        });

        // 2. Abort these steps.
        return;
    };

    let player = traversable.active_document().expect("a new traversable has a document");
    picture_in_picture_player::create(cx(), player.cell(), video.cell());
    *page.picture_in_picture.window_awaiting_open.borrow_mut(vm) = Some(WindowAwaitingOpen { request, traversable });
}

fn did_open_window(vm: &Vm, page: PageStateRef, window_size: IntSize) {
    let controller = &page.picture_in_picture;
    let Some(opened) = controller.window_awaiting_open.borrow_mut(vm).take() else {
        return;
    };

    // https://w3c.github.io/picture-in-picture/#request-picture-in-picture
    let WindowAwaitingOpen { request, traversable } = opened;
    let video = request.video;
    let document = document_of(vm, video.cell());
    let settings = settings_object_of_node_document(video.cell());

    // 4. Let pipWindow be a new instance of PictureInPictureWindow that represents this's associated
    //    Picture-in-Picture window.
    let window = PictureInPictureWindow::create(vm, video, window_size, traversable);

    // NB: The UI process opened the new window in place of any window this page had open. When that window belongs to
    //     doc's Picture-in-Picture element, the next step exits it.
    if let Some(open_window) = controller.open_window() {
        // AD-HOC: The spec assumes that each document has its own window. When another document's Picture-in-Picture
        //         element loses its window, run the exit algorithm for that document too.
        if core::ptr::eq(document_of(vm, open_window.video().cell()).cell(), document.cell()) {
            close_window(vm, page, open_window, WindowIsOpenInUserInterface::No);
        } else {
            leave_closed_window(vm, page, open_window);
        }
    }

    // AD-HOC: This follows the overhaul proposed in https://github.com/w3c/picture-in-picture/pull/260, which runs the
    //         exit algorithm here rather than in the task below, so that leavepictureinpicture fires first.
    // 5. If doc's Picture-in-Picture element is not null, run the exit Picture-in-Picture algorithm given doc and null.
    if let Some(element) = picture_in_picture_element(vm, &document) {
        run_exit_steps(vm, page, &document, element, None, WindowIsOpenInUserInterface::No);
    }

    let window_object = interface_object_ref(window);
    dom_bindings::set_video_picture_in_picture_window(on_main_thread(vm), video.cell(), window_object);
    *controller.open_window.borrow_mut(vm) = Some(window);

    // NB: A document that stopped being fully active while the window opened, such as by unloading, never runs the task
    //     below, so the window would stay open without entering Picture-in-Picture. It is closed again instead.
    if !document.is_fully_active() {
        close_window(vm, page, window, WindowIsOpenInUserInterface::Yes);
        process_pending_operations(vm, page);
        return;
    }

    // 6. Queue a global task on the media element event task source given global, to perform the following steps:
    let captures = (page, request, window);
    queue_a_media_global_task(vm, &video, &settings, captures, |vm, (page, request, window)| {
        let video = request.video;
        let document = document_of(vm, video.cell());

        // NB: When the disable Picture-in-Picture steps rejected p while the window opened, it is closed again rather
        //     than entered.
        if !take_pending_promise(vm, &request) {
            close_window(vm, page, window, WindowIsOpenInUserInterface::Yes);
            return;
        }

        // 1. Set doc's Picture-in-Picture element to this.
        set_picture_in_picture_element(vm, &document, Some(video));

        // 2. Append relevant settings object's origin to initiators of active Picture-in-Picture sessions.
        // NB: Nothing reads this list, and https://github.com/w3c/picture-in-picture/issues/263 proposes its removal.

        // 3. If this is fullscreenElement, then exit fullscreen.
        // NB: The spec links "exit fullscreen" to the fully exit fullscreen algorithm. The fullscreen element is
        //     compared before it is retargeted, so that a video in a shadow tree leaves fullscreen as well.
        if fullscreen::is_fullscreen(on_main_thread(vm), video.cell()) {
            with_temporary_execution_context_and_callbacks(document.relevant_settings_object().realm(), || {
                fullscreen::fully_exit_fullscreen_of_element(on_main_thread(vm), video.cell());
            });
        }

        // 4. Fire an event named enterpictureinpicture using PictureInPictureEvent at this with its bubbles attribute
        //    initialized to true and its pictureInPictureWindow attribute initialized to Picture-in-Picture window.
        fire_a_picture_in_picture_event(vm, &video, b"enterpictureinpicture", window);

        // 5. Resolve p with pipWindow.
        resolve_with_window(vm, request.promise, Some(window));
    });

    process_pending_operations(vm, page);
}

/// Runs the algorithm for the document, whose Picture-in-Picture element is the video.
/// https://w3c.github.io/picture-in-picture/#exit-picture-in-picture-algorithm
// AD-HOC: This follows the overhaul proposed in https://github.com/w3c/picture-in-picture/pull/260. The current text
//         fires leavepictureinpicture from a separately queued task, and does not say which document to exit. See
//         https://github.com/w3c/picture-in-picture/issues/252.
fn run_exit_steps(
    vm: &Vm,
    page: PageStateRef,
    document: &CppDocument,
    video: DomNode,
    promise: Option<StoredPromise>,
    window_is_open: WindowIsOpenInUserInterface,
) {
    // 1. Assert that these steps are running on the picture-in-picture parallel queue.

    // 2. Let global be doc's relevant global object.
    // NB: Queueing a global task takes the relevant settings object of global.
    let settings = document.relevant_settings_object();

    // 3. Run the close window algorithm with the Picture-in-Picture window associated with doc's Picture-in-Picture
    //    element.
    let window = window_of_video(&video).expect("the Picture-in-Picture element has a window");
    close_window(vm, page, window, window_is_open);

    // 4. Queue a global task on the media element event task source given global, to perform the following steps:
    let captures = (document.clone(), promise);
    queue_a_media_global_task(vm, &video, &settings, captures, |vm, (document, promise)| {
        // 1. If doc is not fully active or doc's Picture-in-Picture element is null:
        let element = picture_in_picture_element(vm, &document).filter(|_| document.is_fully_active());
        let Some(element) = element else {
            // 1. If p is not null, resolve p with undefined.
            // AD-HOC: Reject p instead, as the overhaul's reviewers asked.
            if let Some(promise) = promise {
                let message = "There is no Picture-in-Picture element to exit";
                reject_promise_with_invalid_state_error(vm, promise, message);
            }

            // 2. Return.
            return;
        };

        // 2. Let element be doc's Picture-in-Picture element.

        // 3. Set doc's Picture-in-Picture element to null.
        set_picture_in_picture_element(vm, &document, None);

        // 4. Fire an event named leavepictureinpicture using PictureInPictureEvent at the element with its bubbles
        //    attribute initialized to true and its pictureInPictureWindow attribute initialized to Picture-in-Picture
        //    window associated with element.
        let window = window_of_video(&element).expect("the Picture-in-Picture element has a window");
        fire_a_picture_in_picture_event(vm, &element, b"leavepictureinpicture", window);

        // 5. Remove one item matching relevant settings object's origin from initiators of active Picture-in-Picture
        //    sessions.
        // NB: Nothing reads this list, and https://github.com/w3c/picture-in-picture/issues/263 proposes its removal.

        // 6. If p is not null, resolve p with undefined.
        if let Some(promise) = promise {
            resolve_with_window(vm, promise, None);
        }
    });
}

/// https://w3c.github.io/picture-in-picture/#close-window-algorithm
fn close_window(
    vm: &Vm,
    page: PageStateRef,
    window: Ref<PictureInPictureWindow>,
    window_is_open: WindowIsOpenInUserInterface,
) {
    if window.is_open() {
        window.close();
        dom_bindings::clear_visual_clones(on_main_thread(vm), window.video().cell());
        window.traversable().close_without_prompt();
    }

    if page.picture_in_picture.open_window() != Some(window) {
        return;
    }
    *page.picture_in_picture.open_window.borrow_mut(vm) = None;
    if window_is_open == WindowIsOpenInUserInterface::Yes {
        page.client.page_did_exit_picture_in_picture();
    }
}

impl PictureInPictureController {
    fn is_waiting_for_window_to_open(&self) -> bool {
        self.window_awaiting_open.borrow().is_some()
    }

    fn open_window(&self) -> Option<Ref<PictureInPictureWindow>> {
        *self.open_window.borrow()
    }

    pub(crate) fn window_state(&self) -> Utf16String {
        Utf16String::from_ascii(if self.is_waiting_for_window_to_open() {
            b"opening"
        } else if self.open_window().is_some() {
            b"open"
        } else {
            b"none"
        })
    }

    /// The ID of the page that the open window shows.
    pub(crate) fn window_page_id(&self) -> Option<u64> {
        let document = self.open_window()?.traversable().active_document()?;
        Some(PageState::of_document(&document).client.id())
    }
}

/// https://w3c.github.io/picture-in-picture/#unloading-steps
// AD-HOC: These are the unloading steps from the overhaul proposed in
//         https://github.com/w3c/picture-in-picture/pull/260. The current text runs the exit algorithm, which throws
//         when there is no Picture-in-Picture element.
#[unsafe(no_mangle)]
pub extern "C" fn web_picture_in_picture_run_unloading_cleanup_steps(document: &LentCppCell<cpp_class::Document>) {
    let vm = document.vm();
    let document = CppDocument::from_lent(document);

    // 1. If doc's Picture-in-Picture element is null, return.
    let Some(element) = picture_in_picture_element(vm, &document) else {
        return;
    };

    // 2. Let window be the Picture-in-Picture window associated with doc's Picture-in-Picture element.
    let window = window_of_video(&element).expect("the Picture-in-Picture element has a window");

    // 3. Set doc's Picture-in-Picture element to null.
    set_picture_in_picture_element(vm, &document, None);

    // 4. Remove one item matching relevant settings object's origin from initiators of active Picture-in-Picture
    //    sessions.
    // NB: Nothing reads this list, and https://github.com/w3c/picture-in-picture/issues/263 proposes its removal.

    // 5. Enqueue the following steps to doc's picture-in-picture parallel queue:
    enqueue(vm, PageState::of_document(&document), Operation::CloseWindow(window));
}

#[unsafe(no_mangle)]
pub extern "C" fn web_page_set_has_picture_in_picture_support(page: PageStateRef, has_support: bool) {
    page.picture_in_picture.is_supported.set(has_support);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_page_did_open_picture_in_picture_window(page: PageStateRef, window_size: &IntSize) {
    did_open_window(Vm::of_this_thread(), page, *window_size);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_page_picture_in_picture_window_did_resize(page: PageStateRef, window_size: &IntSize) {
    let vm = Vm::of_this_thread();
    let Some(window) = page.picture_in_picture.open_window() else {
        return;
    };
    window.set_size(*window_size);

    // https://w3c.github.io/picture-in-picture/#interface-picture-in-picture-window
    // When the size of a Picture-in-Picture window pipWindow changes, the user agent MUST queue a task to fire an event
    // named resize at pipWindow.
    let video = window.video();
    let settings = settings_object_of_node_document(video.cell());
    queue_a_media_global_task(vm, &video, &settings, window, |_, window| window.fire_resize_event());
}

#[unsafe(no_mangle)]
pub extern "C" fn web_page_picture_in_picture_window_did_close(page: PageStateRef, pause_video: bool) {
    let vm = Vm::of_this_thread();
    let Some(window) = page.picture_in_picture.open_window() else {
        return;
    };
    // The user closed the window to stop watching its video, rather than to go back to its tab and watch it there.
    if pause_video {
        dom_bindings::media_steps(
            on_main_thread(vm),
            window.video().cell(),
            dom_bindings::MediaSteps::Pause,
            0.0,
        );
    }
    enqueue(vm, page, Operation::UserInterfaceClosedWindow(window));
}
