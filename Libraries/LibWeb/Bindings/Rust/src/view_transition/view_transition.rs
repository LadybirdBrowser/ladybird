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
use libweb_rust::computed_style_read::computed_style_map::serialized_computed_value;
use libweb_rust::dom::bindings::{self as dom_bindings, TreeLink};
use libweb_rust::dom::cssom_view::border_box_transform_to_viewport;
use libweb_rust::dom::node_class::node_classes;
use libweb_rust::dom::view_transition_tree::ViewTransitionImage;
use libweb_rust::dom::view_transition_tree::{
    self, ViewTransitionGroupEntry, ViewTransitionNewImage, clear_view_transition_tree, set_up_view_transition_tree,
    set_view_transition_new_images, view_transition_tree_has_active_animations,
};
use libweb_rust::property_id;
use libweb_rust::scope_sheets::replace_view_transition_sheet_rules;
use libweb_rust::typed_om::serialize_an_identifier;

use super::services::Size;
use super::view_transition_type_set::ViewTransitionTypeSet;
use crate::bindings::Exception;
use crate::bindings::WebIdlResult;
use crate::bindings::callback::PromiseCallbackFunction;
use crate::bindings::dom_node::DomNode;
use crate::bindings::environment_settings_object::relevant_settings_object;
use crate::bindings::interface::{
    Ref, Wrappable, allocate, with_temporary_execution_context, with_temporary_execution_context_and_callbacks,
};
use crate::bindings::promise::{TaskSource, WaitingSteps, queue_a_global_task};
use crate::bindings::world::{
    self, BrandedCallContext, PromiseSteps, StoredPromise, StoredValue, Value, on_main_thread,
};
use crate::css::css_rule::RuleText;
use crate::dom::document::CppDocument;
use crate::dom::element::CppElement;
use crate::dom::node::node_of;
use crate::html::window_or_worker_global_scope::CppWindowOrWorkerGlobalScope;

/// https://drafts.csswg.org/css-view-transitions-2/#dictdef-startviewtransitionoptions
pub(crate) struct StartViewTransitionOptions {
    pub(crate) types: Option<Vec<Utf16String>>,
    pub(crate) update: Option<PromiseCallbackFunction>,
}

/// (ViewTransitionUpdateCallback or StartViewTransitionOptions), the options of startViewTransition().
pub(crate) enum ViewTransitionUpdateCallbackOrStartViewTransitionOptions {
    ViewTransitionUpdateCallback(PromiseCallbackFunction),
    StartViewTransitionOptions(StartViewTransitionOptions),
}

/// A captured image, with the natural size to show it in.
#[derive(Clone)]
struct CapturedImage {
    natural_size: Size,
    /// None for an element that draws nothing.
    image: Option<ViewTransitionImage>,
}

// https://drafts.csswg.org/css-view-transitions-1/#capture-the-image
// NB: `natural_size` is the size of the snapshot containing block for the document element, and of the element's border
//     box otherwise. `previous_image` is the image captured of the element before, if there is one.
fn capture_the_image(
    vm: &Vm,
    element: &CppElement,
    natural_size: Size,
    previous_image: Option<ViewTransitionImage>,
) -> CapturedImage {
    CapturedImage {
        natural_size,
        image: element.capture_view_transition_image(is_document_element(vm, element), previous_image),
    }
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
    capture.class_list = computed_classes;
}

/// The width, height, transform, writing-mode, direction, text-orientation, mix-blend-mode, backdrop-filter and
/// color-scheme that the old state or the new element of a captured element gives its group, the values as CSS text.
#[derive(Clone, Default, PartialEq)]
struct GroupValues {
    width: f64,
    height: f64,
    transform: Utf16String,
    writing_mode: Utf16String,
    direction: Utf16String,
    text_orientation: Utf16String,
    mix_blend_mode: Utf16String,
    backdrop_filter: Utf16String,
    color_scheme: Utf16String,
}

impl GroupValues {
    /// The values of `element`, the size of whose rect is `size`: the snapshot containing block for the document element,
    /// and its border box otherwise.
    fn of(vm: &Vm, element: &CppElement, size: Size) -> Self {
        Self {
            width: size.width,
            height: size.height,
            transform: transform_from_the_snapshot_containing_block_origin(vm, element, size),
            writing_mode: computed_value(vm, element, property_id::WRITING_MODE),
            direction: computed_value(vm, element, property_id::DIRECTION),
            text_orientation: computed_value(vm, element, property_id::TEXT_ORIENTATION),
            mix_blend_mode: computed_value(vm, element, property_id::MIX_BLEND_MODE),
            backdrop_filter: computed_value(vm, element, property_id::BACKDROP_FILTER),
            color_scheme: computed_value(vm, element, property_id::COLOR_SCHEME),
        }
    }
}

/// The serialization of the computed value of a longhand for `element`, which is rendered.
fn computed_value(vm: &Vm, element: &CppElement, property: u16) -> Utf16String {
    serialized_computed_value(on_main_thread(vm), element.cell(), property, &Utf16String::default())
        .expect("a rendered element has a computed value of every longhand")
}

/// A <transform-function> that maps the border box of `element`, whose size is `size`, from the snapshot containing
/// block origin to its current visual position.
/// NB: The rect of the document element is the snapshot containing block itself, which the identity maps.
fn transform_from_the_snapshot_containing_block_origin(vm: &Vm, element: &CppElement, size: Size) -> Utf16String {
    const IDENTITY: [[f32; 4]; 4] = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    // NB: The snapshot containing block is the viewport, which starts where the layout viewport does.
    let mut rows = match is_document_element(vm, element) {
        true => IDENTITY,
        false => border_box_transform_to_viewport(on_main_thread(vm), element.cell()).unwrap_or(IDENTITY),
    };
    // NB: The group applies the transform around its transform-origin, which is the center of its box, so the matrix
    //     is the one between a translation to that center and the translation back.
    let center = [(size.width / 2.0) as f32, (size.height / 2.0) as f32];
    for row in &mut rows {
        row[3] += row[0] * center[0] + row[1] * center[1];
    }
    let last_row = rows[3];
    for (row, center) in rows.iter_mut().zip(center) {
        for (value, last) in row.iter_mut().zip(last_row) {
            *value -= center * last;
        }
    }
    let is_2d_affine =
        rows[0][2] == 0.0 && rows[1][2] == 0.0 && rows[2] == [0.0, 0.0, 1.0, 0.0] && rows[3] == [0.0, 0.0, 0.0, 1.0];
    // https://drafts.csswg.org/css-transforms-1/#funcdef-transform-matrix
    // https://drafts.csswg.org/css-transforms-2/#funcdef-matrix3d
    let text = if is_2d_affine {
        let [a, b, c, d, e, f] = [rows[0][0], rows[1][0], rows[0][1], rows[1][1], rows[0][3], rows[1][3]];
        format!("matrix({a}, {b}, {c}, {d}, {e}, {f})")
    } else {
        let values: Vec<String> = (0..4)
            .flat_map(|column| (0..4).map(move |row| rows[row][column].to_string()))
            .collect();
        format!("matrix3d({})", values.join(", "))
    };
    Utf16String::from_utf8(&text)
}

// https://drafts.csswg.org/css-view-transitions-1/#captured-element
#[derive(Default, Trace)]
struct CapturedElement {
    #[gc(untraced)]
    old_image: Option<CapturedImage>,
    /// The old width, height, transform, writing-mode, direction, text-orientation, mix-blend-mode, backdrop-filter and
    /// color-scheme.
    #[gc(untraced)]
    old: GroupValues,
    new_element: Option<CppElement>,
    /// The image captured of the new element last.
    #[gc(untraced)]
    new_image: Option<ViewTransitionImage>,
    #[gc(untraced)]
    class_list: Vec<Utf16FlyString>,

    /// The values that the group styles rule gives the group, or none while there is no such rule.
    #[gc(untraced)]
    group_styles: Option<GroupValues>,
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

    // https://drafts.csswg.org/css-view-transitions-2/#viewtransition-active-types
    active_types: Ref<ViewTransitionTypeSet>,

    // https://drafts.csswg.org/css-view-transitions-1/#viewtransition-initial-snapshot-containing-block-size
    #[gc(untraced)]
    initial_snapshot_containing_block_size: Cell<Option<Size>>,

    /// The style definitions of all captured elements, as the text of their rules, without the group styles rules.
    #[gc(untraced)]
    setup_rules: RefCell<Utf16String>,

    /// Whether the dynamic view transition style sheet holds the style definitions as they are now.
    #[gc(untraced)]
    dynamic_style_sheet_is_current: Cell<bool>,
}

impl Wrappable for ViewTransition {}

impl ViewTransition {
    pub(super) fn create(
        vm: &Vm,
        document: CppDocument,
        update_callback: Option<PromiseCallbackFunction>,
        active_types: Vec<Utf16FlyString>,
    ) -> Ref<ViewTransition> {
        let realm = document.relevant_settings_object().realm();
        let ready_promise = StoredPromise::create(vm, realm);
        let update_callback_done_promise = StoredPromise::create(vm, realm);
        let finished_promise = StoredPromise::create(vm, realm);
        finished_promise.mark_as_handled(vm);
        let active_types = ViewTransitionTypeSet::create(vm, document.clone(), active_types);

        allocate(vm, |_| ViewTransition {
            document,
            named_elements: GcRefCell::default(),
            phase: Cell::new(Phase::PendingCapture),
            update_callback,
            ready_promise,
            update_callback_done_promise,
            finished_promise,
            active_types,
            initial_snapshot_containing_block_size: Cell::new(None),
            setup_rules: RefCell::default(),
            dynamic_style_sheet_is_current: Cell::new(true),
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

    // https://drafts.csswg.org/css-view-transitions-2/#dom-viewtransition-types
    pub(crate) fn types(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<ViewTransitionTypeSet>> {
        Ok(self.active_types)
    }

    pub(super) fn active_types(&self) -> Vec<Utf16FlyString> {
        self.active_types.types()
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
        document.set_rendering_suppression_for_view_transitions(vm, true);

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
        this.document.set_rendering_suppression_for_view_transitions(vm, false);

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
        // NB: An element that is not rendered has no box, so painting never reaches it.
        for element in elements_in_paint_order(vm, document).values().iter() {
            // NB: Step 1 is checked once the element is known to have a view transition name.

            // OPTIMIZATION: Continue early if the element is not rendered, so we don't have to ensure the computed
            //               properties are up to date.
            if !element.is_rendered() {
                continue;
            }

            // 2. If element has more than one box fragment, then continue.
            if element.has_more_than_one_box_fragment() {
                continue;
            }

            // 3. Let transitionName be the element’s document-scoped view transition name.
            let transition_name = element.document_scoped_view_transition_name();

            // 4. If transitionName is none, or element is not rendered, then continue.
            let Some(transition_name) = transition_name else {
                continue;
            };

            // 1. If any flat tree ancestor of this element skips its contents, then continue.
            if has_flat_tree_ancestor_that_skips_its_contents(element) {
                continue;
            }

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
        }

        // NB: The image of an element leaves out the captured elements inside it, which the layout learns of here.
        document.update_layout_for_view_transition_capture();

        // 8. For each element in captureElements:
        for element in capture_elements.values().iter() {
            // 1. Let capture be a new captured element struct.
            let mut capture = CapturedElement::default();

            // 3. Let originalRect be snapshot containing block if element is the document element, otherwise, the
            //    element’s border box.
            // NB: originalRect is the natural size of the image captured in step 2.
            let original_rect = if is_document_element(vm, element) {
                snapshot_containing_block_size
            } else {
                element.border_box_size()
            };

            // 2. Set capture’s old image to the result of capturing the image of element.
            capture.old_image = Some(capture_the_image(vm, element, original_rect, None));

            // 4. Set capture’s old width to originalRect’s width.
            // 5. Set capture’s old height to originalRect’s height.
            // 6. Set capture’s old transform to a <transform-function> that would map element’s border box from the
            //    snapshot containing block origin to its current visual position.
            // 7. Set capture’s old writing-mode to the computed value of writing-mode on element.
            // 8. Set capture’s old direction to the computed value of direction on element.
            // 9. Set capture’s old text-orientation to the computed value of text-orientation on element.
            // 10. Set capture’s old mix-blend-mode to the computed value of mix-blend-mode on element.
            // 11. Set capture’s old backdrop-filter to the computed value of backdrop-filter on element.
            // 12. Set capture’s old color-scheme to the computed value of color-scheme on element.
            capture.old = GroupValues::of(vm, element, original_rect);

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
        // NB: An element that is not rendered has no box, so painting never reaches it.
        for element in elements_in_paint_order(vm, document).values().iter() {
            // NB: Step 1 is checked once the element is known to have a view transition name.

            // OPTIMIZATION: Continue early if the element is not rendered, so we don't have to ensure the computed
            //               properties are up to date.
            if !element.is_rendered() {
                continue;
            }

            // 2. Let transitionName be element’s document-scoped view transition name.
            let transition_name = element.document_scoped_view_transition_name();

            // 3. If transitionName is none, or element is not rendered, then continue.
            let Some(transition_name) = transition_name else {
                continue;
            };

            // 1. If any flat tree ancestor of this element skips its contents, then continue.
            if has_flat_tree_ancestor_that_skips_its_contents(element) {
                continue;
            }

            // 4. If element has more than one box fragment, then continue.
            if element.has_more_than_one_box_fragment() {
                continue;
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
        }

        self.publish_class_lists();
        Ok(())
    }

    // https://drafts.csswg.org/css-view-transitions-1/#setup-transition-pseudo-elements
    fn setup_transition_pseudo_elements(&self, vm: &Vm) {
        // To setup transition pseudo-elements for a ViewTransition transition:

        // 1. Let document be transition’s relevant global object’s associated document.
        let document = &self.document;

        // 2. Set document’s show view transition tree to true.
        // NB: The document shows the tree built below for as long as it holds it. The elements of the tree stand for
        //     the pseudo-elements, and transition's transition root pseudo-element is its ::view-transition.
        let mut groups = Vec::new();

        // OPTIMIZATION: Appending a rule to a style sheet makes the style engine go over all of its rules, so the rules
        //               of all captured elements are written at once, as the pseudo-element styles are updated.
        let mut rules = RuleText::default();

        // 3. For each transitionName → capturedElement of transition’s named elements:
        let named_elements = self.named_elements.borrow();
        for (transition_name, captured_element) in named_elements.iter() {
            // NB: The name is an arbitrary identifier, which must be escaped where it goes into CSS text.
            let serialized_transition_name = serialize_an_identifier(&utf16_formatted("{}", &[transition_name]));
            let serialized_keyframes_name = serialize_an_identifier(&utf16_formatted(
                "-ua-view-transition-group-anim-{}",
                &[transition_name],
            ));

            // 1. Let group be a new ::view-transition-group(), with its view transition name set to transitionName.
            // 2. Append group to transition’s transition root pseudo-element.
            // 3. Let imagePair be a new ::view-transition-image-pair(), with its view transition name set to
            //    transitionName.
            // 4. Append imagePair to group.
            // 5. If capturedElement’s old image is not null, then:
            //     1. Let old be a new ::view-transition-old(), with its view transition name set to transitionName,
            //        displaying capturedElement’s old image as its replaced content.
            //     2. Append old to imagePair.
            // 6. If capturedElement’s new element is not null, then:
            //     1. Let new be a new ::view-transition-new(), with its view transition name set to transitionName.
            //     NOTE: The styling of this pseudo is handled in update pseudo-element styles.
            //     2. Append new to imagePair.
            // NB: The elements standing for these are built below, with the tree.
            groups.push(ViewTransitionGroupEntry {
                name: transition_name,
                old_image_natural_size: captured_element
                    .old_image
                    .as_ref()
                    .map(|old_image| (old_image.natural_size.width, old_image.natural_size.height)),
                old_image: captured_element
                    .old_image
                    .as_ref()
                    .and_then(|old_image| old_image.image.clone()),
                has_new: captured_element.new_element.is_some(),
            });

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
                rules.push(&utf16_formatted(
                    "
                    :root::view-transition-new({}) {
                        animation-name: -ua-view-transition-fade-in;
                    }
                    ",
                    &[&serialized_transition_name],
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
                rules.push(&utf16_formatted(
                    "
                    :root::view-transition-old({}) {
                        animation-name: -ua-view-transition-fade-out;
                    }
                    ",
                    &[&serialized_transition_name],
                ));
            }

            // 9. If both of capturedElement’s old image and new element are not null, then:
            if captured_element.old_image.is_some() && captured_element.new_element.is_some() {
                // 1. Let transform be capturedElement’s old transform.
                let transform = &captured_element.old.transform;

                // 2. Let width be capturedElement’s old width.
                let width = captured_element.old.width;

                // 3. Let height be capturedElement’s old height.
                let height = captured_element.old.height;

                // 4. Let backdropFilter be capturedElement’s old backdrop-filter.
                let backdrop_filter = &captured_element.old.backdrop_filter;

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
                rules.push(&utf16_formatted(
                    "
                    @keyframes {} {
                        from {
                            transform: {};
                            width: {}px;
                            height: {}px;
                            backdrop-filter: {};
                        }
                    }
                    ",
                    &[&serialized_keyframes_name, transform, &width, &height, backdrop_filter],
                ));

                // 6. Set capturedElement’s group animation name rule to a new CSSStyleRule representing the following
                //    CSS, and append it to document’s dynamic view transition style sheet:
                //     :root::view-transition-group(transitionName) {
                //       animation-name: -ua-view-transition-group-anim-transitionName;
                //     }
                // NOTE: The above code example contains variables to be replaced.
                rules.push(&utf16_formatted(
                    "
                    :root::view-transition-group({}) {
                        animation-name: {};
                    }
                    ",
                    &[&serialized_transition_name, &serialized_keyframes_name],
                ));

                // 7. Set capturedElement’s image pair isolation rule to a new CSSStyleRule representing the following CSS,
                //    and append it to document’s dynamic view transition style sheet:
                //     :root::view-transition-image-pair(transitionName) {
                //       isolation: isolate;
                //     }
                // NOTE: The above code example contains variables to be replaced.
                rules.push(&utf16_formatted(
                    "
                    :root::view-transition-image-pair({}) {
                        isolation: isolate;
                    }
                    ",
                    &[&serialized_transition_name],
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
                rules.push(&utf16_formatted(
                    "
                    :root::view-transition-old({}) {
                        animation-name: -ua-view-transition-fade-out, -ua-mix-blend-mode-plus-lighter;
                    }
                    :root::view-transition-new({}) {
                        animation-name: -ua-view-transition-fade-in, -ua-mix-blend-mode-plus-lighter;
                    }
                    ",
                    &[&serialized_transition_name, &serialized_transition_name],
                ));
            }
        }

        set_up_view_transition_tree(on_main_thread(vm), document.cell(), &groups);

        self.setup_rules.replace(rules.finish());
        self.dynamic_style_sheet_is_current.set(false);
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

            // 6. Let fulfillSteps be to following steps: [...]
            // 7. Let rejectSteps be the following steps given reason: [...]
            // 8. React to callbackPromise with fulfillSteps and rejectSteps.
            callback_promise.react(vm, UpdateCallbackSettled { transition: *this });

            // 9. To skip a transition after a timeout, the user agent may perform the following steps in parallel:
            //    1. Wait for an implementation-defined duration.
            // INTEROP: Other engines wait for four seconds.
            const UPDATE_CALLBACK_TIMEOUT_IN_MILLISECONDS: u64 = 4000;
            let settings = relevant_settings_object(realm.global_object());
            CppWindowOrWorkerGlobalScope(settings).run_steps_after_a_timeout(
                vm,
                UPDATE_CALLBACK_TIMEOUT_IN_MILLISECONDS,
                UpdateCallbackTimedOut { transition: *this },
            );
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
        document.set_rendering_suppression_for_view_transitions(vm, false);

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
                        .reject_with_exception(vm, Exception::dom(name, message));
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
                .upon_fulfillment(vm, UpdateCallbackOfSkippedTransitionFinished);
            this.finished_promise.resolve(vm, reaction);
        });
    }

    // https://drafts.csswg.org/css-view-transitions-1/#handle-transition-frame
    pub(super) fn handle_transition_frame(this: &Ref<Self>, vm: &Vm) {
        // To handle transition frame given a ViewTransition transition:

        // 1. Let document be transition’s relevant global object’s associated document.
        let document = &this.document;

        // 2. Let hasActiveAnimations be a boolean, initially false.
        // 3. For each element of transition’s transition root pseudo-element’s inclusive descendants:
        //    - For each animation whose timeline is a document timeline associated with document, and contains at least
        //      one associated effect whose effect target is element, set hasActiveAnimations to true if any of the
        //      following conditions are true:
        //      - animation’s play state is paused or running.
        //      - document’s pending animation event queue has any events associated with animation.
        let has_active_animations = view_transition_tree_has_active_animations(on_main_thread(vm), document.cell());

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

        let mut new_images = Vec::new();

        // 1. For each transitionName → capturedElement of transition’s named elements:
        for (transition_name, captured_element) in self.named_elements.borrow_mut(vm).iter_mut() {
            // 1. Let width, height, transform, writingMode, direction, textOrientation, mixBlendMode, backdropFilter and
            //    colorScheme be null.
            let values = match &captured_element.new_element {
                // 2. If capturedElement’s new element is null, then:
                //    1. Set width to capturedElement’s old width.
                //    2. Set height to capturedElement’s old height.
                //    3. Set transform to capturedElement’s old transform.
                //    4. Set writingMode to capturedElement’s old writing-mode.
                //    5. Set direction to capturedElement’s old direction.
                //    6. Set textOrientation to capturedElement’s old text-orientation.
                //    7. Set mixBlendMode to capturedElement’s old mix-blend-mode.
                //    8. Set backdropFilter to capturedElement’s old backdrop-filter.
                //    9. Set colorScheme to capturedElement’s old color-scheme.
                None => captured_element.old.clone(),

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
                    if has_flat_tree_ancestor_that_skips_its_contents(new_element) {
                        return Err(Failure);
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
                    // 4. Set height to the current height of newRect.
                    // 5. Set transform to a transform that would map newRect from the snapshot containing block origin
                    //    to its current visual position.
                    // 6. Set writingMode to the computed value of writing-mode on capturedElement’s new element.
                    // 7. Set direction to the computed value of direction on capturedElement’s new element.
                    // 8. Set textOrientation to the computed value of text-orientation on capturedElement’s new element.
                    // 9. Set mixBlendMode to the computed value of mix-blend-mode on capturedElement’s new element.
                    // 10. Set backdropFilter to the computed value of backdrop-filter on capturedElement’s new element.
                    // 11. Set colorScheme to the computed value of color-scheme on capturedElement’s new element.
                    GroupValues::of(vm, new_element, new_rect)
                }
            };

            // 4. If capturedElement’s group styles rule is null, then set capturedElement’s group styles rule to a new
            //    CSSStyleRule representing the following CSS, and append it to transition’s relevant global object’s
            //    associated document’s dynamic view transition style sheet.
            //    Otherwise, update capturedElement’s group styles rule to match the following CSS:
            // NB: write_the_dynamic_style_sheet() has the CSS.
            let natural_size = Size {
                width: values.width,
                height: values.height,
            };
            if captured_element.group_styles.as_ref() != Some(&values) {
                captured_element.group_styles = Some(values);
                self.dynamic_style_sheet_is_current.set(false);
            }

            // 5. If capturedElement’s new element is not null, then:
            if let Some(new_element) = &captured_element.new_element {
                // 1. Let new be the ::view-transition-new() with the view transition name transitionName.
                // 2. Set new’s replaced element content to the result of capturing the image of capturedElement’s new
                //    element.
                // NB: The image is set once every captured element has been read, as setting it has the layout read
                //     here lay out again.
                let captured_image =
                    capture_the_image(vm, new_element, natural_size, captured_element.new_image.take());
                captured_element.new_image = captured_image.image.clone();
                new_images.push((transition_name.clone(), captured_image));
            }
        }

        let new_images = new_images
            .into_iter()
            .map(|(name, CapturedImage { natural_size, image })| ViewTransitionNewImage {
                name,
                natural_size: (natural_size.width, natural_size.height),
                image,
            })
            .collect();
        set_view_transition_new_images(on_main_thread(vm), self.document.cell(), new_images);

        if !self.dynamic_style_sheet_is_current.replace(true) {
            self.write_the_dynamic_style_sheet(vm);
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

        let mut has_style_definitions = false;

        // 3. For each capturedElement of transition’s named elements' values:
        for captured_element in this.named_elements.borrow().values() {
            // 1. If capturedElement’s new element is not null, then set capturedElement’s new element’s captured in a
            //    view transition to false.
            if let Some(new_element) = &captured_element.new_element {
                new_element.set_captured_in_a_view_transition(false);
            }

            // 2. For each style of capturedElement’s style definitions:
            //     1. If style is not null, and style is in document’s dynamic view transition style sheet, then remove
            //        style from document’s dynamic view transition style sheet.
            // NB: The style sheet holds nothing but the style definitions of this transition.
            has_style_definitions |= captured_element.group_styles.is_some();
        }
        if has_style_definitions {
            replace_view_transition_sheet_rules(on_main_thread(vm), document.cell(), &Utf16String::default());
        }

        // NB: With no captured element, the classes of a named view transition pseudo-element selector match nothing.
        document.set_view_transition_captured_classes(&[]);

        // 4. Set document’s show view transition tree to false.
        // NB: The document shows the tree for as long as it holds it.
        clear_view_transition_tree(on_main_thread(vm), document.cell());

        // 5. Set document’s active view transition to null.
        document.set_active_view_transition(vm, None);

        // OPTIMIZATION: Script may hold on to the transition, which has no more use for the images it captured.
        this.named_elements.borrow_mut(vm).clear();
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

    /// Replaces the rules of the dynamic view transition style sheet with the style definitions of all captured elements.
    fn write_the_dynamic_style_sheet(&self, vm: &Vm) {
        let mut rules = RuleText::default();
        rules.push(&self.setup_rules.borrow());

        for (transition_name, captured_element) in self.named_elements.borrow().iter() {
            let Some(values) = &captured_element.group_styles else {
                continue;
            };
            // NB: The name is an arbitrary identifier, which must be escaped where it goes into CSS text.
            let serialized_transition_name = serialize_an_identifier(&utf16_formatted("{}", &[transition_name]));

            // https://drafts.csswg.org/css-view-transitions-1/#update-pseudo-element-styles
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
            rules.push(&utf16_formatted(
                "
                :root::view-transition-group({}) {
                    width: {}px;
                    height: {}px;
                    transform: {};
                    writing-mode: {};
                    direction: {};
                    text-orientation: {};
                    mix-blend-mode: {};
                    backdrop-filter: {};
                    color-scheme: {};
                }
                ",
                &[
                    &serialized_transition_name,
                    &values.width,
                    &values.height,
                    &values.transform,
                    &values.writing_mode,
                    &values.direction,
                    &values.text_orientation,
                    &values.mix_blend_mode,
                    &values.backdrop_filter,
                    &values.color_scheme,
                ],
            ));
        }

        replace_view_transition_sheet_rules(on_main_thread(vm), self.document.cell(), &rules.finish());
    }
}

fn tree_link(vm: &Vm, node: DomNode, link: TreeLink) -> Option<DomNode> {
    dom_bindings::tree_link(on_main_thread(vm), node.cell(), link).map(node_of)
}

/// https://dom.spec.whatwg.org/#document-element
fn is_document_element(vm: &Vm, element: &CppElement) -> bool {
    tree_link(vm, node_of(element.cell()), TreeLink::Parent)
        .is_some_and(|parent| parent.as_ptr() == element.document().as_ptr())
}

/// The elements of `document` that have a box, in paint order.
fn elements_in_paint_order<'vm>(vm: &'vm Vm, document: &CppDocument) -> MarkedVec<'vm, CppElement> {
    let elements = MarkedVec::new(vm);
    view_transition_tree::elements_in_paint_order(on_main_thread(vm), document.cell(), |element| {
        if let Some(element) = node_of(element).downcast::<node_classes::Element>() {
            elements.push(element.into());
        }
    });
    elements
}

/// Whether a flat tree ancestor of `element` skips its contents.
fn has_flat_tree_ancestor_that_skips_its_contents(element: &CppElement) -> bool {
    let mut ancestor = element.flat_tree_parent_element();
    while let Some(element) = ancestor {
        if element.skips_its_contents() {
            return true;
        }
        ancestor = element.flat_tree_parent_element();
    }
    false
}

/// When the update callback took too long, https://drafts.csswg.org/css-view-transitions-1/#call-the-update-callback
#[derive(Clone, Copy, Trace)]
struct UpdateCallbackTimedOut {
    transition: Ref<ViewTransition>,
}

impl WaitingSteps for UpdateCallbackTimedOut {
    fn run(self, vm: &Vm) {
        let Self { transition } = self;
        // 2. Queue a global task on the DOM manipulation task source, given transition’s relevant global
        //    object, to perform the following steps:
        queue_a_global_task(
            vm,
            transition.relevant_realm().global_object(),
            TaskSource::DOMManipulation,
            transition,
            |vm, transition| {
                // 1. If transition’s phase is "done", then return.
                // NOTE: This happens if transition was skipped before this point.
                // AD-HOC: A transition whose update callback is done in time goes on.
                if transition.phase() != Phase::UpdateCallbackCalled {
                    return;
                }

                // 2. Skip transition with a "TimeoutError" DOMException.
                ViewTransition::skip_the_view_transition(
                    &transition,
                    vm,
                    SkipReason::DOMException("TimeoutError", "The update callback took too long"),
                );
            },
        );
    }
}

/// When callbackPromise settles, https://drafts.csswg.org/css-view-transitions-1/#call-the-update-callback
#[derive(Clone, Copy, Trace)]
struct UpdateCallbackSettled {
    transition: Ref<ViewTransition>,
}

impl PromiseSteps for UpdateCallbackSettled {
    // 6. Let fulfillSteps be to following steps:
    fn fulfilled<'p>(self, cx: &BrandedCallContext<'p>, _: Value<'p>) -> WebIdlResult<Value<'p>> {
        let Self { transition } = self;
        let vm = cx.vm();
        with_temporary_execution_context(transition.relevant_realm(), || {
            // 1. Resolve transition’s update callback done promise with undefined.
            transition.update_callback_done_promise.resolve(vm, ());

            // 2. Activate transition.
            ViewTransition::activate_view_transition(&transition, vm);
        });
        Ok(Value::UNDEFINED)
    }

    // 7. Let rejectSteps be the following steps given reason:
    fn rejected<'p>(self, cx: &BrandedCallContext<'p>, reason: Value<'p>) -> WebIdlResult<Value<'p>> {
        let Self { transition } = self;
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
            ViewTransition::skip_the_view_transition(&transition, vm, SkipReason::RejectedWith(reason));
        });
        Ok(Value::UNDEFINED)
    }
}

/// When the update callback done promise of a skipped transition settles,
/// https://drafts.csswg.org/css-view-transitions-1/#skip-the-view-transition
#[derive(Clone, Copy, Trace)]
struct UpdateCallbackOfSkippedTransitionFinished;

impl PromiseSteps for UpdateCallbackOfSkippedTransitionFinished {
    fn fulfilled<'p>(self, _: &BrandedCallContext<'p>, _: Value<'p>) -> WebIdlResult<Value<'p>> {
        Ok(Value::UNDEFINED)
    }
}
