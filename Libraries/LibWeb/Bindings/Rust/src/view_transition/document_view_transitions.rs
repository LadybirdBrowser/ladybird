/*
 * Copyright (c) 2025, Psychpsyo <psychpsyo@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::Utf16FlyString;
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, MarkedVec, RecordedCell, Trace, Vm};
use libweb_rust::dom::node_class::node_classes;
use libweb_rust::dom::node_core::DocumentCell;
use libweb_rust::dom::view_transition_tree::set_active_view_transition_types;

use super::view_transition::{
    Phase, SkipReason, ViewTransition, ViewTransitionUpdateCallbackOrStartViewTransitionOptions,
};
use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::dom_node::DomNode;
use crate::bindings::global_object::window_from_global_object;
use crate::bindings::interface::{Ref, with_temporary_execution_context};
use crate::bindings::promise::{TaskSource, queue_a_global_task};
use crate::bindings::world::{BrandedCallContext, on_main_thread};
use crate::dom::document::CppDocument;
use crate::html::visibility_state::VisibilityState;

// https://drafts.csswg.org/css-view-transitions-1/#additions-to-document
#[derive(Trace)]
pub(crate) struct DocumentViewTransitions {
    // https://drafts.csswg.org/css-view-transitions-1/#document-active-view-transition
    active_view_transition: RecordedCell<Option<Ref<ViewTransition>>>,

    // https://drafts.csswg.org/css-view-transitions-1/#document-update-callback-queue
    update_callback_queue: GcRefCell<Vec<Ref<ViewTransition>>>,
}

static DOCUMENT_VIEW_TRANSITIONS_CLASS: EmbedderClass<DocumentViewTransitions> =
    EmbedderClass::new("DocumentViewTransitions");

impl EmbedderValue for DocumentViewTransitions {
    const CLASS: &'static EmbedderClass<Self> = &DOCUMENT_VIEW_TRANSITIONS_CLASS;
}

type DocumentViewTransitionsRef = Gc<EmbedderCell<DocumentViewTransitions>>;

impl CppDocument {
    fn view_transitions(&self) -> Option<DocumentViewTransitionsRef> {
        // SAFETY: The cell is of the class.
        unsafe { self.embedder_cell(DocumentCell::ViewTransitions) }
    }

    fn ensure_view_transitions(&self, vm: &Vm) -> DocumentViewTransitionsRef {
        self.view_transitions().unwrap_or_else(|| {
            let view_transitions = DOCUMENT_VIEW_TRANSITIONS_CLASS.allocate(vm, |_| DocumentViewTransitions {
                active_view_transition: RecordedCell::new(None),
                update_callback_queue: GcRefCell::default(),
            });
            // SAFETY: The cell is of the class.
            unsafe { self.set_embedder_cell(DocumentCell::ViewTransitions, view_transitions) };
            view_transitions
        })
    }

    /// https://drafts.csswg.org/css-view-transitions-1/#document-active-view-transition
    pub(super) fn active_view_transition(&self) -> Option<Ref<ViewTransition>> {
        self.view_transitions()
            .and_then(|view_transitions| view_transitions.active_view_transition.get())
    }

    /// https://drafts.csswg.org/css-view-transitions-1/#document-active-view-transition
    pub(super) fn set_active_view_transition(&self, vm: &Vm, view_transition: Option<Ref<ViewTransition>>) {
        self.ensure_view_transitions(vm)
            .active_view_transition
            .set(view_transition);
        self.publish_active_view_transition_types(vm);
    }

    /// Has :active-view-transition and :active-view-transition-type() match for the active view transition as it is now.
    pub(super) fn publish_active_view_transition_types(&self, vm: &Vm) {
        let active_types = self
            .active_view_transition()
            .map(|transition| transition.active_types());
        set_active_view_transition_types(on_main_thread(vm), self.cell(), active_types.as_deref());
    }

    pub(super) fn append_to_the_update_callback_queue(&self, vm: &Vm, view_transition: Ref<ViewTransition>) {
        self.ensure_view_transitions(vm)
            .update_callback_queue
            .borrow_mut(vm)
            .push(view_transition);
    }

    // https://drafts.csswg.org/css-view-transitions-1/#flush-the-update-callback-queue
    pub(super) fn flush_the_update_callback_queue(&self, vm: &Vm) {
        // To flush the update callback queue given a Document document:
        let Some(view_transitions) = self.view_transitions() else {
            return;
        };
        let update_callback_queue = &view_transitions.update_callback_queue;

        // AD-HOC: Step 2 comes first, so that a transition that a callback adds to the queue stays there for the flush
        //         that is queued along with it.
        let transitions = MarkedVec::new(vm);
        transitions.extend_from_slice(&update_callback_queue.borrow());

        // 2. Set document’s update callback queue to an empty list.
        update_callback_queue.borrow_mut(vm).clear();

        // 1. For each transition in document’s update callback queue, call the update callback given transition.
        for transition in transitions.values().iter() {
            ViewTransition::call_the_update_callback(transition, vm);
        }
    }

    // https://drafts.csswg.org/css-view-transitions-1/#perform-pending-transition-operations
    fn perform_pending_transition_operations(&self, vm: &Vm) {
        // To perform pending transition operations given a Document document, perform the following steps:

        // 1. If document’s active view transition is not null, then:
        if let Some(active_view_transition) = self.active_view_transition() {
            // 1. If document’s active view transition’s phase is "pending-capture", then setup view transition for
            //    document’s active view transition.
            if active_view_transition.phase() == Phase::PendingCapture {
                ViewTransition::setup_view_transition(&active_view_transition, vm);
            }
            // 2. Otherwise, if document’s active view transition’s phase is "animating", then handle transition frame for
            //    document’s active view transition.
            else if active_view_transition.phase() == Phase::Animating {
                ViewTransition::handle_transition_frame(&active_view_transition, vm);
            }

            // NB: The pseudo-elements of an animating transition change from frame to frame, whatever else asks for a
            //     rendering update, and the next one handles the next frame of the transition.
            if active_view_transition.phase() == Phase::Animating {
                self.request_rendering_update();
            }
        }
    }

    // https://drafts.csswg.org/css-view-transitions-1/#view-transition-page-visibility-change-steps
    fn view_transition_page_visibility_change_steps(&self, vm: &Vm) {
        // The view transition page-visibility change steps given Document document are:

        // 1. Queue a global task on the DOM manipulation task source, given document’s relevant global object, to
        //    perform the following steps:
        queue_a_global_task(
            vm,
            self.relevant_settings_object().global_object(),
            TaskSource::DOMManipulation,
            self.clone(),
            |vm, document| {
                with_temporary_execution_context(document.relevant_settings_object().realm(), || {
                    let active_view_transition = document.active_view_transition();

                    // 1. If document’s visibility state is "hidden", then:
                    if document.visibility_state() == VisibilityState::Hidden {
                        // 1. If document’s active view transition is not null, then skip document’s active view
                        //    transition with an "InvalidStateError" DOMException.
                        if let Some(active_view_transition) = active_view_transition {
                            ViewTransition::skip_the_view_transition(
                                &active_view_transition,
                                vm,
                                SkipReason::DOMException(
                                    "InvalidStateError",
                                    "The document's visibility state is \"hidden\".",
                                ),
                            );
                        }
                    }
                    // 2. Otherwise, assert: active view transition is null.
                    // AD-HOC: A visibilitychange listener may have started a transition before this task runs.
                });
            },
        );
    }
}

/// https://drafts.csswg.org/css-view-transitions-1/#dom-document-startviewtransition
/// https://drafts.csswg.org/css-view-transitions-2/#dom-document-startviewtransition
pub(crate) fn start_view_transition(
    this: &DomNode<node_classes::Document>,
    cx: &BrandedCallContext<'_>,
    callback_options: ViewTransitionUpdateCallbackOrStartViewTransitionOptions,
) -> WebIdlResult<Ref<ViewTransition>> {
    let vm = cx.vm();
    let this = CppDocument::from(*this);
    // The method steps for startViewTransition(updateCallback) are as follows:

    // 1. Let transition be a new ViewTransition object in this’s relevant Realm.
    // 2. If updateCallback is provided, set transition’s update callback to updateCallback.
    // NB: Level 2 of the specification also takes the update callback from an options dictionary, whose types become the
    //     active types of transition.
    let (update_callback, types) = match callback_options {
        ViewTransitionUpdateCallbackOrStartViewTransitionOptions::ViewTransitionUpdateCallback(callback) => {
            (Some(callback), None)
        }
        ViewTransitionUpdateCallbackOrStartViewTransitionOptions::StartViewTransitionOptions(options) => {
            (options.update, options.types)
        }
    };
    let types = types
        .unwrap_or_default()
        .iter()
        .map(Utf16FlyString::from_utf16_string)
        .collect();
    let transition = ViewTransition::create(vm, this.clone(), update_callback, types);

    // 3. Let document be this’s relevant global object’s associated document.
    let document = window_from_global_object(this.relevant_settings_object().global_object())
        .expect("the relevant global object of a Document is a Window")
        .associated_document();

    // 4. If document’s visibility state is "hidden", then skip transition with an "InvalidStateError" DOMException,
    //    and return transition.
    if this.visibility_state() == VisibilityState::Hidden {
        ViewTransition::skip_the_view_transition(
            &transition,
            vm,
            SkipReason::DOMException("InvalidStateError", "The document's visibility state is \"hidden\""),
        );
        return Ok(transition);
    }

    // 5. If document’s active view transition is not null, then skip that view transition with an "AbortError"
    //    DOMException in this’s relevant Realm.
    if let Some(active_view_transition) = document.active_view_transition() {
        ViewTransition::skip_the_view_transition(
            &active_view_transition,
            vm,
            SkipReason::DOMException("AbortError", "Document.startViewTransition() was called"),
        );
    }

    // OPTIMIZATION: The dynamic sheet has no rules until the first transition. Avoid parsing an empty sheet and visiting
    //               it in every style sheet traversal for documents that never start one.
    this.ensure_dynamic_view_transition_style_sheet();

    // 6. Set document’s active view transition to transition.
    this.set_active_view_transition(vm, Some(transition));

    // 7. Return transition.
    Ok(transition)
}

/// https://drafts.csswg.org/css-view-transitions-2/#dom-document-activeviewtransition
pub(crate) fn active_view_transition(
    this: &DomNode<node_classes::Document>,
    _: &BrandedCallContext<'_>,
) -> WebIdlResult<Option<Ref<ViewTransition>>> {
    let this = CppDocument::from(*this);
    Ok(this.active_view_transition())
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_document_has_active_view_transition(document: &LentCppCell<cpp_class::Document>) -> bool {
    CppDocument::from_lent(document).active_view_transition().is_some()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_document_perform_pending_transition_operations(document: &LentCppCell<cpp_class::Document>) {
    CppDocument::from_lent(document).perform_pending_transition_operations(Vm::of_this_thread());
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_document_view_transition_page_visibility_change_steps(
    document: &LentCppCell<cpp_class::Document>,
) {
    CppDocument::from_lent(document).view_transition_page_visibility_change_steps(Vm::of_this_thread());
}

/// Skips the active view transition of the document, if it has one, as its document element is about to be removed.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_document_end_view_transition_as_document_element_leaves(
    document: &LentCppCell<cpp_class::Document>,
) {
    let document = CppDocument::from_lent(document);
    if let Some(active_view_transition) = document.active_view_transition() {
        // NB: The removal of the document element runs no script here, so the reactions to the promises that the skip
        //     settles are to wait until it is done. What removes the element has an execution context on the stack, which
        //     keeps the end of this one from performing a microtask checkpoint.
        with_temporary_execution_context(document.relevant_settings_object().realm(), || {
            ViewTransition::skip_the_view_transition(
                &active_view_transition,
                Vm::of_this_thread(),
                SkipReason::DOMException("InvalidStateError", "The document element was removed"),
            );
        });
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_document_update_view_transition_pseudo_element_styles(
    document: &LentCppCell<cpp_class::Document>,
) {
    // NB: The pseudo-elements and their styles exist from the activation of the transition on. Before it, a read sees
    //     what the user agent and author rules alone give.
    if let Some(active_view_transition) = CppDocument::from_lent(document).active_view_transition()
        && active_view_transition.phase() == Phase::Animating
    {
        let _ = active_view_transition.update_pseudo_element_styles(Vm::of_this_thread());
    }
}
