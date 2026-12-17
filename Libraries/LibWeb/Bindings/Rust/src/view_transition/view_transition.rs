/*
 * Copyright (c) 2025, Psychpsyo <psychpsyo@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::{Cell, RefCell};
use std::collections::HashSet;

use ak::{Utf16FlyString, Utf16String};
use indexmap::IndexMap;
use libjs_rust::api::{Gc, GcRefCell, MarkedVec, Realm, Trace, Vm, utf16_formatted};
use libweb_rust::dom::bindings::{self as dom_bindings, TreeLink};
use libweb_rust::dom::node_class::node_classes;
use libweb_rust::typed_om::serialize_an_identifier;

use super::services::Size;
use crate::bindings::callback::PromiseCallbackFunction;
use crate::bindings::dom_node::{DomNode, dom_exception};
use crate::bindings::interface::{
    Ref, Wrappable, allocate, with_temporary_execution_context, with_temporary_execution_context_and_callbacks,
};
use crate::bindings::promise::{TaskSource, queue_a_global_task};
use crate::bindings::world::{
    self, BrandedCallContext, ReactionSteps, StoredPromise, StoredValue, Value, on_main_thread, with_call_context,
};
use crate::bindings::{Exception, WebIdlResult};
use crate::css::css_keyframes_rule::CSSKeyframesRule;
use crate::css::css_rule::AnyCSSRule;
use crate::css::css_style_rule::CSSStyleRule;
use crate::dom::document::CppDocument;
use crate::dom::element::CppElement;
use crate::dom::node::node_of;

#[derive(Clone, Copy)]
struct CapturedImage;

// https://drafts.csswg.org/css-view-transitions-1/#capture-the-image
fn capture_the_image(_element: &CppElement) -> CapturedImage {
    // FIXME: Actually implement this.
    CapturedImage
}

// https://drafts.csswg.org/css-view-transitions-2/#vt-class-algorithms
fn capture_the_class_list(capture: &mut CapturedElement, element: &CppElement) {
    // When capturing the old or new state for an element, perform the following steps given a captured element capture
    // and an element element:

    // 1. Let computedClasses be the computed value of element's view-transition-class.
    let computed_classes = element.view_transition_classes();

    // 2. If computedClasses is not none and is associated with a root in transition's participating tree roots, set
    //    capture's class list to the list of identifier strings in computedClasses (without their associated root).
    // 3. Otherwise, set capture's class list to an empty list.
    // FIXME: Check the root computedClasses is associated with.
    capture.class_list = computed_classes;
}

// https://drafts.csswg.org/css-view-transitions-1/#view-transition-pseudo-elements
#[derive(Clone, Copy, PartialEq, Eq)]
enum PseudoElementType {
    Root,
    Group,
    ImagePair,
    Old,
    New,
}

// https://drafts.csswg.org/css-view-transitions-1/#named-view-transition-pseudo
struct ViewTransitionPseudoElement {
    r#type: PseudoElementType,
    view_transition_name: Option<Utf16FlyString>,
    replaced_content: Option<CapturedImage>,
    children: Vec<ViewTransitionPseudoElement>,
}

impl ViewTransitionPseudoElement {
    fn new(
        r#type: PseudoElementType,
        view_transition_name: Option<&Utf16FlyString>,
        replaced_content: Option<CapturedImage>,
    ) -> Self {
        Self {
            r#type,
            view_transition_name: view_transition_name.cloned(),
            replaced_content,
            children: Vec::new(),
        }
    }

    fn append_child(&mut self, child: Self) -> &mut Self {
        self.children.push(child);
        self.children.last_mut().expect("a child was appended")
    }

    fn find_inclusive_descendant(
        &mut self,
        r#type: PseudoElementType,
        view_transition_name: &Utf16FlyString,
    ) -> Option<&mut Self> {
        if self.r#type == r#type && self.view_transition_name.as_ref() == Some(view_transition_name) {
            return Some(self);
        }
        self.children
            .iter_mut()
            .find_map(|child| child.find_inclusive_descendant(r#type, view_transition_name))
    }
}

// https://drafts.csswg.org/css-view-transitions-1/#captured-element
// FIXME: Add the old transform, writing-mode, direction, text-orientation, mix-blend-mode, backdrop-filter and
//        color-scheme.
#[derive(Default, Trace)]
struct CapturedElement {
    #[gc(untraced)]
    old_image: Option<CapturedImage>,
    #[gc(untraced)]
    old_width: f64,
    #[gc(untraced)]
    old_height: f64,
    new_element: Option<CppElement>,
    #[gc(untraced)]
    class_list: Vec<Utf16FlyString>,

    group_keyframes: Option<Ref<CSSKeyframesRule>>,
    group_animation_name_rule: Option<Ref<CSSStyleRule>>,
    group_styles_rule: Option<Ref<CSSStyleRule>>,
    image_pair_isolation_rule: Option<Ref<CSSStyleRule>>,
    image_animation_name_rule: Option<Ref<CSSStyleRule>>,
}

// https://drafts.csswg.org/css-view-transitions-1/#viewtransition-phase
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Phase {
    PendingCapture,
    UpdateCallbackCalled,
    Animating,
    Done,
}

pub(super) enum SkipReason {
    DOMException(&'static str, &'static str),
    RejectedWith(StoredValue),
}

pub(super) struct Failure;

enum TraversalDecision {
    Continue,
    SkipChildrenAndContinue,
}

// https://drafts.csswg.org/css-view-transitions-1/#viewtransition
#[derive(Trace)]
pub(crate) struct ViewTransition {
    document: CppDocument,

    // https://drafts.csswg.org/css-view-transitions-1/#viewtransition-named-elements
    named_elements: GcRefCell<IndexMap<Utf16FlyString, CapturedElement>>,

    // https://drafts.csswg.org/css-view-transitions-1/#viewtransition-phase
    #[gc(untraced)]
    phase: Cell<Phase>,

    // https://drafts.csswg.org/css-view-transitions-1/#viewtransition-update-callback
    update_callback: Option<PromiseCallbackFunction>,

    // https://drafts.csswg.org/css-view-transitions-1/#viewtransition-ready-promise
    ready_promise: StoredPromise,

    // https://drafts.csswg.org/css-view-transitions-1/#viewtransition-update-callback-done-promise
    update_callback_done_promise: StoredPromise,

    // https://drafts.csswg.org/css-view-transitions-1/#viewtransition-finished-promise
    finished_promise: StoredPromise,

    // https://drafts.csswg.org/css-view-transitions-1/#viewtransition-transition-root-pseudo-element
    #[gc(untraced)]
    transition_root_pseudo_element: RefCell<ViewTransitionPseudoElement>,

    // https://drafts.csswg.org/css-view-transitions-1/#viewtransition-initial-snapshot-containing-block-size
    #[gc(untraced)]
    initial_snapshot_containing_block_size: Cell<Option<Size>>,
}

impl Wrappable for ViewTransition {}

impl ViewTransition {
    pub(super) fn create(
        vm: &Vm,
        document: CppDocument,
        update_callback: Option<PromiseCallbackFunction>,
    ) -> Ref<ViewTransition> {
        let realm = document.relevant_settings_object().realm();
        let ready_promise = StoredPromise::create(vm, realm);
        let update_callback_done_promise = StoredPromise::create(vm, realm);
        let finished_promise = StoredPromise::create(vm, realm);
        finished_promise.mark_as_handled(vm);

        allocate(vm, |_| ViewTransition {
            document,
            named_elements: GcRefCell::default(),
            phase: Cell::new(Phase::PendingCapture),
            update_callback,
            ready_promise,
            update_callback_done_promise,
            finished_promise,
            transition_root_pseudo_element: RefCell::new(ViewTransitionPseudoElement::new(
                PseudoElementType::Root,
                None,
                None,
            )),
            initial_snapshot_containing_block_size: Cell::new(None),
        })
    }

    pub(super) fn phase(&self) -> Phase {
        self.phase.get()
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-relevant-realm
    fn relevant_realm(&self) -> Gc<Realm> {
        self.document.relevant_settings_object().realm()
    }

    // https://drafts.csswg.org/css-view-transitions-1/#dom-viewtransition-updatecallbackdone
    pub(crate) fn update_callback_done<'w>(&self, cx: &BrandedCallContext<'w>) -> WebIdlResult<world::Promise<'w>> {
        Ok(self.update_callback_done_promise.load(cx))
    }

    // https://drafts.csswg.org/css-view-transitions-1/#dom-viewtransition-ready
    pub(crate) fn ready<'w>(&self, cx: &BrandedCallContext<'w>) -> WebIdlResult<world::Promise<'w>> {
        Ok(self.ready_promise.load(cx))
    }

    // https://drafts.csswg.org/css-view-transitions-1/#dom-viewtransition-finished
    pub(crate) fn finished<'w>(&self, cx: &BrandedCallContext<'w>) -> WebIdlResult<world::Promise<'w>> {
        Ok(self.finished_promise.load(cx))
    }

    // https://drafts.csswg.org/css-view-transitions-1/#dom-viewtransition-skiptransition
    pub(crate) fn skip_transition(this: &Ref<Self>, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // The method steps for skipTransition() are:

        // 1. If this's phase is not "done", then skip the view transition for this with an "AbortError" DOMException.
        if this.phase() != Phase::Done {
            Self::skip_the_view_transition(
                this,
                cx.vm(),
                SkipReason::DOMException("AbortError", "ViewTransition.skip_transition() was called"),
            );
        }
        Ok(())
    }

    // https://drafts.csswg.org/css-view-transitions-1/#setup-view-transition
    pub(super) fn setup_view_transition(this: &Ref<Self>, vm: &Vm) {
        // To setup view transition for a ViewTransition transition, perform the following steps:

        // 1. Let document be transition’s relevant global object’s associated document.
        let document = &this.document;

        // 2. Flush the update callback queue.
        // AD-HOC: Spec doesn't say what document to flush it for.
        //         Lets just use the one we have.
        //         (see https://github.com/w3c/csswg-drafts/issues/11986 )
        document.flush_the_update_callback_queue(vm);

        // AD-HOC: One of the callbacks may have skipped transition.
        //         (see https://github.com/w3c/csswg-drafts/issues/11943 )
        if this.phase() == Phase::Done {
            return;
        }

        // 3. Capture the old state for transition.
        //    If failure is returned, then skip the view transition for transition with an "InvalidStateError"
        //    DOMException in transition’s relevant Realm, and return.
        if this.capture_the_old_state(vm).is_err() {
            Self::skip_the_view_transition(
                this,
                vm,
                SkipReason::DOMException("InvalidStateError", "Failed to capture old state"),
            );
            return;
        }

        // 4. Set document’s rendering suppression for view transitions to true.
        document.set_rendering_suppression_for_view_transitions(true);

        // 5. Queue a global task on the DOM manipulation task source, given transition’s relevant global object, to
        //    perform the following steps:
        queue_a_global_task(
            vm,
            this.relevant_realm().global_object(),
            TaskSource::DOMManipulation,
            *this,
            |vm, transition| {
                with_temporary_execution_context(transition.relevant_realm(), || {
                    // 1. If transition’s phase is "done", then abort these steps.
                    // NOTE: This happens if transition was skipped before this point.
                    if transition.phase() == Phase::Done {
                        return;
                    }

                    // 2. schedule the update callback for transition.
                    Self::schedule_the_update_callback(&transition, vm);

                    // 3. Flush the update callback queue.
                    // AD-HOC: Spec doesn't say what document to flush it for.
                    //         Lets just use the one we have.
                    //         (see https://github.com/w3c/csswg-drafts/issues/11986 )
                    //         Also, scheduling the update callback should already do this, see https://github.com/w3c/csswg-drafts/issues/11987
                    transition.document.flush_the_update_callback_queue(vm);
                });
            },
        );
    }

    // https://drafts.csswg.org/css-view-transitions-1/#activate-view-transition
    fn activate_view_transition(this: &Ref<Self>, vm: &Vm) {
        // To activate view transition for a ViewTransition transition, perform the following steps:

        // 1. If transition’s phase is "done", then return.
        // NOTE: This happens if transition was skipped before this point.
        if this.phase() == Phase::Done {
            return;
        }

        // 2. Set transition’s relevant global object’s associated document’s rendering suppression for view transitions to
        //    false.
        this.document.set_rendering_suppression_for_view_transitions(false);

        // 3. If transition’s initial snapshot containing block size is not equal to the snapshot containing block size, then
        //    skip transition with an "InvalidStateError" DOMException in transition’s relevant Realm, and return.
        if this.initial_snapshot_containing_block_size.get() != Some(this.snapshot_containing_block_size()) {
            Self::skip_the_view_transition(
                this,
                vm,
                SkipReason::DOMException(
                    "InvalidStateError",
                    "Transition's initial snapshot containing block size is not equal to the snapshot containing block size",
                ),
            );
            return;
        }

        // 4. Capture the new state for transition.
        //    If failure is returned, then skip transition with an "InvalidStateError" DOMException in transition’s
        //    relevant Realm, and return.
        if this.capture_the_new_state(vm).is_err() {
            Self::skip_the_view_transition(
                this,
                vm,
                SkipReason::DOMException("InvalidStateError", "Failed to capture new state"),
            );
            return;
        }

        // 5. For each capturedElement of transition’s named elements' values:
        for captured_element in this.named_elements.borrow().values() {
            // 1. If capturedElement’s new element is not null, then set capturedElement’s new element’s captured in a
            //    view transition to true.
            if let Some(new_element) = &captured_element.new_element {
                new_element.set_captured_in_a_view_transition(true);
            }
        }

        // 6. Setup transition pseudo-elements for transition.
        this.setup_transition_pseudo_elements(vm);

        // 7. Update pseudo-element styles for transition.
        //    If failure is returned, then skip the view transition for transition with an "InvalidStateError"
        //    DOMException in transition’s relevant Realm, and return.
        // NOTE: The above steps will require running document lifecycle phases, to compute information calculated during
        //       style/layout.
        // FIXME: Figure out what this entails.
        if this.update_pseudo_element_styles(vm).is_err() {
            Self::skip_the_view_transition(
                this,
                vm,
                SkipReason::DOMException("InvalidStateError", "Failed to update pseudo-element styles"),
            );
            return;
        }

        // 8. Set transition’s phase to "animating".
        this.phase.set(Phase::Animating);

        // 9. Resolve transition’s ready promise.
        this.ready_promise.resolve(vm, ());
    }

    // https://drafts.csswg.org/css-view-transitions-1/#capture-the-old-state
    #[expect(
        clippy::field_reassign_with_default,
        reason = "the steps set the items of the struct in turn"
    )]
    fn capture_the_old_state(&self, vm: &Vm) -> Result<(), Failure> {
        // To capture the old state for ViewTransition transition:

        // 1. Let document be transition’s relevant global object’s associated document.
        let document = &self.document;
        document.update_layout_for_view_transition_capture();

        // 2. Let namedElements be transition’s named elements.
        let named_elements = &self.named_elements;

        // 3. Let usedTransitionNames be a new set of strings.
        let mut used_transition_names = HashSet::new();

        // 4. Let captureElements be a new list of elements.
        let capture_elements = MarkedVec::<CppElement>::new(vm);

        // 5. If the snapshot containing block size exceeds an implementation-defined maximum, then return failure.
        let snapshot_containing_block_size = self.snapshot_containing_block_size();
        if snapshot_containing_block_size.width > f64::from(i32::MAX)
            || snapshot_containing_block_size.height > f64::from(i32::MAX)
        {
            return Err(Failure);
        }

        // 6. Set transition’s initial snapshot containing block size to the snapshot containing block size.
        self.initial_snapshot_containing_block_size
            .set(Some(snapshot_containing_block_size));

        // 7. For each element of every element that is connected, and has a node document equal to document, in paint
        //    order:
        // FIXME: Actually do this in paint order
        for_each_element(vm, document, |element| {
            // NB: Step 1 is handled at the end of this function.

            // OPTIMIZATION: Continue early if the element is not rendered, so we don't have to ensure the computed
            //               properties are up to date.
            if !element.is_rendered() {
                return Ok(TraversalDecision::Continue);
            }

            // 2. If element has more than one box fragment, then continue.
            if element.has_more_than_one_box_fragment() {
                return Ok(TraversalDecision::Continue);
            }

            // 3. Let transitionName be the element’s document-scoped view transition name.
            let transition_name = element.document_scoped_view_transition_name();

            // 4. If transitionName is none, or element is not rendered, then continue.
            let Some(transition_name) = transition_name else {
                return Ok(TraversalDecision::Continue);
            };

            // 5. If usedTransitionNames contains transitionName, then:
            if used_transition_names.contains(&transition_name) {
                // 1. For each element in captureElements:
                for element in capture_elements.values().iter() {
                    // 1. Set element’s captured in a view transition to false.
                    element.set_captured_in_a_view_transition(false);
                }

                // 2. return failure.
                return Err(Failure);
            }

            // 6. Append transitionName to usedTransitionNames.
            used_transition_names.insert(transition_name);

            // 7. Set element’s captured in a view transition to true.
            element.set_captured_in_a_view_transition(true);

            // 8. Append element to captureElements.
            capture_elements.push(element.clone());

            // 1. If any flat tree ancestor of this element skips its contents, then continue.
            if element.skips_its_contents() {
                return Ok(TraversalDecision::SkipChildrenAndContinue);
            }

            Ok(TraversalDecision::Continue)
        })?;

        // 8. For each element in captureElements:
        for element in capture_elements.values().iter() {
            // 1. Let capture be a new captured element struct.
            let mut capture = CapturedElement::default();

            // 2. Set capture’s old image to the result of capturing the image of element.
            capture.old_image = Some(capture_the_image(element));

            // 3. Let originalRect be snapshot containing block if element is the document element, otherwise, the
            //    element’s border box.
            let original_rect = if is_document_element(vm, element) {
                snapshot_containing_block_size
            } else {
                element.border_box_size()
            };

            // 4. Set capture’s old width to originalRect’s width.
            capture.old_width = original_rect.width;

            // 5. Set capture’s old height to originalRect’s height.
            capture.old_height = original_rect.height;

            // FIXME: 6. Set capture’s old transform to a <transform-function> that would map element’s border box from the
            //           snapshot containing block origin to its current visual position.

            // FIXME: 7. Set capture’s old writing-mode to the computed value of writing-mode on element.

            // FIXME: 8. Set capture’s old direction to the computed value of direction on element.

            // FIXME: 9. Set capture’s old text-orientation to the computed value of text-orientation on element.

            // FIXME: 10. Set capture’s old mix-blend-mode to the computed value of mix-blend-mode on element.

            // FIXME: 11. Set capture’s old backdrop-filter to the computed value of backdrop-filter on element.

            // FIXME: 12. Set capture’s old color-scheme to the computed value of color-scheme on element.

            // NB: Level 2 captures the class list along with the rest of the old state.
            capture_the_class_list(&mut capture, element);

            // 13. Let transitionName be the computed value of view-transition-name for element.
            let transition_name = element
                .document_scoped_view_transition_name()
                .expect("a captured element has a view transition name");

            // 14. Set namedElements[transitionName] to capture.
            named_elements.borrow_mut(vm).insert(transition_name, capture);
        }

        // 9. For each element in captureElements:
        for element in capture_elements.values().iter() {
            // 1. Set element’s captured in a view transition to false.
            element.set_captured_in_a_view_transition(false);
        }

        self.publish_class_lists();
        Ok(())
    }

    // https://drafts.csswg.org/css-view-transitions-1/#capture-the-new-state
    fn capture_the_new_state(&self, vm: &Vm) -> Result<(), Failure> {
        // To capture the new state for ViewTransition transition:

        // 1. Let document be transition’s relevant global object’s associated document.
        let document = &self.document;
        document.update_layout_for_view_transition_capture();

        // 2. Let namedElements be transition’s named elements.
        let named_elements = &self.named_elements;

        // 3. Let usedTransitionNames be a new set of strings.
        let mut used_transition_names = HashSet::new();

        // 4. For each element of every element that is connected, and has a node document equal to document, in paint
        //    order:
        // FIXME: Actually do this in paint order
        for_each_element(vm, document, |element| {
            // NB: Step 1 is handled at the end of this function.

            // OPTIMIZATION: Continue early if the element is not rendered, so we don't have to ensure the computed
            //               properties are up to date.
            if !element.is_rendered() {
                return Ok(TraversalDecision::Continue);
            }

            // 2. Let transitionName be element’s document-scoped view transition name.
            let transition_name = element.document_scoped_view_transition_name();

            // 3. If transitionName is none, or element is not rendered, then continue.
            let Some(transition_name) = transition_name else {
                return Ok(TraversalDecision::Continue);
            };

            // 4. If element has more than one box fragment, then continue.
            if element.has_more_than_one_box_fragment() {
                return Ok(TraversalDecision::Continue);
            }

            // 5. If usedTransitionNames contains transitionName, then return failure.
            if used_transition_names.contains(&transition_name) {
                return Err(Failure);
            }

            // 6. Append transitionName to usedTransitionNames.
            used_transition_names.insert(transition_name.clone());

            // 7. If namedElements[transitionName] does not exist, then set namedElements[transitionName] to a new
            //    captured element struct.
            let mut named_elements = named_elements.borrow_mut(vm);
            let captured_element = named_elements.entry(transition_name).or_default();

            // 8. Set namedElements[transitionName]'s new element to element.
            captured_element.new_element = Some(element.clone());

            // NB: Level 2 captures the class list along with the rest of the new state.
            capture_the_class_list(captured_element, element);

            // 1. If any flat tree ancestor of this element skips its contents, then continue.
            if element.skips_its_contents() {
                return Ok(TraversalDecision::SkipChildrenAndContinue);
            }

            Ok(TraversalDecision::Continue)
        })?;

        self.publish_class_lists();
        Ok(())
    }

    // https://drafts.csswg.org/css-view-transitions-1/#setup-transition-pseudo-elements
    fn setup_transition_pseudo_elements(&self, vm: &Vm) {
        // To setup transition pseudo-elements for a ViewTransition transition:

        // 1. Let document be transition’s relevant global object’s associated document.
        let document = &self.document;

        // 2. Set document’s show view transition tree to true.
        document.set_show_view_transition_tree(vm, true);

        let mut transition_root_pseudo_element = self.transition_root_pseudo_element.borrow_mut();

        // 3. For each transitionName → capturedElement of transition’s named elements:
        for (transition_name, captured_element) in self.named_elements.borrow_mut(vm).iter_mut() {
            // NB: The name is an arbitrary identifier, which must be escaped where it goes into CSS text.
            let serialized_transition_name = serialize_an_identifier(&utf16_formatted("{}", &[transition_name]));
            let serialized_keyframes_name = serialize_an_identifier(&utf16_formatted(
                "-ua-view-transition-group-anim-{}",
                &[transition_name],
            ));

            // 1. Let group be a new ::view-transition-group(), with its view transition name set to transitionName.
            let group = ViewTransitionPseudoElement::new(PseudoElementType::Group, Some(transition_name), None);

            // 2. Append group to transition’s transition root pseudo-element.
            let group = transition_root_pseudo_element.append_child(group);

            // 3. Let imagePair be a new ::view-transition-image-pair(), with its view transition name set to
            //    transitionName.
            let image_pair =
                ViewTransitionPseudoElement::new(PseudoElementType::ImagePair, Some(transition_name), None);

            // 4. Append imagePair to group.
            let image_pair = group.append_child(image_pair);

            // 5. If capturedElement’s old image is not null, then:
            if captured_element.old_image.is_some() {
                // 1. Let old be a new ::view-transition-old(), with its view transition name set to transitionName,
                //    displaying capturedElement’s old image as its replaced content.
                let old = ViewTransitionPseudoElement::new(
                    PseudoElementType::Old,
                    Some(transition_name),
                    captured_element.old_image,
                );

                // 2. Append old to imagePair.
                image_pair.append_child(old);
            }

            // 6. If capturedElement’s new element is not null, then:
            if captured_element.new_element.is_some() {
                // 1. Let new be a new ::view-transition-new(), with its view transition name set to transitionName.
                // NOTE: The styling of this pseudo is handled in update pseudo-element styles.
                let new = ViewTransitionPseudoElement::new(PseudoElementType::New, Some(transition_name), None);

                // 2. Append new to imagePair.
                image_pair.append_child(new);
            }

            // 7. If capturedElement’s old image is null, then:
            if captured_element.old_image.is_none() {
                // 1. Assert: capturedElement’s new element is not null.
                assert!(captured_element.new_element.is_some());

                // 2. Set capturedElement’s image animation name rule to a new CSSStyleRule representing the following
                //    CSS, and append it to document’s dynamic view transition style sheet:
                //     :root::view-transition-new(transitionName) {
                //       animation-name: -ua-view-transition-fade-in;
                //     }
                // NOTE: The above code example contains variables to be replaced.
                captured_element.image_animation_name_rule = Some(self.append_style_rule(
                    vm,
                    &utf16_formatted(
                        "
                        :root::view-transition-new({}) {
                            animation-name: -ua-view-transition-fade-in;
                        }
                        ",
                        &[&serialized_transition_name],
                    ),
                ));
            }

            // 8. If capturedElement’s new element is null, then:
            if captured_element.new_element.is_none() {
                // 1. Assert: capturedElement’s old image is not null.
                assert!(captured_element.old_image.is_some());

                // 2. Set capturedElement’s image animation name rule to a new CSSStyleRule representing the following
                //    CSS, and append it to document’s dynamic view transition style sheet:
                //     :root::view-transition-old(transitionName) {
                //       animation-name: -ua-view-transition-fade-out;
                //     }
                // NOTE: The above code example contains variables to be replaced.
                captured_element.image_animation_name_rule = Some(self.append_style_rule(
                    vm,
                    &utf16_formatted(
                        "
                        :root::view-transition-old({}) {
                            animation-name: -ua-view-transition-fade-out;
                        }
                        ",
                        &[&serialized_transition_name],
                    ),
                ));
            }

            // 9. If both of capturedElement’s old image and new element are not null, then:
            if captured_element.old_image.is_some() && captured_element.new_element.is_some() {
                // FIXME: 1. Let transform be capturedElement’s old transform.

                // 2. Let width be capturedElement’s old width.
                let width = captured_element.old_width;

                // 3. Let height be capturedElement’s old height.
                let height = captured_element.old_height;

                // FIXME: 4. Let backdropFilter be capturedElement’s old backdrop-filter.

                // 5. Set capturedElement’s group keyframes to a new CSSKeyframesRule representing the following CSS, and
                //    append it to document’s dynamic view transition style sheet:
                //     @keyframes -ua-view-transition-group-anim-transitionName {
                //       from {
                //         transform: transform;
                //         width: width;
                //         height: height;
                //         backdrop-filter: backdropFilter;
                //       }
                //     }
                // NOTE: The above code example contains variables to be replaced.
                // FIXME: The transform and the backdrop-filter should be the serialized variables, and the width and the
                //        height should have a unit.
                let AnyCSSRule::CSSKeyframesRule(group_keyframes) = self.append_rule(
                    vm,
                    &utf16_formatted(
                        "
                        @keyframes {} {
                            from {
                                transform: transform;
                                width: {};
                                height: {};
                                backdrop-filter: backdrop_filter;
                            }
                        }
                        ",
                        &[&serialized_keyframes_name, &width, &height],
                    ),
                ) else {
                    unreachable!("the text is that of a @keyframes rule");
                };
                captured_element.group_keyframes = Some(group_keyframes);

                // 6. Set capturedElement’s group animation name rule to a new CSSStyleRule representing the following
                //    CSS, and append it to document’s dynamic view transition style sheet:
                //     :root::view-transition-group(transitionName) {
                //       animation-name: -ua-view-transition-group-anim-transitionName;
                //     }
                // NOTE: The above code example contains variables to be replaced.
                captured_element.group_animation_name_rule = Some(self.append_style_rule(
                    vm,
                    &utf16_formatted(
                        "
                        :root::view-transition-group({}) {
                            animation-name: {};
                        }
                        ",
                        &[&serialized_transition_name, &serialized_keyframes_name],
                    ),
                ));

                // 7. Set capturedElement’s image pair isolation rule to a new CSSStyleRule representing the following CSS,
                //    and append it to document’s dynamic view transition style sheet:
                //     :root::view-transition-image-pair(transitionName) {
                //       isolation: isolate;
                //     }
                // NOTE: The above code example contains variables to be replaced.
                captured_element.image_pair_isolation_rule = Some(self.append_style_rule(
                    vm,
                    &utf16_formatted(
                        "
                        :root::view-transition-image-pair({}) {
                            isolation: isolate;
                        }
                        ",
                        &[&serialized_transition_name],
                    ),
                ));

                // 8. Set capturedElement’s image animation name rule to a new CSSStyleRule representing the following
                //    CSS, and append it to document’s dynamic view transition style sheet:
                //     :root::view-transition-old(transitionName) {
                //       animation-name: -ua-view-transition-fade-out, -ua-mix-blend-mode-plus-lighter;
                //     }
                //     :root::view-transition-new(transitionName) {
                //       animation-name: -ua-view-transition-fade-in, -ua-mix-blend-mode-plus-lighter;
                //     }
                // NOTE: The above code example contains variables to be replaced.
                // NOTE: mix-blend-mode: plus-lighter ensures that the blending of identical pixels from the old and new
                //       images results in the same color value as those pixels, and achieves a “correct” cross-fade.
                // AD-HOC: We can't use the given CSS exactly since it is two rules, not one.
                //         Instead we turn it into one rule, with both of them nested inside.
                captured_element.image_animation_name_rule = Some(self.append_style_rule(
                    vm,
                    &utf16_formatted(
                        "
                        :root {
                            &::view-transition-old({}) {
                                animation-name: -ua-view-transition-fade-out, -ua-mix-blend-mode-plus-lighter;
                            }
                            &::view-transition-new({}) {
                                animation-name: -ua-view-transition-fade-in, -ua-mix-blend-mode-plus-lighter;
                            }
                        }
                        ",
                        &[&serialized_transition_name, &serialized_transition_name],
                    ),
                ));
            }
        }
    }

    // https://drafts.csswg.org/css-view-transitions-1/#call-the-update-callback
    pub(super) fn call_the_update_callback(this: &Ref<Self>, vm: &Vm) {
        // To call the update callback of a ViewTransition transition:

        // 1. Assert: transition’s phase is "done", or before "update-callback-called".
        assert!(this.phase() == Phase::Done || this.phase() < Phase::UpdateCallbackCalled);

        // 2. If transition’s phase is not "done", then set transition’s phase to "update-callback-called".
        if this.phase() != Phase::Done {
            this.phase.set(Phase::UpdateCallbackCalled);
        }

        let realm = this.relevant_realm();
        with_temporary_execution_context_and_callbacks(realm, || {
            // 3. Let callbackPromise be null.
            let callback_promise = match &this.update_callback {
                // 4. If transition’s update callback is null, then set callbackPromise to a promise resolved with undefined,
                //    in transition’s relevant Realm.
                None => StoredPromise::create_resolved(vm, realm, ()),

                // 5. Otherwise, set callbackPromise to the result of invoking transition’s update callback.
                Some(update_callback) => update_callback.invoke(vm, (), ()),
            };

            // 6. Let fulfillSteps be to following steps:
            let fulfill_steps: ReactionSteps<Ref<Self>> = |cx, transition, _| {
                let vm = cx.vm();
                with_temporary_execution_context(transition.relevant_realm(), || {
                    // 1. Resolve transition’s update callback done promise with undefined.
                    transition.update_callback_done_promise.resolve(vm, ());

                    // 2. Activate transition.
                    Self::activate_view_transition(&transition, vm);
                });
                Ok(Value::UNDEFINED)
            };

            // 7. Let rejectSteps be the following steps given reason:
            let reject_steps: ReactionSteps<Ref<Self>> = |cx, transition, reason| {
                let vm = cx.vm();
                let reason = StoredValue::store(reason);
                with_temporary_execution_context(transition.relevant_realm(), || {
                    // 1. Reject transition’s update callback done promise with reason.
                    transition.update_callback_done_promise.reject(vm, reason);

                    // 2. If transition’s phase is "done", then return.
                    // NOTE: This happens if transition was skipped before this point.
                    if transition.phase() == Phase::Done {
                        return;
                    }

                    // 3. Mark as handled transition’s ready promise.
                    // NOTE: transition’s update callback done promise will provide the unhandledrejection. This step
                    //       avoids a duplicate.
                    transition.ready_promise.mark_as_handled(vm);

                    // 4. Skip the view transition transition with reason.
                    Self::skip_the_view_transition(&transition, vm, SkipReason::RejectedWith(reason));
                });
                Ok(Value::UNDEFINED)
            };

            // 8. React to callbackPromise with fulfillSteps and rejectSteps.
            callback_promise.react(vm, *this, Some(fulfill_steps), Some(reject_steps));

            // FIXME: 9. To skip a transition after a timeout, the user agent may perform the following steps in parallel:
        });
    }

    // https://drafts.csswg.org/css-view-transitions-1/#schedule-the-update-callback
    fn schedule_the_update_callback(this: &Ref<Self>, vm: &Vm) {
        // To schedule the update callback given a ViewTransition transition:

        // 1. Append transition to transition’s relevant settings object’s update callback queue.
        // AD-HOC: The update callback queue is a property on document, not a settings object.
        //         For now we'll just put it on the relevant global object's associated document.
        //         Spec bug is filed at https://github.com/w3c/csswg-drafts/issues/11986
        this.document.append_to_the_update_callback_queue(vm, *this);

        // 2. Queue a global task on the DOM manipulation task source, given transition’s relevant global object, to flush
        //    the update callback queue.
        queue_a_global_task(
            vm,
            this.relevant_realm().global_object(),
            TaskSource::DOMManipulation,
            *this,
            |vm, transition| {
                // AD-HOC: Spec doesn't say what document to flush it for.
                //         Lets just use the one we use elsewhere.
                //         (see https://github.com/w3c/csswg-drafts/issues/11986 )
                transition.document.flush_the_update_callback_queue(vm);
            },
        );
    }

    // https://drafts.csswg.org/css-view-transitions-1/#skip-the-view-transition
    pub(super) fn skip_the_view_transition(this: &Ref<Self>, vm: &Vm, reason: SkipReason) {
        // To skip the view transition for ViewTransition transition with reason reason:

        // 1. Let document be transition’s relevant global object’s associated document.
        let document = &this.document;

        // 2. Assert: transition’s phase is not "done".
        assert!(this.phase() != Phase::Done);

        // 3. If transition’s phase is before "update-callback-called", then schedule the update callback for transition.
        if this.phase() < Phase::UpdateCallbackCalled {
            Self::schedule_the_update_callback(this, vm);
        }

        // 4. Set rendering suppression for view transitions to false.
        document.set_rendering_suppression_for_view_transitions(false);

        // 5. If document’s active view transition is transition, Clear view transition transition.
        if document.active_view_transition() == Some(*this) {
            Self::clear_view_transition(this, vm);
        }

        // 6. Set transition’s phase to "done".
        this.phase.set(Phase::Done);

        // 7. Reject transition’s ready promise with reason.
        // NOTE: The ready promise may already be resolved at this point, if skipTransition() is called after we start
        //       animating. In that case, this step is a no-op.
        with_temporary_execution_context_and_callbacks(this.relevant_realm(), || {
            match reason {
                SkipReason::DOMException(name, message) => {
                    this.ready_promise
                        .reject_with_exception(vm, dom_exception(name, message));
                }
                SkipReason::RejectedWith(reason) => this.ready_promise.reject(vm, reason),
            }

            // 8. Resolve transition’s finished promise with the result of reacting to transition’s update callback done
            //    promise:
            //    - If the promise was fulfilled, then return undefined.
            // NOTE: Since the rejection of transition’s update callback done promise isn’t explicitly handled here, if
            //       transition’s update callback done promise rejects, then transition’s finished promise will reject
            //       with the same reason.
            let reaction = this
                .update_callback_done_promise
                .upon_fulfillment(vm, (), |_, (), _| Ok(Value::UNDEFINED));
            this.finished_promise.resolve(vm, reaction);
        });
    }

    // https://drafts.csswg.org/css-view-transitions-1/#handle-transition-frame
    pub(super) fn handle_transition_frame(this: &Ref<Self>, vm: &Vm) {
        // To handle transition frame given a ViewTransition transition:

        // 1. Let document be transition’s relevant global object’s associated document.
        // 2. Let hasActiveAnimations be a boolean, initially false.
        let has_active_animations = false;

        // FIXME: 3. For each element of transition’s transition root pseudo-element’s inclusive descendants:
        // FIXME:    - For each animation whose timeline is a document timeline associated with document, and contains at
        //             least one associated effect whose effect target is element, set hasActiveAnimations to true if any of
        //             the following conditions are true:
        //             - animation’s play state is paused or running.
        //             - document’s pending animation event queue has any events associated with animation.

        // 4. If hasActiveAnimations is false:
        if !has_active_animations {
            // 1. Set transition’s phase to "done".
            this.phase.set(Phase::Done);

            // 2. Clear view transition transition.
            Self::clear_view_transition(this, vm);

            // 3. Resolve transition’s finished promise.
            // FIXME: Without this temporary execution context, this would fail an assert later on about missing one.
            //        Figure out why and where this actually needs to be handled.
            with_temporary_execution_context(this.relevant_realm(), || {
                this.finished_promise.resolve(vm, ());
            });

            // 4. Return.
            return;
        }

        // 5. If transition’s initial snapshot containing block size is not equal to the snapshot containing block size,
        //    then skip the view transition for transition with an "InvalidStateError" DOMException in transition’s relevant
        //    Realm, and return.
        if this.initial_snapshot_containing_block_size.get() != Some(this.snapshot_containing_block_size()) {
            Self::skip_the_view_transition(
                this,
                vm,
                SkipReason::DOMException(
                    "InvalidStateError",
                    "Transition's initial snapshot containing block size is not equal to the snapshot containing block size",
                ),
            );
            return;
        }

        // 6. Update pseudo-element styles for transition.
        //    If failure is returned, then skip the view transition for transition with an "InvalidStateError"
        //    DOMException in transition’s relevant Realm, and return.
        if this.update_pseudo_element_styles(vm).is_err() {
            Self::skip_the_view_transition(
                this,
                vm,
                SkipReason::DOMException("InvalidStateError", "Failed to update pseudo-element styles"),
            );
        }
    }

    // https://drafts.csswg.org/css-view-transitions-1/#update-pseudo-element-styles
    pub(super) fn update_pseudo_element_styles(&self, vm: &Vm) -> Result<(), Failure> {
        // NB: Ensure layout is up to date before reading the new elements' boxes.
        self.document.update_layout_for_view_transition_pseudo_element_styles();

        // To update pseudo-element styles for a ViewTransition transition:

        // 1. For each transitionName → capturedElement of transition’s named elements:
        for (transition_name, captured_element) in self.named_elements.borrow_mut(vm).iter_mut() {
            // NB: The name is an arbitrary identifier, which must be escaped where it goes into CSS text.
            let serialized_transition_name = serialize_an_identifier(&utf16_formatted("{}", &[transition_name]));

            // 1. Let width, height, transform, writingMode, direction, textOrientation, mixBlendMode, backdropFilter and
            //    colorScheme be null.
            // FIXME: Add all of them but the width and the height.
            let (width, height) = match &captured_element.new_element {
                // 2. If capturedElement’s new element is null, then:
                None => {
                    // 1. Set width to capturedElement’s old width.
                    let width = captured_element.old_width;

                    // 2. Set height to capturedElement’s old height.
                    let height = captured_element.old_height;

                    // FIXME: 3. Set transform to capturedElement’s old transform.

                    // FIXME: 4. Set writingMode to capturedElement’s old writing-mode.

                    // FIXME: 5. Set direction to capturedElement’s old direction.

                    // FIXME: 6. Set textOrientation to capturedElement’s old text-orientation.

                    // FIXME: 7. Set mixBlendMode to capturedElement’s old mix-blend-mode.

                    // FIXME: 8. Set backdropFilter to capturedElement’s old backdrop-filter.

                    // FIXME: 9. Set colorScheme to capturedElement’s old color-scheme.

                    (width, height)
                }

                // 3. Otherwise:
                Some(new_element) => {
                    // 1. Return failure if any of the following conditions are true:

                    //    - capturedElement’s new element is not rendered.
                    // NB: This is checked first, as ancestors of an element that is not rendered may have no computed
                    //     style.
                    if !new_element.is_rendered() {
                        return Err(Failure);
                    }

                    //    - capturedElement’s new element has a flat tree ancestor that skips its contents.
                    let mut ancestor = new_element.flat_tree_parent_element();
                    while let Some(element) = ancestor {
                        if element.skips_its_contents() {
                            return Err(Failure);
                        }
                        ancestor = element.flat_tree_parent_element();
                    }

                    //    - capturedElement has more than one box fragment.
                    // FIXME: capturedElement would not have box fragments. Update this once the spec issue for that has been
                    //        resolved: https://github.com/w3c/csswg-drafts/issues/11991
                    if new_element.has_more_than_one_box_fragment() {
                        return Err(Failure);
                    }

                    // NOTE: Other rendering constraints are enforced via capturedElement’s new element being captured in a
                    //       view transition.

                    // 2. Let newRect be the snapshot containing block if capturedElement’s new element is the document
                    //    element, otherwise, capturedElement’s border box.
                    let new_rect = if is_document_element(vm, new_element) {
                        self.snapshot_containing_block_size()
                    } else {
                        new_element.border_box_size()
                    };

                    // 3. Set width to the current width of newRect.
                    let width = new_rect.width;

                    // 4. Set height to the current height of newRect.
                    let height = new_rect.height;

                    // FIXME: 5. Set transform to a transform that would map newRect from the snapshot containing block
                    //           origin to its current visual position.

                    // FIXME: 6. Set writingMode to the computed value of writing-mode on capturedElement’s new element.

                    // FIXME: 7. Set direction to the computed value of direction on capturedElement’s new element.

                    // FIXME: 8. Set textOrientation to the computed value of text-orientation on capturedElement’s new
                    //           element.

                    // FIXME: 9. Set mixBlendMode to the computed value of mix-blend-mode on capturedElement’s new element.

                    // FIXME: 10. Set backdropFilter to the computed value of backdrop-filter on capturedElement’s new
                    //            element.

                    // FIXME: 11. Set colorScheme to the computed value of color-scheme on capturedElement’s new element.

                    (width, height)
                }
            };

            match captured_element.group_styles_rule {
                // 4. If capturedElement’s group styles rule is null, then set capturedElement’s group styles rule to a new
                //    CSSStyleRule representing the following CSS, and append it to transition’s relevant global object’s
                //    associated document’s dynamic view transition style sheet.
                //     :root::view-transition-group(transitionName) {
                //       width: width;
                //       height: height;
                //       transform: transform;
                //       writing-mode: writingMode;
                //       direction: direction;
                //       text-orientation: textOrientation;
                //       mix-blend-mode: mixBlendMode;
                //       backdrop-filter: backdropFilter;
                //       color-scheme: colorScheme;
                //     }
                // NOTE: The above code example contains variables to be replaced.
                // FIXME: All of the values should be the serialized variables, and the width and the height should have a
                //        unit.
                None => {
                    captured_element.group_styles_rule = Some(self.append_style_rule(
                        vm,
                        &utf16_formatted(
                            "
                            :root::view-transition-group({}) {
                                width: {};
                                height: {};
                                transform: transform;
                                writing-mode: writing_mode;
                                direction: direction;
                                text-orientation: text_orientation;
                                mix-blend-mode: mix_blend_mode;
                                backdrop-filter: backdrop_filter;
                                color-scheme: color_scheme;
                            }
                            ",
                            &[&serialized_transition_name, &width, &height],
                        ),
                    ));
                }

                // Otherwise, update capturedElement’s group styles rule to match the following CSS:
                // FIXME: Update the declarations as well.
                Some(group_styles_rule) => {
                    group_styles_rule.replace_selectors(&utf16_formatted(
                        ":root::view-transition-group({})",
                        &[&serialized_transition_name],
                    ));
                }
            }

            // 5. If capturedElement’s new element is not null, then:
            if let Some(new_element) = &captured_element.new_element {
                // 1. Let new be the ::view-transition-new() with the view transition name transitionName.
                let mut transition_root_pseudo_element = self.transition_root_pseudo_element.borrow_mut();
                let new =
                    transition_root_pseudo_element.find_inclusive_descendant(PseudoElementType::New, transition_name);

                // 2. Set new’s replaced element content to the result of capturing the image of capturedElement’s new
                //    element.
                if let Some(new) = new {
                    new.replaced_content = Some(capture_the_image(new_element));
                }
            }
        }
        Ok(())
    }

    // https://drafts.csswg.org/css-view-transitions-1/#clear-view-transition
    fn clear_view_transition(this: &Ref<Self>, vm: &Vm) {
        // To clear view transition of a ViewTransition transition:

        // 1. Let document be transition’s relevant global object’s associated document.
        let document = &this.document;

        // 2. Assert: document’s active view transition is transition.
        assert!(document.active_view_transition() == Some(*this));

        // 3. For each capturedElement of transition’s named elements' values:
        for captured_element in this.named_elements.borrow().values() {
            // 1. If capturedElement’s new element is not null, then set capturedElement’s new element’s captured in a
            //    view transition to false.
            if let Some(new_element) = &captured_element.new_element {
                new_element.set_captured_in_a_view_transition(false);
            }

            // 2. For each style of capturedElement’s style definitions:
            let style_definitions = [
                captured_element.group_keyframes.map(AnyCSSRule::CSSKeyframesRule),
                captured_element.group_animation_name_rule.map(AnyCSSRule::CSSStyleRule),
                captured_element.group_styles_rule.map(AnyCSSRule::CSSStyleRule),
                captured_element.image_pair_isolation_rule.map(AnyCSSRule::CSSStyleRule),
                captured_element.image_animation_name_rule.map(AnyCSSRule::CSSStyleRule),
            ];
            for style in style_definitions.into_iter().flatten() {
                // 1. If style is not null, and style is in document’s dynamic view transition style sheet, then remove
                //    style from document’s dynamic view transition style sheet.
                this.remove_rule(vm, style);
            }
        }

        // NB: With no captured element, the classes of a named view transition pseudo-element selector match nothing.
        document.set_view_transition_captured_classes(&[]);

        // 4. Set document’s show view transition tree to false.
        document.set_show_view_transition_tree(vm, false);

        // 5. Set document’s active view transition to null.
        document.set_active_view_transition(vm, None);
    }

    /// Has the selectors of the named view transition pseudo-elements match their classes against the class lists of
    /// the captured elements.
    /// https://drafts.csswg.org/css-view-transitions-2/#pseudo-element-class-additions
    fn publish_class_lists(&self) {
        let named_elements = self.named_elements.borrow();
        let classes: Vec<_> = named_elements
            .iter()
            .flat_map(|(name, captured_element)| captured_element.class_list.iter().map(move |class| (name, class)))
            .collect();
        self.document.set_view_transition_captured_classes(&classes);
    }

    /// https://drafts.csswg.org/css-view-transitions-1/#snapshot-containing-block-size
    fn snapshot_containing_block_size(&self) -> Size {
        self.document
            .navigable()
            .expect("the document of a view transition that is not skipped has a navigable")
            .snapshot_containing_block_size()
    }

    fn append_rule(&self, vm: &Vm, rule: &Utf16String) -> AnyCSSRule {
        let stylesheet = self.document.dynamic_view_transition_style_sheet();
        with_call_context(vm, self.relevant_realm(), |cx| {
            let rules = stylesheet.css_rules(cx)?;
            let index = stylesheet.insert_rule(cx, rule.clone(), rules.length(cx)?)?;
            Ok(rules.rule_at(vm, index as usize))
        })
        .unwrap_or_else(|_: Exception| unreachable!("the rule is valid, and the style sheet can be modified"))
    }

    fn append_style_rule(&self, vm: &Vm, rule: &Utf16String) -> Ref<CSSStyleRule> {
        let AnyCSSRule::CSSStyleRule(style_rule) = self.append_rule(vm, rule) else {
            unreachable!("the text is that of a style rule");
        };
        style_rule
    }

    fn remove_rule(&self, vm: &Vm, rule: AnyCSSRule) {
        let stylesheet = self.document.dynamic_view_transition_style_sheet();
        with_call_context(vm, self.relevant_realm(), |cx| {
            let rules = stylesheet.css_rules(cx)?;
            for index in 0..rules.length(cx)? {
                if rules.rule_at(vm, index as usize).cell() == rule.cell() {
                    return stylesheet.delete_rule(cx, index);
                }
            }
            Ok(())
        })
        .unwrap_or_else(|_: Exception| unreachable!("the rule is in the style sheet, which can be modified"));
    }
}

fn tree_link(vm: &Vm, node: DomNode, link: TreeLink) -> Option<DomNode> {
    // SAFETY: The node is held on the stack before anything calls into C++.
    unsafe { dom_bindings::tree_link(on_main_thread(vm), node.cell(), link) }.map(node_of)
}

/// https://dom.spec.whatwg.org/#document-element
fn is_document_element(vm: &Vm, element: &CppElement) -> bool {
    tree_link(vm, node_of(element.cell()), TreeLink::Parent)
        .is_some_and(|parent| parent.as_ptr() == element.document().as_ptr())
}

fn for_each_element(
    vm: &Vm,
    document: &CppDocument,
    mut steps: impl FnMut(&CppElement) -> Result<TraversalDecision, Failure>,
) -> Result<(), Failure> {
    // SAFETY: The node is held on the stack before anything calls into C++.
    let document_element = unsafe { dom_bindings::document_element(on_main_thread(vm), document.cell()) };
    let Some(root) = document_element.map(node_of) else {
        return Ok(());
    };

    let mut current = Some(root);
    while let Some(node) = current {
        let decision = match node.downcast::<node_classes::Element>() {
            Some(element) => steps(&element.into())?,
            None => TraversalDecision::Continue,
        };
        let first_child = match decision {
            TraversalDecision::Continue => tree_link(vm, node, TreeLink::FirstChild),
            TraversalDecision::SkipChildrenAndContinue => None,
        };
        current = first_child.or_else(|| next_after_subtree(vm, node, root));
    }
    Ok(())
}

fn next_after_subtree(vm: &Vm, node: DomNode, root: DomNode) -> Option<DomNode> {
    let mut current = node;
    while current != root {
        if let Some(next_sibling) = tree_link(vm, current, TreeLink::NextSibling) {
            return Some(next_sibling);
        }
        current = tree_link(vm, current, TreeLink::Parent)?;
    }
    None
}
