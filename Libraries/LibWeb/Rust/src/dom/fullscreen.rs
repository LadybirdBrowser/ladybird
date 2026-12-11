/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The fullscreen state of documents and elements, https://fullscreen.spec.whatwg.org/
//!
//! An element keeps its fullscreen flag, and whether it was made fullscreen through the prefixed API, as bits of the
//! extra flags of its core, which the style engine reads for :fullscreen. A fullscreen element is in its node
//! document's top layer, so the fullscreen element of a document is found among the few elements of its top layer,
//! and a document without top layer elements has none. The list of pending fullscreen events of a document is in its
//! rarer extras, from the first time an event is appended to it.
//!
//! The steps that run in parallel, which the Page keeps with the promises of the requests, and the state of
//! navigables, iframes, the style engine and the event loop are C++'s, which the algorithms here reach through hooks.

use core::cell::OnceCell;
use core::cell::UnsafeCell;
use core::ffi::c_void;
use std::sync::LazyLock;

use libgc_api::Trace;

use super::dispatch;
use super::dispatch::EVENT_INIT_BUBBLES;
use super::dispatch::EVENT_INIT_COMPOSED;
use super::element_core::ELEMENT_EXTRA_FULLSCREEN;
use super::element_core::ELEMENT_EXTRA_FULLSCREEN_WEBKIT_REQUEST;
use super::hooks;
use super::hooks::FullscreenNode;
use super::hooks::FullscreenStep;
use super::node::NodeCell;
use super::node_ref::NodeRef;
use super::node_ref::RawNullableNodeRef;
use super::rare_extras::ensure_rare_extras;
use super::rare_extras::rare_extras;
use super::rooted_nodes::with_rooted_node_list;
use super::slots::NodeListField;
use super::top_layer;
use super::tree::for_each_shadow_including_inclusive_descendant;
use crate::html::popover;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// How fullscreen was requested, laid out as C++'s Fullscreen::RequestType.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FullscreenRequestType {
    Standard,
    /// Through the prefixed API, whose events are the prefixed ones.
    WebKit,
}

/// The names of the fullscreen events, which are too long to be short strings: fullscreenchange, fullscreenerror,
/// webkitfullscreenchange and webkitfullscreenerror. Only the main thread reads them.
static FULLSCREEN_EVENT_TYPES: LazyLock<[ak::Utf16FlyString; 4]> = LazyLock::new(|| {
    [
        "fullscreenchange",
        "fullscreenerror",
        "webkitfullscreenchange",
        "webkitfullscreenerror",
    ]
    .map(ak::Utf16FlyString::from_utf8)
});

/// The type of a pending fullscreen event.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PendingFullscreenEventType {
    /// fullscreenchange, or webkitfullscreenchange.
    Change,
    /// fullscreenerror, or webkitfullscreenerror.
    Error,
}

/// The list of pending fullscreen events of a document: the elements, and for each the type of its event and the
/// request type of the request it is for, in order.
/// https://fullscreen.spec.whatwg.org/#list-of-pending-fullscreen-events
struct PendingFullscreenEvents {
    elements: NodeListField,
    kinds: UnsafeCell<Vec<(PendingFullscreenEventType, FullscreenRequestType)>>,
}

impl Drop for PendingFullscreenEvents {
    fn drop(&mut self) {
        self.elements.free();
    }
}

/// The field of the rarer extras of a document that holds its PendingFullscreenEvents.
#[derive(Default)]
pub(crate) struct PendingFullscreenEventsField(OnceCell<Box<PendingFullscreenEvents>>);

// SAFETY: Visits the elements of the list in place, in memory that the document owns, which only the algorithms here
//         grow, write and free while it lives, never a finalizer or sweep callback.
unsafe impl Trace for PendingFullscreenEventsField {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        if let Some(events) = self.0.get() {
            events.elements.trace(visitor);
        }
    }
}

fn pending_fullscreen_events<'a>(document: NodeRef) -> Option<&'a PendingFullscreenEvents> {
    rare_extras(document)?
        .rarer()?
        .pending_fullscreen_events
        .0
        .get()
        .map(|events| &**events)
}

#[inline(always)]
fn has_flag(element: NodeRef, flag: u8) -> bool {
    element
        .element_core()
        .is_some_and(|core| core.extra_flags() & flag != 0)
}

#[inline(always)]
fn set_flag(element: NodeRef, flag: u8, value: bool) {
    let core = element.element_core().expect("only an element is made fullscreen");
    let flags = core.extra_flags();
    core.set_extra_flags(if value { flags | flag } else { flags & !flag });
}

/// Whether the fullscreen flag of `element` is set.
/// https://fullscreen.spec.whatwg.org/#fullscreen-flag
#[inline(always)]
pub(crate) fn fullscreen_flag(element: NodeRef) -> bool {
    has_flag(element, ELEMENT_EXTRA_FULLSCREEN)
}

/// Sets or unsets the fullscreen flag of `element`, and has C++ respond where that changes.
fn set_fullscreen_flag(main_thread: &mut MainThread<'_>, element: NodeRef, value: bool) {
    if fullscreen_flag(element) == value {
        return;
    }
    set_flag(element, ELEMENT_EXTRA_FULLSCREEN, value);
    hooks::fullscreen_step(main_thread, element, FullscreenStep::FullscreenFlagChanged, value);
}

/// The request type of the request that made `element` fullscreen.
fn request_type_of(element: NodeRef) -> FullscreenRequestType {
    if has_flag(element, ELEMENT_EXTRA_FULLSCREEN_WEBKIT_REQUEST) {
        FullscreenRequestType::WebKit
    } else {
        FullscreenRequestType::Standard
    }
}

/// The elements of the top layer of `document`, in order, whose fullscreen flag is set.
fn for_each_fullscreen_element_in_top_layer(document: NodeRef, mut callback: impl FnMut(NodeRef)) {
    for index in 0..top_layer::top_layer_len(document) {
        let element = top_layer::top_layer_element(document, index);
        if fullscreen_flag(element) {
            callback(element);
        }
    }
}

/// https://fullscreen.spec.whatwg.org/#fullscreen-element
pub(crate) fn fullscreen_element(document: NodeRef) -> Option<NodeRef> {
    // All documents have an associated fullscreen element. The fullscreen element is the topmost element in the
    // document’s top layer whose fullscreen flag is set, if any, and null otherwise.
    (0..top_layer::top_layer_len(document))
        .rev()
        .map(|index| top_layer::top_layer_element(document, index))
        .find(|&element| fullscreen_flag(element))
}

/// https://fullscreen.spec.whatwg.org/#simple-fullscreen-document
fn is_simple_fullscreen_document(document: NodeRef) -> bool {
    // A document is said to be a simple fullscreen document if there is exactly one element in its top layer that has
    // its fullscreen flag set.
    let mut total = 0;
    for_each_fullscreen_element_in_top_layer(document, |_| total += 1);
    total == 1
}

/// https://fullscreen.spec.whatwg.org/#unfullscreen-an-element
fn unfullscreen_an_element(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // To unfullscreen an element, unset element’s fullscreen flag and iframe fullscreen flag (if any), and remove from
    // the top layer immediately given element.
    set_fullscreen_flag(main_thread, element, false);
    hooks::fullscreen_step(main_thread, element, FullscreenStep::UnsetIframeFullscreenFlag, false);
    top_layer::remove_an_element_from_the_top_layer_immediately(main_thread, element);
}

/// Unfullscreens the elements of the top layer of `document` whose fullscreen flag is set, but for `except`.
fn unfullscreen_elements_within_top_layer(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    except: Option<NodeRef>,
) {
    // NB: Unfullscreening an element removes it from the top layer, so the elements are collected first.
    // SAFETY: The call is made on the main thread.
    unsafe {
        with_rooted_node_list(|elements| {
            for_each_fullscreen_element_in_top_layer(document, |element| {
                if Some(element) != except {
                    elements.push(element);
                }
            });
            for index in 0..elements.len() {
                unfullscreen_an_element(main_thread, elements.get(index));
            }
        });
    }
}

/// https://fullscreen.spec.whatwg.org/#unfullscreen-a-document
fn unfullscreen_a_document(main_thread: &mut MainThread<'_>, document: NodeRef) {
    // To unfullscreen a document, unfullscreen all elements, within document’s top layer, whose fullscreen flag is set.
    unfullscreen_elements_within_top_layer(main_thread, document, None);
}

/// https://fullscreen.spec.whatwg.org/#fullscreen-an-element
fn fullscreen_an_element(main_thread: &mut MainThread<'_>, element: NodeRef, request_type: FullscreenRequestType) {
    // FIXME: Spec issue: HTML replaced hide all popovers until with hide popovers until, which takes the document and
    //        an endpoint that may be null. This runs that, as the show() and showModal() methods of dialog elements do.
    //        See: https://github.com/whatwg/fullscreen/issues/245
    // 1. Let hideUntil be the result of running topmost popover ancestor given element, null, and false.
    // 2. If hideUntil is null, then set hideUntil to element’s node document.
    // 3. Run hide all popovers until given hideUntil, false, and true.
    popover::hide_popovers_until_topmost_popover_ancestor(main_thread, element);

    // NB: Hiding those popovers fires events, whose listeners can show element as a popover. A fullscreen element
    //     can't be hidden as a popover, so it is hidden now, before it becomes one.
    if popover::is_showing(element) {
        let _ = popover::hide_popover(
            main_thread,
            element,
            popover::FocusPreviousElement::No,
            popover::FireEvents::No,
            popover::ThrowExceptions::No,
            popover::IgnoreDomState::No,
            None,
        );
    }

    // 4. Set element’s fullscreen flag.
    set_fullscreen_flag(main_thread, element, true);
    set_flag(
        element,
        ELEMENT_EXTRA_FULLSCREEN_WEBKIT_REQUEST,
        request_type == FullscreenRequestType::WebKit,
    );

    // 5. Remove from the top layer immediately given element.
    top_layer::remove_an_element_from_the_top_layer_immediately(main_thread, element);

    // 6. Add to the top layer given element.
    top_layer::add_an_element_to_the_top_layer(main_thread, element);
}

/// Appends (`event_type`, `element`) to the list of pending fullscreen events of `document`, and has the event loop
/// run a rendering update for it.
fn append_pending_fullscreen_event(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    event_type: PendingFullscreenEventType,
    element: NodeRef,
    request_type: FullscreenRequestType,
) {
    let events = ensure_rare_extras(main_thread, document)
        .ensure_rarer()
        .pending_fullscreen_events
        .0
        .get_or_init(|| {
            Box::new(PendingFullscreenEvents {
                elements: NodeListField::new(),
                kinds: UnsafeCell::new(Vec::new()),
            })
        });
    events.elements.push(element);
    // SAFETY: Nothing borrows the kinds across a call out of this module.
    unsafe { &mut *events.kinds.get() }.push((event_type, request_type));
    hooks::fullscreen_step(main_thread, document, FullscreenStep::RequestRenderingUpdate, false);
}

/// https://fullscreen.spec.whatwg.org/#run-the-fullscreen-steps
fn run_the_fullscreen_steps(main_thread: &mut MainThread<'_>, document: NodeRef) {
    let Some(events) = pending_fullscreen_events(document) else {
        return;
    };
    if events.elements.is_empty() {
        return;
    }

    // SAFETY: The call is made on the main thread.
    unsafe {
        with_rooted_node_list(|elements| {
            // 1. Let pendingEvents be document’s list of pending fullscreen events.
            // 2. Empty document’s list of pending fullscreen events.
            for index in 0..events.elements.len() {
                elements.push(events.elements.get(index));
            }
            while !events.elements.is_empty() {
                events.elements.remove(events.elements.len() - 1);
            }
            let kinds = core::mem::take(&mut *events.kinds.get());

            // 3. For each (type, element) in pendingEvents:
            for (index, (event_type, request_type)) in kinds.into_iter().enumerate() {
                let element = elements.get(index);

                // 1. Let target be element if element is connected and its node document is document, and otherwise
                //    let target be document.
                let target = if element.is_connected() && element.document() == document {
                    element
                } else {
                    document
                };

                // 2. Fire an event named type, with its bubbles and composed attributes set to true, at target.
                let event_type = &FULLSCREEN_EVENT_TYPES[match (event_type, request_type) {
                    (PendingFullscreenEventType::Change, FullscreenRequestType::Standard) => 0,
                    (PendingFullscreenEventType::Error, FullscreenRequestType::Standard) => 1,
                    (PendingFullscreenEventType::Change, FullscreenRequestType::WebKit) => 2,
                    (PendingFullscreenEventType::Error, FullscreenRequestType::WebKit) => 3,
                }];
                dispatch::fire_an_event(
                    main_thread,
                    target,
                    event_type.raw_identity(),
                    EVENT_INIT_BUBBLES | EVENT_INIT_COMPOSED,
                );
            }
        });
    }
}

/// https://fullscreen.spec.whatwg.org/#collect-documents-to-unfullscreen
fn collect_documents_to_unfullscreen(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    mut on_document: impl FnMut(&mut MainThread<'_>, NodeRef),
) {
    // 1. Let docs be an ordered set consisting of doc.
    on_document(main_thread, document);
    let mut last_doc = document;

    // 2. While true:
    loop {
        // 1. Let lastDoc be docs’s last document.
        // 2. Assert: lastDoc’s fullscreen element is not null.
        assert!(fullscreen_element(last_doc).is_some());

        // 3. If lastDoc is not a simple fullscreen document, break.
        if !is_simple_fullscreen_document(last_doc) {
            break;
        }

        // 4. Let container be lastDoc’s node navigable’s container.
        // NB: The spec doesn't first check if `node navigable` is null.
        // 5. If container is null, then break.
        let Some(container) = hooks::fullscreen_node(main_thread, last_doc, FullscreenNode::ContainerOfNodeNavigable)
        else {
            break;
        };

        // 6. If container’s iframe fullscreen flag is set, break.
        if hooks::fullscreen_step(main_thread, container, FullscreenStep::IframeFullscreenFlagIsSet, false) {
            break;
        }

        // 7. Append container’s node document to docs.
        last_doc = container.document();
        on_document(main_thread, last_doc);
    }

    // 3. Return docs.
}

/// Steps 2 to 7 of exiting fullscreen `document`, which answer the document whose exit the steps that run in parallel
/// finish, and whether they resize, or none where the promise is rejected.
/// https://fullscreen.spec.whatwg.org/#exit-fullscreen
fn exit_fullscreen(main_thread: &mut MainThread<'_>, document: NodeRef) -> Option<(NodeRef, bool)> {
    // 2. If doc is not fully active or doc’s fullscreen element is null, then reject promise with a TypeError exception
    //    and return promise.
    if !hooks::is_fully_active(main_thread, document) || fullscreen_element(document).is_none() {
        return None;
    }

    // 3. Let resize be false.
    let mut resize = false;

    // 4. Let docs be the result of collecting documents to unfullscreen given doc.
    // 5. Let topLevelDoc be doc’s node navigable’s top-level traversable’s active document.
    // NB: Another process can hold the top-level traversable, and its document is not among the ones collected here.
    //     The steps that need it run there, once this exit reaches it through the containers above this document.
    let top_level_doc = hooks::fullscreen_node(main_thread, document, FullscreenNode::TopLevelDocument);

    // 6. If topLevelDoc is in docs, and it is a simple fullscreen document, then set doc to topLevelDoc and resize to
    //    true.
    let mut doc = document;
    if let Some(top_level_doc) = top_level_doc
        && is_simple_fullscreen_document(top_level_doc)
    {
        let mut top_level_doc_is_in_docs = false;
        collect_documents_to_unfullscreen(main_thread, document, |_, collected| {
            top_level_doc_is_in_docs |= collected == top_level_doc;
        });
        if top_level_doc_is_in_docs {
            doc = top_level_doc;
            resize = true;
        }
    }

    // 7. If doc’s fullscreen element is not connected:
    let fullscreen_element = fullscreen_element(doc).expect("the document has a fullscreen element");
    if !fullscreen_element.is_connected() {
        // 1. Append (fullscreenchange, doc’s fullscreen element) to doc’s list of pending fullscreen events.
        append_pending_fullscreen_event(
            main_thread,
            doc,
            PendingFullscreenEventType::Change,
            fullscreen_element,
            request_type_of(fullscreen_element),
        );

        // 2. Unfullscreen doc’s fullscreen element.
        unfullscreen_an_element(main_thread, fullscreen_element);
    }

    // 8. Return promise, and run the remaining steps in parallel.
    Some((doc, resize))
}

/// Exits fullscreen `document` without a promise.
/// https://fullscreen.spec.whatwg.org/#exit-fullscreen
fn exit_fullscreen_without_promise(main_thread: &mut MainThread<'_>, document: NodeRef) {
    if let Some((doc, resize)) = exit_fullscreen(main_thread, document) {
        hooks::fullscreen_step(
            main_thread,
            doc,
            FullscreenStep::RunRemainingExitStepsInParallel,
            resize,
        );
    }
}

/// https://fullscreen.spec.whatwg.org/#fully-exit-fullscreen
fn fully_exit_fullscreen(main_thread: &mut MainThread<'_>, document: NodeRef) {
    // 1. If document’s fullscreen element is null, terminate these steps.
    let Some(fullscreen_element) = fullscreen_element(document) else {
        return;
    };

    // 2. Unfullscreen elements whose fullscreen flag is set, within document’s top layer, except for document’s
    //    fullscreen element.
    unfullscreen_elements_within_top_layer(main_thread, document, Some(fullscreen_element));

    // 3. Exit fullscreen document.
    exit_fullscreen_without_promise(main_thread, document);
}

/// The fullscreen part of the removing steps of `removed_node`, an element.
/// https://fullscreen.spec.whatwg.org/#removing-steps
fn removing_steps(main_thread: &mut MainThread<'_>, removed_node: NodeRef) {
    // 1. Let document be removedNode’s node document.
    let document = removed_node.document();

    // OPTIMIZATION: An element with its fullscreen flag set is in the top layer, so without a fullscreen element the
    //               document holds no such element.
    if fullscreen_element(document).is_none() {
        return;
    }

    // SAFETY: The call is made on the main thread.
    unsafe {
        with_rooted_node_list(|nodes| {
            // 2. Let nodes be removedNode’s shadow-including inclusive descendants that have their fullscreen flag
            //    set, in shadow-including tree order.
            for_each_shadow_including_inclusive_descendant(removed_node, &mut |node| {
                if fullscreen_flag(node) {
                    nodes.push(node);
                }
            });

            // 3. For each node in nodes:
            for index in 0..nodes.len() {
                let node = nodes.get(index);

                // 1. If node is document’s fullscreen element, exit fullscreen document.
                if fullscreen_element(document) == Some(node) {
                    exit_fullscreen_without_promise(main_thread, document);
                }
                // 2. Otherwise, unfullscreen node.
                else {
                    unfullscreen_an_element(main_thread, node);
                }

                // 3. If document’s top layer contains node, remove from the top layer immediately given node.
                if top_layer::is_in_top_layer(node) {
                    top_layer::remove_an_element_from_the_top_layer_immediately(main_thread, node);
                }
            }
        });
    }
}

/// The fullscreen element of `document`, or null.
/// https://fullscreen.spec.whatwg.org/#fullscreen-element
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_fullscreen_element(document: &NodeCell) -> RawNullableNodeRef {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    fullscreen_element(document).into()
}

/// Whether `document` is a simple fullscreen document.
/// https://fullscreen.spec.whatwg.org/#simple-fullscreen-document
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_is_simple_fullscreen_document(document: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    is_simple_fullscreen_document(document)
}

/// Calls `on_document` with `context` and each document of the result of collecting documents to unfullscreen given
/// `document`, in order.
/// https://fullscreen.spec.whatwg.org/#collect-documents-to-unfullscreen
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_collect_documents_to_unfullscreen(
    document: &NodeCell,
    context: *mut c_void,
    on_document: unsafe extern "C" fn(context: *mut c_void, document: &NodeCell),
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    collect_documents_to_unfullscreen(&mut main_thread, document, |_, collected| {
        // SAFETY: The caller passes a callback that takes the context and a live document.
        unsafe { on_document(context, collected.cell()) };
    });
}

/// Unfullscreens `element`.
/// https://fullscreen.spec.whatwg.org/#unfullscreen-an-element
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_unfullscreen_an_element(element: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    unfullscreen_an_element(&mut main_thread, element);
}

/// Unfullscreens `document`.
/// https://fullscreen.spec.whatwg.org/#unfullscreen-a-document
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_unfullscreen_a_document(document: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    unfullscreen_a_document(&mut main_thread, document);
}

/// Fullscreens `element` within its node document, as requested with `request_type`.
/// https://fullscreen.spec.whatwg.org/#fullscreen-an-element
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_fullscreen_an_element(element: &NodeCell, request_type: FullscreenRequestType) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    fullscreen_an_element(&mut main_thread, element, request_type);
}

/// Appends (`event_type`, `element`) to the list of pending fullscreen events of `document`.
/// https://fullscreen.spec.whatwg.org/#list-of-pending-fullscreen-events
///
/// # Safety
///
/// The document and the element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_append_pending_fullscreen_event(
    document: &NodeCell,
    event_type: PendingFullscreenEventType,
    element: &NodeCell,
    request_type: FullscreenRequestType,
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live.
    let (document, element) = unsafe {
        (
            NodeRef::from_cell(document, &main_thread),
            NodeRef::from_cell(element, &main_thread),
        )
    };
    append_pending_fullscreen_event(&mut main_thread, document, event_type, element, request_type);
}

/// Runs the fullscreen steps for `document`.
/// https://fullscreen.spec.whatwg.org/#run-the-fullscreen-steps
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_run_the_fullscreen_steps(document: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    run_the_fullscreen_steps(&mut main_thread, document);
}

/// Steps 2 to 7 of exiting fullscreen `document`, which answer the document whose exit the steps that run in parallel
/// finish, with whether they resize in `resize`, or null where the promise is to be rejected with a TypeError.
/// https://fullscreen.spec.whatwg.org/#exit-fullscreen
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_exit_fullscreen(document: &NodeCell, resize: &mut bool) -> RawNullableNodeRef {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    let result = exit_fullscreen(&mut main_thread, document);
    *resize = result.is_some_and(|(_, resize)| resize);
    result.map(|(doc, _)| doc).into()
}

/// Fully exits fullscreen `document`.
/// https://fullscreen.spec.whatwg.org/#fully-exit-fullscreen
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_fully_exit_fullscreen(document: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    fully_exit_fullscreen(&mut main_thread, document);
}

/// Runs the fullscreen part of the removing steps of `element`.
/// https://fullscreen.spec.whatwg.org/#removing-steps
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_fullscreen_removing_steps(element: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    removing_steps(&mut main_thread, element);
}
