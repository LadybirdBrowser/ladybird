/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Popovers, https://html.spec.whatwg.org/multipage/popover.html
//!
//! The popover visibility state and the popover showing or hiding flag of an HTML element are in its prefix, where the
//! style engine reads the former. The rest of the state of a popover, from the first time it is shown, and the showing
//! auto and hint popover lists of a document are in their rarer extras, see dom/rare_extras.rs. C++ keeps the top layer,
//! the focusing steps, the close watchers and the toggle events, which the algorithms here reach through hooks.

use core::cell::Cell;
use core::cell::OnceCell;
use std::collections::HashMap;

use ak::Utf16StringUnits;
use libgc_api::Trace;

use crate::dom::attributes::remove_an_attribute_by_name;
use crate::dom::attributes::set_an_attribute_value;
use crate::dom::hooks;
use crate::dom::hooks::CloseWatcherKind;
use crate::dom::hooks::CloseWatcherStep;
use crate::dom::hooks::PopoverStep;
use crate::dom::hooks::ToggleTaskTracker;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeMember;
use crate::dom::node_core::NodePointer;
use crate::dom::node_ref::NodeRef;
use crate::dom::prefix::POPOVER_VISIBILITY_STATE_HIDDEN;
use crate::dom::prefix::POPOVER_VISIBILITY_STATE_SHOWING;
use crate::dom::queries::flat_tree_ancestor_html_element;
use crate::dom::queries::is_shadow_including_inclusive_descendant_of;
use crate::dom::rare_extras::ensure_rare_extras;
use crate::dom::rare_extras::rare_extras;
use crate::dom::slots::NodeListField;
use crate::dom::strings::BorrowedString;
use crate::dom::trace::WrappableMember;
use crate::html::button::popover_target_element;
use crate::html::details;
use crate::html::presentational_hints::attribute;
use crate::html::presentational_hints::equals_ignoring_case;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The popover attribute, a short string, which is its own interned string.
const POPOVER: usize = ak::utf16_short_string_raw("popover").expect("popover is a short string");

/// A state of the popover attribute other than the No Popover state.
/// https://html.spec.whatwg.org/multipage/popover.html#attr-popover
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PopoverAttributeState {
    Auto,
    Manual,
    Hint,
}

impl PopoverAttributeState {
    /// The keyword of the state, which the popover IDL attribute reflects.
    pub fn keyword(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Manual => "manual",
            Self::Hint => "hint",
        }
    }
}

/// The state that a value of the popover attribute is in, or none for the No Popover state, which a missing attribute
/// is in.
fn popover_value_to_state(value: Option<Utf16StringUnits<'_>>) -> Option<PopoverAttributeState> {
    let value = value?;
    if equals_ignoring_case(value, "") || equals_ignoring_case(value, "auto") {
        return Some(PopoverAttributeState::Auto);
    }
    if equals_ignoring_case(value, "hint") {
        return Some(PopoverAttributeState::Hint);
    }
    Some(PopoverAttributeState::Manual)
}

/// The state of the popover attribute of `element`, or none for the No Popover state.
pub fn popover_attribute_state(main_thread: &MainThread<'_>, element: NodeRef) -> Option<PopoverAttributeState> {
    let element = element.read(main_thread).as_element()?;
    popover_value_to_state(attribute(element, "popover").map(|value| value.units()))
}

/// What a popover was opened as.
/// https://html.spec.whatwg.org/multipage/popover.html#opened-in-popover-mode
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OpenedInPopoverMode {
    Auto,
    Hint,
}

/// The state of an HTML element that was shown as a popover, which its rarer extras keep from then on.
struct PopoverExtras {
    /// https://html.spec.whatwg.org/multipage/popover.html#popover-trigger
    trigger: NodeMember,
    /// https://html.spec.whatwg.org/multipage/popover.html#popover-close-watcher
    close_watcher: WrappableMember,
    /// https://html.spec.whatwg.org/multipage/interactive-elements.html#previously-focused-element
    previously_focused_element: NodeMember,
    /// The task of the popover toggle task tracker, as the id of the task in its task queue, or 0 where the tracker is
    /// null.
    /// https://html.spec.whatwg.org/multipage/popover.html#the-popover-attribute:toggle-task-tracker
    toggle_task_id: Cell<u64>,
    /// Whether the old state of the popover toggle task tracker is "open", rather than "closed".
    toggle_old_state_is_open: Cell<bool>,
    /// https://html.spec.whatwg.org/multipage/popover.html#opened-in-popover-mode
    opened_in_popover_mode: Cell<Option<OpenedInPopoverMode>>,
}

/// The field of the rarer extras of an HTML element that holds its PopoverExtras, from the first time it is shown as a
/// popover.
#[derive(Default)]
pub(crate) struct PopoverField(OnceCell<Box<PopoverExtras>>);

// SAFETY: Visits the nodes and the close watcher in place, in memory that the node owns, which only the popover
//         algorithms write while it lives, never a finalizer or sweep callback.
unsafe impl Trace for PopoverField {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        let Some(extras) = self.0.get() else {
            return;
        };
        // SAFETY: See above.
        unsafe {
            visitor.visit_owned_slots(&extras.trigger);
            visitor.visit_owned_slots(&extras.close_watcher);
            visitor.visit_owned_slots(&extras.previously_focused_element);
        }
    }
}

/// The PopoverExtras of `element`, if it was ever shown as a popover.
fn popover_extras<'a>(element: NodeRef) -> Option<&'a PopoverExtras> {
    rare_extras(element)?.rarer()?.popover.0.get().map(|extras| &**extras)
}

/// The PopoverExtras of `element`, which are allocated if it was never shown as a popover.
fn ensure_popover_extras<'a>(main_thread: &mut MainThread<'_>, element: NodeRef) -> &'a PopoverExtras {
    ensure_rare_extras(main_thread, element)
        .ensure_rarer()
        .popover
        .0
        .get_or_init(|| {
            Box::new(PopoverExtras {
                // Every HTML element has a popover trigger, which is an HTML element or null, initially set to null.
                trigger: NodeMember::null(),
                // Every HTML element has a popover close watcher, which is a close watcher or null, initially null.
                close_watcher: WrappableMember::null(),
                previously_focused_element: NodeMember::null(),
                // Every HTML element has a popover toggle task tracker, which is a toggle task tracker or null,
                // initially null.
                toggle_task_id: Cell::new(0),
                toggle_old_state_is_open: Cell::new(false),
                // Every HTML element has an opened in popover mode, which is either null or a string, initially null.
                opened_in_popover_mode: Cell::new(None),
            })
        })
}

/// The opened in popover mode of `element`.
fn opened_in_popover_mode(element: NodeRef) -> Option<OpenedInPopoverMode> {
    popover_extras(element)?.opened_in_popover_mode.get()
}

/// The showing popover lists of a document, which its rarer extras keep from the first time a popover of the document
/// is shown.
struct PopoverLists {
    /// https://html.spec.whatwg.org/multipage/popover.html#showing-auto-popover-list
    showing_auto_popover_list: NodeListField,
    /// https://html.spec.whatwg.org/multipage/popover.html#showing-hint-popover-list
    showing_hint_popover_list: NodeListField,
    /// https://html.spec.whatwg.org/multipage/popover.html#popover-pointerdown-target
    popover_pointerdown_target: NodeMember,
}

impl Drop for PopoverLists {
    fn drop(&mut self) {
        self.showing_auto_popover_list.free();
        self.showing_hint_popover_list.free();
    }
}

/// The field of the rarer extras of a document that holds its PopoverLists.
#[derive(Default)]
pub(crate) struct PopoverListsField(OnceCell<Box<PopoverLists>>);

// SAFETY: Visits the elements of the lists in place, in memory that the document owns, which only the popover
//         algorithms grow, write and free while it lives, never a finalizer or sweep callback.
unsafe impl Trace for PopoverListsField {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        let Some(lists) = self.0.get() else {
            return;
        };
        lists.showing_auto_popover_list.trace(visitor);
        lists.showing_hint_popover_list.trace(visitor);
        // SAFETY: See above.
        unsafe { visitor.visit_owned_slots(&lists.popover_pointerdown_target) };
    }
}

/// The PopoverLists of `document`, if a popover of it was ever shown.
fn popover_lists<'a>(document: NodeRef) -> Option<&'a PopoverLists> {
    rare_extras(document)?
        .rarer()?
        .popover_lists
        .0
        .get()
        .map(|lists| &**lists)
}

/// The PopoverLists of `document`, which are allocated if no popover of it was ever shown.
fn ensure_popover_lists<'a>(main_thread: &mut MainThread<'_>, document: NodeRef) -> &'a PopoverLists {
    ensure_rare_extras(main_thread, document)
        .ensure_rarer()
        .popover_lists
        .0
        .get_or_init(|| {
            Box::new(PopoverLists {
                showing_auto_popover_list: NodeListField::new(),
                showing_hint_popover_list: NodeListField::new(),
                popover_pointerdown_target: NodeMember::null(),
            })
        })
}

/// One of the showing popover lists of a document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PopoverList {
    /// https://html.spec.whatwg.org/multipage/popover.html#showing-auto-popover-list
    Auto,
    /// https://html.spec.whatwg.org/multipage/popover.html#showing-hint-popover-list
    Hint,
}

impl PopoverLists {
    fn list(&self, list: PopoverList) -> &NodeListField {
        match list {
            PopoverList::Auto => &self.showing_auto_popover_list,
            PopoverList::Hint => &self.showing_hint_popover_list,
        }
    }
}

/// The popovers of the showing popover list `list` of `document`, in order, for as long as nothing changes the list.
fn popovers_of(document: NodeRef, list: PopoverList) -> impl DoubleEndedIterator<Item = NodeRef> {
    let list = popover_lists(document).map(|lists| lists.list(list));
    (0..list.map_or(0, NodeListField::len)).map(move |index| list.expect("a list holds the index").get(index))
}

/// The last popover of the showing popover list `list` of `document`, if it has any.
fn last_popover_of(document: NodeRef, list: PopoverList) -> Option<NodeRef> {
    let list = popover_lists(document)?.list(list);
    (!list.is_empty()).then(|| list.get(list.len() - 1))
}

/// Whether the showing popover list `list` of `document` contains `element`.
fn popover_list_contains(document: NodeRef, list: PopoverList, element: NodeRef) -> bool {
    popover_lists(document).is_some_and(|lists| lists.list(list).contains(element))
}

/// Whether the popover visibility state of `element`, an HTML element, is showing.
/// https://html.spec.whatwg.org/multipage/popover.html#popover-visibility-state
pub(crate) fn is_showing(element: NodeRef) -> bool {
    element
        .html_element_prefix()
        .is_some_and(|prefix| prefix.popover_visibility_state.get() == POPOVER_VISIBILITY_STATE_SHOWING)
}

/// Sets the popover visibility state of `element` to showing, where `showing` says so, and to hidden otherwise.
fn set_popover_visibility_state(main_thread: &mut MainThread<'_>, element: NodeRef, showing: bool) {
    let state = if showing {
        POPOVER_VISIBILITY_STATE_SHOWING
    } else {
        POPOVER_VISIBILITY_STATE_HIDDEN
    };
    let prefix = element.html_element_prefix().expect("a popover is an HTML element");
    if prefix.popover_visibility_state.get() == state {
        return;
    }
    prefix.popover_visibility_state.set(state);
    // NB: :popover-open is a fact about the element, which the style engine is told.
    let step = if showing {
        PopoverStep::VisibilityStateChangedToShowing
    } else {
        PopoverStep::VisibilityStateChangedToHidden
    };
    hooks::popover_step(main_thread, element, step, None);
}

/// The popover showing or hiding flag of `element`.
/// https://html.spec.whatwg.org/multipage/popover.html#popover-showing-or-hiding
fn popover_showing_or_hiding(element: NodeRef) -> &'static Cell<bool> {
    let prefix = element.html_element_prefix().expect("a popover is an HTML element");
    // SAFETY: The element lives for as long as the popover algorithms hold it.
    unsafe { &*core::ptr::from_ref(&prefix.popover_showing_or_hiding) }
}

/// Whether the algorithms throw an exception, rather than return, where the element is no valid popover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ThrowExceptions {
    No,
    Yes,
}

/// Whether the validity of a popover ignores whether it is connected, its popover attribute and its node document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IgnoreDomState {
    No,
    Yes,
}

/// Whether a popover is expected to be showing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExpectedToBeShowing {
    No,
    Yes,
}

/// Whether hiding a popover focuses the element that was focused before it was shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FocusPreviousElement {
    No,
    Yes,
}

/// Whether hiding a popover fires events.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FireEvents {
    No,
    Yes,
}

/// An exception that the popover algorithms throw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PopoverException {
    /// A "NotSupportedError" DOMException, as the element is no popover.
    NotSupported,
    /// An "InvalidStateError" DOMException, as the element is not in a valid state to show a popover.
    InvalidState,
}

/// The result of a popover algorithm that runs with throwExceptions false, which throws no exception.
fn not_thrown<T>(result: Result<T, PopoverException>) -> T {
    result.unwrap_or_else(|_| unreachable!("the popover algorithms only throw when they are asked to"))
}

/// https://html.spec.whatwg.org/multipage/popover.html#check-popover-validity
/// https://whatpr.org/html/9457/popover.html#check-popover-validity
fn check_popover_validity(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    expected_to_be_showing: ExpectedToBeShowing,
    throw_exceptions: ThrowExceptions,
    expected_document: Option<NodeRef>,
    ignore_dom_state: IgnoreDomState,
) -> Result<bool, PopoverException> {
    // 1. If ignoreDomState is false and element's popover attribute is in the No Popover state, then:
    if ignore_dom_state == IgnoreDomState::No && popover_attribute_state(main_thread, element).is_none() {
        // 1. If throwExceptions is true, then throw a "NotSupportedError" DOMException.
        if throw_exceptions == ThrowExceptions::Yes {
            return Err(PopoverException::NotSupported);
        }
        // 2. Return false.
        return Ok(false);
    }

    // 2. If any of the following are true:
    //    - expectedToBeShowing is true and element's popover visibility state is not showing; or
    //    - expectedToBeShowing is false and element's popover visibility state is not hidden,
    //    then return false.
    if (expected_to_be_showing == ExpectedToBeShowing::Yes) != is_showing(element) {
        return Ok(false);
    }

    // 3. If any of the following are true:
    //    - ignoreDomState is false and element is not connected;
    //    - element's node document is not fully active;
    //    - ignoreDomState is false and expectedDocument is not null and element's node document is not
    //      expectedDocument;
    //    - element is a dialog element and its is modal flag is set to true; or
    //    - FIXME: element's fullscreen flag is set,
    //    then:
    //    1. If throwExceptions is true, then throw an "InvalidStateError" DOMException.
    //    2. Return false.
    let document = element.document();
    if (ignore_dom_state == IgnoreDomState::No && !element.is_connected())
        || !hooks::is_fully_active(main_thread, document)
        || (ignore_dom_state == IgnoreDomState::No && expected_document.is_some_and(|expected| expected != document))
        || (element.class_id() == NodeClassId::HTMLDialogElement
            && hooks::popover_step(main_thread, element, PopoverStep::DialogIsModal, None).is_some())
    {
        if throw_exceptions == ThrowExceptions::Yes {
            return Err(PopoverException::InvalidState);
        }
        return Ok(false);
    }

    // 4. Return true.
    Ok(true)
}

/// Runs `steps` unless `nested` is true, to clean up after showing or hiding `element`.
fn clear_popover_showing_or_hiding(element: NodeRef, nested: bool) {
    // If nestedShow is false, then set element's popover showing or hiding to false.
    if !nested {
        popover_showing_or_hiding(element).set(false);
    }
}

/// The list a popover is appended to as it is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StackToAppendTo {
    Auto,
    Hint,
}

/// https://html.spec.whatwg.org/multipage/popover.html#show-popover
/// https://whatpr.org/html/9457/popover.html#show-popover
pub(crate) fn show_popover(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    throw_exceptions: ThrowExceptions,
    source: Option<NodeRef>,
) -> Result<(), PopoverException> {
    // 1. If the result of running check popover validity given element, false, throwExceptions, null and false is
    //    false, then return.
    if !check_popover_validity(
        main_thread,
        element,
        ExpectedToBeShowing::No,
        throw_exceptions,
        None,
        IgnoreDomState::No,
    )? {
        return Ok(());
    }

    let extras = ensure_popover_extras(main_thread, element);

    // 2. Let document be element's node document.
    let document = element.document();

    // 3. Assert: element's popover trigger is null.
    assert!(extras.trigger.get().is_none());

    // 4. Assert: element is not in document's top layer.
    assert!(hooks::popover_step(main_thread, element, PopoverStep::IsInTopLayer, None).is_none());

    // 5. Let nestedShow be element's popover showing or hiding.
    let nested_show = popover_showing_or_hiding(element).get();

    // 6. Let fireEvents be the boolean negation of nestedShow.
    let fire_events = if nested_show { FireEvents::No } else { FireEvents::Yes };

    // 7. Set element's popover showing or hiding to true.
    popover_showing_or_hiding(element).set(true);

    // 8. Let cleanupShowingFlag be the following steps:
    //    1. If nestedShow is false, then set element's popover showing or hiding to false.
    let cleanup_showing_flag = || clear_popover_showing_or_hiding(element, nested_show);

    // 9. If the result of firing an event named beforetoggle, using ToggleEvent, with the cancelable attribute
    //    initialized to true, the oldState attribute initialized to "closed", the newState attribute initialized to
    //    "open" at element, and the source attribute initialized to source at element is false, then run
    //    cleanupShowingFlag and return.
    if !hooks::fire_beforetoggle_event(main_thread, element, true, false, source) {
        cleanup_showing_flag();
        return Ok(());
    }

    // 10. If the result of running check popover validity given element, false, throwExceptions, document, and false is
    //     false, then run cleanupShowingFlag and return.
    if !check_popover_validity(
        main_thread,
        element,
        ExpectedToBeShowing::No,
        throw_exceptions,
        Some(document),
        IgnoreDomState::No,
    )? {
        cleanup_showing_flag();
        return Ok(());
    }

    // 11. Let shouldRestoreFocus be false.
    let mut should_restore_focus = FocusPreviousElement::No;

    // 12. Let originalType be the current state of element's popover attribute.
    let original_type = popover_attribute_state(main_thread, element);

    // 13. Let stackToAppendTo be null.
    let mut stack_to_append_to = None;

    // NB: Steps 14 and 15 are implemented inside step 17 instead, see note below.

    // 16. If originalType is the Auto state, then:
    if original_type == Some(PopoverAttributeState::Auto) {
        // 1. Run close entire popover list given document's showing hint popover list, shouldRestoreFocus, and
        //    fireEvents.
        close_entire_popover_list(
            main_thread,
            document,
            PopoverList::Hint,
            should_restore_focus,
            fire_events,
        );

        // 2. Let ancestor be the result of running the topmost popover ancestor algorithm given element, document's
        //    showing auto popover list, source, and true.
        let ancestor = topmost_popover_ancestor(main_thread, element, PopoverList::Auto, source, IsPopover::Yes);

        // 3. If ancestor is null, then set ancestor to document.
        let ancestor = ancestor.map_or(HideUntil::Document(document), HideUntil::Element);

        // 4. Run hide all popovers until given ancestor, shouldRestoreFocus, and fireEvents.
        hide_all_popovers_until(main_thread, ancestor, should_restore_focus, fire_events);

        // 5. Set stackToAppendTo to "auto".
        stack_to_append_to = Some(StackToAppendTo::Auto);
    }

    // 17. If originalType is the hint state, then:
    if original_type == Some(PopoverAttributeState::Hint) {
        // AD-HOC: Steps 14 and 15 have been moved here to avoid hitting the `popover != manual` assertion in the
        //         topmost popover ancestor algorithm.
        //         Spec issue: https://github.com/whatwg/html/issues/10988.
        // 14. Let autoAncestor be the result of running the topmost popover ancestor algorithm given element,
        //     document's showing auto popover list, invoker, and true.
        let auto_ancestor = topmost_popover_ancestor(main_thread, element, PopoverList::Auto, source, IsPopover::Yes);

        // 15. Let hintAncestor be the result of running the topmost popover ancestor algorithm given element,
        //     document's showing hint popover list, invoker, and true.
        let hint_ancestor = topmost_popover_ancestor(main_thread, element, PopoverList::Hint, source, IsPopover::Yes);

        // 1. If hintAncestor is not null, then:
        if let Some(hint_ancestor) = hint_ancestor {
            // 1. Run hide all popovers until given hintAncestor, shouldRestoreFocus, and fireEvents.
            hide_all_popovers_until(
                main_thread,
                HideUntil::Element(hint_ancestor),
                should_restore_focus,
                fire_events,
            );

            // 2. Set stackToAppendTo to "hint".
            stack_to_append_to = Some(StackToAppendTo::Hint);
        }
        // 2. Otherwise:
        else {
            // 1. Run close entire popover list given document's showing hint popover list, shouldRestoreFocus, and
            //    fireEvents.
            close_entire_popover_list(
                main_thread,
                document,
                PopoverList::Hint,
                should_restore_focus,
                fire_events,
            );

            // 2. If autoAncestor is not null, then:
            if let Some(auto_ancestor) = auto_ancestor {
                // 1. Run hide all popovers until given autoAncestor, shouldRestoreFocus, and fireEvents.
                hide_all_popovers_until(
                    main_thread,
                    HideUntil::Element(auto_ancestor),
                    should_restore_focus,
                    fire_events,
                );

                // 2. Set stackToAppendTo to "auto".
                stack_to_append_to = Some(StackToAppendTo::Auto);
            }
            // 3. Otherwise, set stackToAppendTo to "hint".
            else {
                stack_to_append_to = Some(StackToAppendTo::Hint);
            }
        }
    }

    // 18. If originalType is auto or hint, then:
    if matches!(
        original_type,
        Some(PopoverAttributeState::Auto | PopoverAttributeState::Hint)
    ) {
        // 1. Assert: stackToAppendTo is not null.
        let stack_to_append_to = stack_to_append_to.expect("an auto or hint popover has a stack to append to");

        // 2. If originalType is not equal to the value of element's popover attribute, then:
        if original_type != popover_attribute_state(main_thread, element) {
            // 1. If throwExceptions is true, then throw an "InvalidStateError" DOMException.
            if throw_exceptions == ThrowExceptions::Yes {
                return Err(PopoverException::InvalidState);
            }

            // 2. Return.
            return Ok(());
        }

        // 3. If the result of running check popover validity given element, false, throwExceptions, document, and
        //    false is false, then run cleanupShowingFlag and return.
        if !check_popover_validity(
            main_thread,
            element,
            ExpectedToBeShowing::No,
            throw_exceptions,
            Some(document),
            IgnoreDomState::No,
        )? {
            cleanup_showing_flag();
            return Ok(());
        }

        // 4. If the result of running topmost auto or hint popover on document is null, then set shouldRestoreFocus to
        //    true.
        if topmost_auto_or_hint_popover(document).is_none() {
            should_restore_focus = FocusPreviousElement::Yes;
        }

        let lists = ensure_popover_lists(main_thread, document);
        match stack_to_append_to {
            // 5. If stackToAppendTo is "auto":
            StackToAppendTo::Auto => {
                // 1. Assert: document's showing auto popover list does not contain element.
                assert!(!lists.showing_auto_popover_list.contains(element));

                // AD-HOC: Append element to the document's showing auto popover list.
                //         Spec issue: https://github.com/whatwg/html/issues/11007
                lists.showing_auto_popover_list.push(element);

                // 2. Set element's opened in popover mode to "auto".
                extras.opened_in_popover_mode.set(Some(OpenedInPopoverMode::Auto));
            }
            // Otherwise:
            StackToAppendTo::Hint => {
                // 1. Assert: stackToAppendTo is "hint".
                // 2. Assert: document's showing hint popover list does not contain element.
                assert!(!lists.showing_hint_popover_list.contains(element));

                // AD-HOC: Append element to the document's showing hint popover list.
                //         Spec issue: https://github.com/whatwg/html/issues/11007
                lists.showing_hint_popover_list.push(element);

                // 3. Set element's opened in popover mode to "hint".
                extras.opened_in_popover_mode.set(Some(OpenedInPopoverMode::Hint));
            }
        }

        // 6. Set element's popover close watcher to the result of establishing a close watcher given element's relevant
        //    global object, with:
        //    - cancelAction being to return true.
        //    - closeAction being to hide a popover given element, true, true, false, and null.
        //    - getEnabledState being to return true.
        // NB: C++ establishes the close watcher, whose closeAction calls rust_html_popover_close_watcher_closed().
        let close_watcher = hooks::establish_close_watcher(main_thread, element, CloseWatcherKind::Popover);
        extras.close_watcher.set(close_watcher);
    }

    // 19. Set element's previously focused element to null.
    extras.previously_focused_element.set(None);

    // 20. Let originallyFocusedElement be document's focused area of the document's DOM anchor.
    // NB: A null focused area represents viewport focus.
    let originally_focused_element =
        hooks::popover_step(main_thread, document, PopoverStep::FocusedArea, None).unwrap_or(document);

    // 21. Add an element to the top layer given element.
    hooks::popover_step(main_thread, element, PopoverStep::AddToTopLayer, None);

    // 22. Set element's popover visibility state to showing.
    set_popover_visibility_state(main_thread, element, true);

    // 23. Set element's popover trigger to source.
    extras.trigger.set(source.map(NodeRef::pointer));

    // 24. Set element's implicit anchor element to source.
    hooks::popover_step(main_thread, element, PopoverStep::SetImplicitAnchorElement, source);

    // 25. Run the popover focusing steps given element.
    hooks::popover_step(main_thread, element, PopoverStep::RunPopoverFocusingSteps, None);

    // 26. If shouldRestoreFocus is true and element's popover attribute is not in the No Popover state, then set
    //     element's previously focused element to originallyFocusedElement.
    if should_restore_focus == FocusPreviousElement::Yes && popover_attribute_state(main_thread, element).is_some() {
        extras
            .previously_focused_element
            .set(Some(originally_focused_element.pointer()));
    }

    // 27. Queue a popover toggle event task given element, "closed", "open", and source.
    queue_a_popover_toggle_event_task(main_thread, element, false, true, source);

    // 28. Run cleanupShowingFlag.
    cleanup_showing_flag();

    Ok(())
}

/// https://html.spec.whatwg.org/multipage/popover.html#hide-popover-algorithm
/// https://whatpr.org/html/9457/popover.html#hide-popover-algorithm
pub(crate) fn hide_popover(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    focus_previous_element: FocusPreviousElement,
    mut fire_events: FireEvents,
    throw_exceptions: ThrowExceptions,
    ignore_dom_state: IgnoreDomState,
    source: Option<NodeRef>,
) -> Result<(), PopoverException> {
    // 1. If the result of running check popover validity given element, true, throwExceptions, null and
    //    ignoreDomState is false, then return.
    if !check_popover_validity(
        main_thread,
        element,
        ExpectedToBeShowing::Yes,
        throw_exceptions,
        None,
        ignore_dom_state,
    )? {
        return Ok(());
    }

    let extras = ensure_popover_extras(main_thread, element);

    // 2. Let document be element's node document.
    let document = element.document();

    // 3. Let nestedHide be element's popover showing or hiding.
    let nested_hide = popover_showing_or_hiding(element).get();

    // 4. Set element's popover showing or hiding to true.
    popover_showing_or_hiding(element).set(true);

    // 5. If nestedHide is true, then set fireEvents to false.
    if nested_hide {
        fire_events = FireEvents::No;
    }

    // 6. Let cleanupSteps be the following steps:
    let cleanup_steps = |main_thread: &mut MainThread<'_>| {
        // 1. If nestedHide is false, then set element's popover showing or hiding to false.
        clear_popover_showing_or_hiding(element, nested_hide);
        // 2. If element's popover close watcher is not null, then:
        if let Some(close_watcher) = extras.close_watcher.get() {
            // 1. Destroy element's popover close watcher.
            hooks::close_watcher_step(main_thread, close_watcher, CloseWatcherStep::Destroy);
            // 2. Set element's popover close watcher to null.
            extras.close_watcher.clear();
        }
    };

    // 7. If element's opened in popover mode is "auto" or "hint", then:
    if extras.opened_in_popover_mode.get().is_some() {
        // 1. Run hide all popovers until given element, focusPreviousElement, and fireEvents.
        hide_all_popovers_until(
            main_thread,
            HideUntil::Element(element),
            focus_previous_element,
            fire_events,
        );

        // 2. If the result of running check popover validity given element, true, throwExceptions, and ignoreDomState
        //    is false, then run cleanupSteps and return.
        if !check_popover_validity(
            main_thread,
            element,
            ExpectedToBeShowing::Yes,
            throw_exceptions,
            None,
            ignore_dom_state,
        )? {
            cleanup_steps(main_thread);
            return Ok(());
        }
    }

    // 8. Let autoPopoverListContainsElement be true if document's showing auto popover list's last item is element,
    //    otherwise false.
    let auto_popover_list_contains_element = last_popover_of(document, PopoverList::Auto) == Some(element);

    // 9. If fireEvents is true:
    if fire_events == FireEvents::Yes {
        // 1. Fire an event named beforetoggle, using ToggleEvent, with the oldState attribute initialized to "open",
        //    the newState attribute initialized to "closed", and the source attribute set to source at element.
        hooks::fire_beforetoggle_event(main_thread, element, false, true, source);

        // 2. If autoPopoverListContainsElement is true and document's showing auto popover list's last item is not
        //    element, then run hide all popovers until given element, focusPreviousElement, and false.
        if auto_popover_list_contains_element && last_popover_of(document, PopoverList::Auto) != Some(element) {
            hide_all_popovers_until(
                main_thread,
                HideUntil::Element(element),
                focus_previous_element,
                FireEvents::No,
            );
        }

        // 3. If the result of running check popover validity given element, true, throwExceptions, null, and
        //    ignoreDomState is false, then run cleanupSteps and return.
        if !check_popover_validity(
            main_thread,
            element,
            ExpectedToBeShowing::Yes,
            throw_exceptions,
            None,
            ignore_dom_state,
        )? {
            cleanup_steps(main_thread);
            return Ok(());
        }

        // 4. Request an element to be removed from the top layer given element.
        hooks::popover_step(main_thread, element, PopoverStep::RequestRemovalFromTopLayer, None);

        // 5. Set element's implicit anchor element to null.
        hooks::popover_step(main_thread, element, PopoverStep::SetImplicitAnchorElement, None);
    }
    // 10. Otherwise, remove an element from the top layer immediately given element.
    else {
        hooks::popover_step(main_thread, element, PopoverStep::RemoveFromTopLayerImmediately, None);
        hooks::popover_step(main_thread, element, PopoverStep::SetImplicitAnchorElement, None);
    }

    // AD-HOC: The following block of code is all ad-hoc.
    //         Spec issue: https://github.com/whatwg/html/issues/11007

    // If element's opened in popover mode is "auto" or "hint":
    if let Some(opened_in_popover_mode) = extras.opened_in_popover_mode.get() {
        let lists = ensure_popover_lists(main_thread, document);
        // If document's showing hint popover list's last item is element:
        if last_popover_of(document, PopoverList::Hint) == Some(element) {
            // Assert: element's opened in popover mode is "hint".
            assert_eq!(opened_in_popover_mode, OpenedInPopoverMode::Hint);

            // Remove the last item from document's showing hint popover list.
            let hint_popovers = &lists.showing_hint_popover_list;
            hint_popovers.remove(hint_popovers.len() - 1);
        }
        // Otherwise:
        else {
            // Assert: document's showing auto popover list's last item is element.
            assert_eq!(last_popover_of(document, PopoverList::Auto), Some(element));

            // Remove the last item from document's showing auto popover list.
            let auto_popovers = &lists.showing_auto_popover_list;
            auto_popovers.remove(auto_popovers.len() - 1);
        }
    }

    // 11. Set element's popover trigger to null.
    extras.trigger.set(None);

    // 12. Set element's opened in popover mode to null.
    extras.opened_in_popover_mode.set(None);

    // 13. Set element's popover visibility state to hidden.
    set_popover_visibility_state(main_thread, element, false);

    // 14. If fireEvents is true, then queue a popover toggle event task given element, "open", "closed", and source.
    if fire_events == FireEvents::Yes {
        queue_a_popover_toggle_event_task(main_thread, element, true, false, source);
    }

    // 15. Let previouslyFocusedElement be element's previously focused element.
    // SAFETY: The element keeps its previously focused element alive.
    let previously_focused_element = unsafe { NodeRef::from_member(&extras.previously_focused_element) };

    // 16. If previouslyFocusedElement is not null, then:
    if let Some(previously_focused_element) = previously_focused_element {
        // 1. Set element's previously focused element to null.
        extras.previously_focused_element.set(None);

        // 2. If focusPreviousElement is true and document's focused area of the document's DOM anchor is a
        //    shadow-including inclusive descendant of element, then run the focusing steps for
        //    previouslyFocusedElement; the viewport should not be scrolled by doing this step.
        let focused_element = hooks::popover_step(main_thread, document, PopoverStep::FocusedArea, None);
        if focus_previous_element == FocusPreviousElement::Yes
            && focused_element.is_some_and(|focused| is_shadow_including_inclusive_descendant_of(focused, element))
        {
            hooks::popover_step(
                main_thread,
                previously_focused_element,
                PopoverStep::RunFocusingStepsWithoutScrolling,
                None,
            );
        }
    }

    // 17. Run cleanupSteps.
    cleanup_steps(main_thread);

    Ok(())
}

/// https://html.spec.whatwg.org/multipage/popover.html#dom-togglepopover
/// https://whatpr.org/html/9457/popover.html#dom-togglepopover
fn toggle_popover(
    main_thread: &mut MainThread<'_>,
    this: NodeRef,
    force: Option<bool>,
    source: Option<NodeRef>,
) -> Result<bool, PopoverException> {
    // 1. Let force be null.
    // 2. If options is a boolean, set force to options.
    // 3. Otherwise, if options["force"] exists, set force to options["force"].
    // 4. Let source be options["source"] if it exists; otherwise, null.
    // NB: The bindings pass force and source.

    // 5. If this's popover visibility state is showing, and force is null or false, then run the hide popover
    //    algorithm given this, true, true, true, false, and null.
    if is_showing(this) && force != Some(true) {
        hide_popover(
            main_thread,
            this,
            FocusPreviousElement::Yes,
            FireEvents::Yes,
            ThrowExceptions::Yes,
            IgnoreDomState::No,
            None,
        )?;
    }
    // 6. Otherwise, if force is not present or true, then run show popover given this true, and source.
    else if force != Some(false) {
        show_popover(main_thread, this, ThrowExceptions::Yes, source)?;
    }
    // 7. Otherwise:
    else {
        // 1. Let expectedToBeShowing be true if this's popover visibility state is showing; otherwise false.
        let expected_to_be_showing = if is_showing(this) {
            ExpectedToBeShowing::Yes
        } else {
            ExpectedToBeShowing::No
        };
        // 2. Run check popover validity given expectedToBeShowing, true, null, and false.
        check_popover_validity(
            main_thread,
            this,
            expected_to_be_showing,
            ThrowExceptions::Yes,
            None,
            IgnoreDomState::No,
        )?;
    }

    // 8. Return true if this's popover visibility state is showing; otherwise false.
    Ok(is_showing(this))
}

/// What hiding all popovers stops at: an HTML element, or a document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HideUntil {
    Element(NodeRef),
    Document(NodeRef),
}

/// https://html.spec.whatwg.org/multipage/popover.html#hide-all-popovers-until
// AD-HOC: This implementation checks "opened in popover mode" instead of the current popover state.
//         Spec issue: https://github.com/whatwg/html/issues/10996.
pub(crate) fn hide_all_popovers_until(
    main_thread: &mut MainThread<'_>,
    endpoint: HideUntil,
    focus_previous_element: FocusPreviousElement,
    fire_events: FireEvents,
) {
    // To hide all popovers until, given an HTML element or Document endpoint, a boolean focusPreviousElement, and a
    // boolean fireEvents:

    // 1. If endpoint is an HTML element and endpoint is not in the popover showing state, then return.
    if let HideUntil::Element(element) = endpoint
        && !is_showing(element)
    {
        return;
    }

    // 2. Let document be endpoint's node document.
    let document = match endpoint {
        HideUntil::Element(element) => element.document(),
        HideUntil::Document(document) => document,
    };

    // 3. Assert: endpoint is a Document or endpoint's popover visibility state is showing.
    // 4. Assert: endpoint is a Document or endpoint's popover attribute is in the auto state or endpoint's popover
    //    attribute is in the hint state.
    let endpoint = match endpoint {
        HideUntil::Element(element) => {
            assert!(opened_in_popover_mode(element).is_some());
            element
        }
        // 5. If endpoint is a Document:
        HideUntil::Document(_) => {
            // 1. Run close entire popover list given document's showing hint popover list, focusPreviousElement, and
            //    fireEvents.
            close_entire_popover_list(
                main_thread,
                document,
                PopoverList::Hint,
                focus_previous_element,
                fire_events,
            );

            // 2. Run close entire popover list given document's showing auto popover list, focusPreviousElement, and
            //    fireEvents.
            close_entire_popover_list(
                main_thread,
                document,
                PopoverList::Auto,
                focus_previous_element,
                fire_events,
            );

            // 3. Return.
            return;
        }
    };

    // 6. If document's showing hint popover list contains endpoint:
    if popover_list_contains(document, PopoverList::Hint, endpoint) {
        // 1. Assert: endpoint's popover attribute is in the hint state.
        assert_eq!(opened_in_popover_mode(endpoint), Some(OpenedInPopoverMode::Hint));

        // 2. Run hide popover stack until given endpoint, document's showing hint popover list, focusPreviousElement,
        //    and fireEvents.
        hide_popover_stack_until(
            main_thread,
            endpoint,
            document,
            PopoverList::Hint,
            focus_previous_element,
            fire_events,
        );

        // 3. Return.
        return;
    }

    // 7. Run close entire popover list given document's showing hint popover list, focusPreviousElement, and
    //    fireEvents.
    close_entire_popover_list(
        main_thread,
        document,
        PopoverList::Hint,
        focus_previous_element,
        fire_events,
    );

    // 8. If document's showing auto popover list does not contain endpoint, then return.
    if !popover_list_contains(document, PopoverList::Auto, endpoint) {
        return;
    }

    // 9. Run hide popover stack until given endpoint, document's showing auto popover list, focusPreviousElement, and
    //    fireEvents.
    hide_popover_stack_until(
        main_thread,
        endpoint,
        document,
        PopoverList::Auto,
        focus_previous_element,
        fire_events,
    );
}

/// https://html.spec.whatwg.org/multipage/popover.html#hide-popover-stack-until
fn hide_popover_stack_until(
    main_thread: &mut MainThread<'_>,
    endpoint: NodeRef,
    document: NodeRef,
    popover_list: PopoverList,
    focus_previous_element: FocusPreviousElement,
    mut fire_events: FireEvents,
) {
    // To hide popover stack until, given an HTML element endpoint, a list popoverList, a boolean focusPreviousElement,
    // and a boolean fireEvents:

    // 1. Let repeatingHide be false.
    let mut repeating_hide = false;

    // 2. Perform the following steps at least once:
    loop {
        // 1. Let lastToHide be null.
        let mut last_to_hide = None;

        // 2. For each popover in popoverList:
        // AD-HOC: This needs to be iterated in reverse because step 4 hides items in reverse.
        for popover in popovers_of(document, popover_list).rev() {
            // 1. If popover is endpoint, then break.
            if popover == endpoint {
                break;
            }

            // 2. Set lastToHide to popover.
            last_to_hide = Some(popover);
        }

        // 3. If lastToHide is null, then return.
        let Some(last_to_hide) = last_to_hide else {
            return;
        };

        // 4. While lastToHide's popover visibility state is showing:
        while is_showing(last_to_hide) {
            // 1. Assert: popoverList is not empty.
            let last = last_popover_of(document, popover_list).expect("the popover list is not empty");

            // 2. Run the hide popover algorithm given the last item in popoverList, focusPreviousElement, fireEvents,
            //    false, and null.
            not_thrown(hide_popover(
                main_thread,
                last,
                focus_previous_element,
                fire_events,
                ThrowExceptions::No,
                IgnoreDomState::No,
                None,
            ));
        }

        // 5. Assert: repeatingHide is false or popoverList's last item is endpoint.
        let last = last_popover_of(document, popover_list);
        assert!(!repeating_hide || last == Some(endpoint));

        // 6. Set repeatingHide to true if popoverList contains endpoint and popoverList's last item is not endpoint,
        //    otherwise false.
        repeating_hide = popover_list_contains(document, popover_list, endpoint) && last != Some(endpoint);

        // 7. If repeatingHide is true, then set fireEvents to false.
        if repeating_hide {
            fire_events = FireEvents::No;
        }

        // and keep performing them while repeatingHide is true.
        if !repeating_hide {
            break;
        }
    }
}

/// https://html.spec.whatwg.org/multipage/popover.html#close-entire-popover-list
fn close_entire_popover_list(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    popover_list: PopoverList,
    focus_previous_element: FocusPreviousElement,
    fire_events: FireEvents,
) {
    // To close entire popover list given a list popoverList, a boolean focusPreviousElement, and a boolean fireEvents:

    // FIXME: If an event handler opens a new popover then this could be an infinite loop.
    // 1. While popoverList is not empty:
    while let Some(last) = last_popover_of(document, popover_list) {
        // 1. Run the hide popover algorithm given popoverList's last item, focusPreviousElement, fireEvents, false, and
        //    null.
        not_thrown(hide_popover(
            main_thread,
            last,
            focus_previous_element,
            fire_events,
            ThrowExceptions::No,
            IgnoreDomState::No,
            None,
        ));
    }
}

/// Whether the topmost popover ancestor is found for a new popover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IsPopover {
    No,
    Yes,
}

/// https://html.spec.whatwg.org/multipage/popover.html#topmost-popover-ancestor
fn topmost_popover_ancestor(
    main_thread: &MainThread<'_>,
    new_popover_or_top_layer_element: NodeRef,
    popover_list: PopoverList,
    source: Option<NodeRef>,
    is_popover: IsPopover,
) -> Option<NodeRef> {
    // To find the topmost popover ancestor, given a Node newPopoverOrTopLayerElement, a list popoverList, an HTML
    // element or null source, and a boolean isPopover, perform the following steps. They return an HTML element or
    // null.

    // 1. If isPopover is true:
    if is_popover == IsPopover::Yes {
        // 1. Assert: newPopoverOrTopLayerElement is an HTML element.
        assert!(
            new_popover_or_top_layer_element
                .class_id()
                .is_a(NodeClassId::HTMLElement)
        );

        // 2. Assert: newPopoverOrTopLayerElement's popover attribute is not in the No Popover state or the manual
        //    state.
        assert_ne!(
            popover_attribute_state(main_thread, new_popover_or_top_layer_element),
            Some(PopoverAttributeState::Manual)
        );

        // 3. Assert: newPopoverOrTopLayerElement's popover visibility state is not in the popover showing state.
        assert!(!is_showing(new_popover_or_top_layer_element));
    }
    // 2. Otherwise:
    else {
        // 1. Assert: source is null.
        assert!(source.is_none());
    }

    // 3. Let popoverPositions be an empty ordered map.
    // 4. Let index be 0.
    // 5. For each popover of popoverList:
    //    1. Set popoverPositions[popover] to index.
    //    2. Increment index by 1.
    let document = new_popover_or_top_layer_element.document();
    let mut popover_positions: HashMap<NodePointer, usize> = popovers_of(document, popover_list)
        .enumerate()
        .map(|(index, popover)| (popover.pointer(), index))
        .collect();
    let mut index = popover_positions.len();

    // 6. If isPopover is true, then set popoverPositions[newPopoverOrTopLayerElement] to index.
    if is_popover == IsPopover::Yes {
        popover_positions.insert(new_popover_or_top_layer_element.pointer(), index);
    }

    // 7. Increment index by 1.
    index += 1;
    let _ = index;

    // 8. Let topmostPopoverAncestor be null.
    let mut topmost_popover_ancestor: Option<(NodeRef, usize)> = None;

    // 9. Let checkAncestor be an algorithm which performs the following steps given candidate:
    let mut check_ancestor = |candidate: Option<NodeRef>| {
        // 1. If candidate is null, then return.
        let Some(mut candidate) = candidate else {
            return;
        };

        // 2. Let okNesting be false.
        let mut ok_nesting = false;

        // 3. Let candidateAncestor be null.
        let mut candidate_ancestor;

        // 4. While okNesting is false:
        loop {
            // 1. Set candidateAncestor to the result of running nearest inclusive open popover given candidate.
            candidate_ancestor = nearest_inclusive_open_popover(main_thread, candidate);

            // 2. If candidateAncestor is null or popoverPositions does not contain candidateAncestor, then return.
            let Some(ancestor) = candidate_ancestor else {
                return;
            };
            if !popover_positions.contains_key(&ancestor.pointer()) {
                return;
            }

            // 3. Assert: candidateAncestor's popover attribute is not in the manual or none state.
            let ancestor_state = popover_attribute_state(main_thread, ancestor);
            assert_ne!(ancestor_state, Some(PopoverAttributeState::Manual));

            // 4. Set okNesting to true if isPopover is false, newPopoverOrTopLayerElement's popover attribute is in the
            //    hint state, or candidateAncestor's popover attribute is in the auto state.
            if is_popover == IsPopover::No
                || popover_attribute_state(main_thread, new_popover_or_top_layer_element)
                    == Some(PopoverAttributeState::Hint)
                || ancestor_state == Some(PopoverAttributeState::Auto)
            {
                ok_nesting = true;
            }

            // 5. If okNesting is false, then set candidate to candidateAncestor's parent in the flat tree.
            if ok_nesting {
                break;
            }
            let Some(parent) = flat_tree_ancestor_html_element(ancestor) else {
                // NB: Nearest inclusive open popover given null returns null.
                return;
            };
            candidate = parent;
        }
        let candidate_ancestor = candidate_ancestor.expect("the loop ends with a candidate ancestor");

        // 5. Let candidatePosition be popoverPositions[candidateAncestor].
        let candidate_position = popover_positions[&candidate_ancestor.pointer()];

        // 6. If topmostPopoverAncestor is null or popoverPositions[topmostPopoverAncestor] is less than
        //    candidatePosition, then set topmostPopoverAncestor to candidateAncestor.
        if topmost_popover_ancestor.is_none_or(|(_, position)| position < candidate_position) {
            topmost_popover_ancestor = Some((candidate_ancestor, candidate_position));
        }
    };

    // 10. Run checkAncestor given newPopoverOrTopLayerElement's parent node within the flat tree.
    check_ancestor(flat_tree_ancestor_html_element(new_popover_or_top_layer_element));

    // 11. Run checkAncestor given source.
    check_ancestor(source);

    // 12. Return topmostPopoverAncestor.
    topmost_popover_ancestor.map(|(ancestor, _)| ancestor)
}

/// https://html.spec.whatwg.org/multipage/popover.html#nearest-inclusive-open-popover
fn nearest_inclusive_open_popover(main_thread: &MainThread<'_>, node: NodeRef) -> Option<NodeRef> {
    // To find the nearest inclusive open popover given a Node node, perform the following steps. They return an HTML
    // element or null.

    // 1. Let currentNode be node.
    let mut current_node = node;

    // 2. While currentNode is not null:
    loop {
        // 1. If currentNode's popover attribute is in the Auto state or the Hint state, and currentNode's popover
        //    visibility state is showing, then return currentNode.
        if is_showing(current_node)
            && matches!(
                popover_attribute_state(main_thread, current_node),
                Some(PopoverAttributeState::Auto | PopoverAttributeState::Hint)
            )
        {
            return Some(current_node);
        }

        // 2. Set currentNode to currentNode's parent in the flat tree.
        current_node = flat_tree_ancestor_html_element(current_node)?;
    }

    // 3. Return null.
}

/// https://html.spec.whatwg.org/multipage/popover.html#nearest-inclusive-target-popover
fn nearest_inclusive_target_popover(main_thread: &MainThread<'_>, node: NodeRef) -> Option<NodeRef> {
    // To find the nearest inclusive target popover given a Node node:

    // 1. Let currentNode be node.
    let mut current_node = node;

    // 2. While currentNode is not null:
    loop {
        // 1. Let targetPopover be currentNode's popover target element.
        let target_popover = popover_target_element(main_thread, current_node);

        // 2. If targetPopover is not null and targetPopover's popover attribute is in the Auto state or the Hint state,
        //    and targetPopover's popover visibility state is showing, then return targetPopover.
        if let Some(target_popover) = target_popover
            && is_showing(target_popover)
            && matches!(
                popover_attribute_state(main_thread, target_popover),
                Some(PopoverAttributeState::Auto | PopoverAttributeState::Hint)
            )
        {
            return Some(target_popover);
        }

        // 3. Set currentNode to currentNode's ancestor in the flat tree.
        current_node = flat_tree_ancestor_html_element(current_node)?;
    }
}

/// https://html.spec.whatwg.org/multipage/popover.html#queue-a-popover-toggle-event-task
fn queue_a_popover_toggle_event_task(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    mut old_state_is_open: bool,
    new_state_is_open: bool,
    source: Option<NodeRef>,
) {
    let extras = ensure_popover_extras(main_thread, element);

    // 1. If element's popover toggle task tracker is not null, then:
    let task_id = extras.toggle_task_id.get();
    if task_id != 0 {
        // 1. Set oldState to element's popover toggle task tracker's old state.
        old_state_is_open = extras.toggle_old_state_is_open.get();

        // 2. Remove element's popover toggle task tracker's task from its task queue.
        hooks::remove_task(main_thread, task_id);

        // 3. Set element's popover toggle task tracker to null.
        extras.toggle_task_id.set(0);
    }

    // 2. Queue an element task given the DOM manipulation task source and element to run the following steps:
    //    1. Fire an event named toggle at element, using ToggleEvent, with the oldState attribute initialized to
    //       oldState, the newState attribute initialized to newState, and the source attribute initialized to source.
    //    2. Set element's popover toggle task tracker to null.
    // NB: C++ runs the task, whose second step calls rust_html_toggle_task_ran().
    let task_id = hooks::queue_toggle_event_task(
        main_thread,
        element,
        ToggleTaskTracker::Popover,
        old_state_is_open,
        new_state_is_open,
        source,
    );

    // 3. Set element's popover toggle task tracker to a struct with task set to the just-queued task and old state set
    //    to oldState.
    extras.toggle_task_id.set(task_id);
    extras.toggle_old_state_is_open.set(old_state_is_open);
}

/// https://html.spec.whatwg.org/multipage/popover.html#topmost-auto-popover
fn topmost_auto_or_hint_popover(document: NodeRef) -> Option<NodeRef> {
    // To find the topmost auto or hint popover given a Document document, perform the following steps. They return an
    // HTML element or null.

    // 1. If document's showing hint popover list is not empty, then return document's showing hint popover list's last
    //    element.
    // 2. If document's showing auto popover list is not empty, then return document's showing auto popover list's last
    //    element.
    // 3. Return null.
    last_popover_of(document, PopoverList::Hint).or_else(|| last_popover_of(document, PopoverList::Auto))
}

/// The type of a pointer event that the light dismiss activities run for, as C++ passes it.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(dead_code, reason = "C++ constructs the variants")]
pub enum LightDismissEventType {
    PointerDown,
    PointerUp,
    Other,
}

/// https://html.spec.whatwg.org/multipage/popover.html#light-dismiss-open-popovers
fn light_dismiss_open_popovers(main_thread: &mut MainThread<'_>, target: NodeRef, event_type: LightDismissEventType) {
    // To light dismiss open popovers, given a PointerEvent event:

    // 1. Assert: event's isTrusted attribute is true.
    // 2. Let target be event's target.
    // NB: C++ asserts that the event is trusted, and passes its target, which the event does not have yet.

    // 3. Let document be target's node document.
    let document = target.document();

    // 4. Let topmostPopover be the result of running topmost auto popover given document.
    // 5. If topmostPopover is null, then return.
    if topmost_auto_or_hint_popover(document).is_none() {
        return;
    }

    let lists = ensure_popover_lists(main_thread, document);

    // 6. If event's type is "pointerdown", then: set document's popover pointerdown target to the result of running
    //    topmost clicked popover given target.
    if event_type == LightDismissEventType::PointerDown {
        let clicked_popover = topmost_clicked_popover(main_thread, target);
        lists
            .popover_pointerdown_target
            .set(clicked_popover.map(NodeRef::pointer));
    }

    // 7. If event's type is "pointerup", then:
    if event_type == LightDismissEventType::PointerUp {
        // 1. Let ancestor be the result of running topmost clicked popover given target.
        let ancestor = topmost_clicked_popover(main_thread, target);

        // 2. Let sameTarget be true if ancestor is document's popover pointerdown target.
        let same_target = ancestor.map(NodeRef::pointer) == lists.popover_pointerdown_target.get();

        // 3. Set document's popover pointerdown target to null.
        lists.popover_pointerdown_target.set(None);

        // 4. If ancestor is null, then set ancestor to document.
        let ancestor = ancestor.map_or(HideUntil::Document(document), HideUntil::Element);

        // 5. If sameTarget is true, then run hide all popovers until given ancestor, false, and true.
        if same_target {
            hide_all_popovers_until(main_thread, ancestor, FocusPreviousElement::No, FireEvents::Yes);
        }
    }
}

/// https://html.spec.whatwg.org/multipage/popover.html#get-the-popover-stack-position
fn popover_stack_position(popover: NodeRef) -> usize {
    // To get the popover stack position, given an HTML element popover:

    // 1. Let hintList be popover's node document's showing hint popover list.
    // 2. Let autoList be popover's node document's showing auto popover list.
    let Some(lists) = popover_lists(popover.document()) else {
        return 0;
    };
    let hint_list = &lists.showing_hint_popover_list;
    let auto_list = &lists.showing_auto_popover_list;

    // 3. If popover is in hintList, then return the index of popover in hintList + the size of autoList + 1.
    if let Some(index) = hint_list.position(popover) {
        return index + auto_list.len() + 1;
    }

    // 4. If popover is in autoList, then return the index of popover in autoList + 1.
    if let Some(index) = auto_list.position(popover) {
        return index + 1;
    }

    // 5. Return 0.
    0
}

/// https://html.spec.whatwg.org/multipage/popover.html#topmost-clicked-popover
fn topmost_clicked_popover(main_thread: &MainThread<'_>, node: NodeRef) -> Option<NodeRef> {
    // To find the topmost clicked popover, given a Node node:

    // NB: Only HTML elements are popovers, so the search starts at the nearest inclusive flat tree ancestor that is
    //     one.
    let nearest_element = if node.class_id().is_a(NodeClassId::HTMLElement) {
        node
    } else {
        flat_tree_ancestor_html_element(node)?
    };

    // 1. Let clickedPopover be the result of running nearest inclusive open popover given node.
    let clicked_popover = nearest_inclusive_open_popover(main_thread, nearest_element);

    // 2. Let targetPopover be the result of running nearest inclusive target popover given node.
    let target_popover = nearest_inclusive_target_popover(main_thread, nearest_element);

    let (Some(clicked_popover), Some(target_popover)) = (clicked_popover, target_popover) else {
        return clicked_popover.or(target_popover);
    };

    // 3. If the result of getting the popover stack position given clickedPopover is greater than the result of
    //    getting the popover stack position given targetPopover, then return clickedPopover.
    if popover_stack_position(clicked_popover) > popover_stack_position(target_popover) {
        return Some(clicked_popover);
    }

    // 4. Return targetPopover.
    Some(target_popover)
}

/// Runs the steps that hide the popovers that a new top layer element, a dialog that is shown or an element that is
/// made fullscreen, is no descendant of, given `element`, as the show() and showModal() methods of dialog elements and
/// fullscreening an element do.
/// https://html.spec.whatwg.org/multipage/interactive-elements.html#dom-dialog-show
/// https://fullscreen.spec.whatwg.org/#fullscreen-an-element
pub(crate) fn hide_all_popovers_until_topmost_popover_ancestor(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // 1. Let hideUntil be the result of running topmost popover ancestor given element, document's showing hint popover
    //    list, null, and false.
    let hide_until = topmost_popover_ancestor(main_thread, element, PopoverList::Hint, None, IsPopover::No)
        // 2. If hideUntil is null, then set hideUntil to the result of running topmost popover ancestor given element,
        //    document's showing auto popover list, null, and false.
        .or_else(|| topmost_popover_ancestor(main_thread, element, PopoverList::Auto, None, IsPopover::No));

    // 3. If hideUntil is null, then set hideUntil to document.
    let hide_until = hide_until.map_or(HideUntil::Document(element.document()), HideUntil::Element);

    // 4. Run hide all popovers until given hideUntil, false, and true.
    hide_all_popovers_until(main_thread, hide_until, FocusPreviousElement::No, FireEvents::Yes);
}

/// The popover attribute change steps, which C++ runs for a change of the popover attribute in no namespace of
/// `element`, whose popover visibility state is showing, from the string whose raw word is `old_value`, or from null
/// for 0, to that whose raw word is `value`, or to null for 0.
/// https://html.spec.whatwg.org/multipage/popover.html#the-popover-attribute:concept-element-attributes-change-ext
/// https://whatpr.org/html/9457/popover.html#the-popover-attribute:concept-element-attributes-change-ext
///
/// # Safety
///
/// The element must be live, the strings live for the call, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_popover_attribute_changed(element: &NodeCell, old_value: usize, value: usize) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    // SAFETY: The strings are live for the call.
    let (old_value, value) = unsafe {
        (
            (old_value != 0).then(|| BorrowedString::from_raw(old_value)),
            (value != 0).then(|| BorrowedString::from_raw(value)),
        )
    };

    // The following attribute change steps, given element, localName, oldValue, value, and namespace, are used for all
    // HTML elements:
    // 1. If namespace is not null, then return.
    // 2. If localName is not popover, then return.
    // NB: C++ only calls this for the popover attribute in no namespace.

    // 3. If element's popover visibility state is in the showing state and oldValue and value are in different states,
    //    then run the hide popover algorithm given element, true, true, false, true, and null.
    if is_showing(element)
        && popover_value_to_state(old_value.as_ref().map(BorrowedString::units))
            != popover_value_to_state(value.as_ref().map(BorrowedString::units))
    {
        not_thrown(hide_popover(
            &mut main_thread,
            element,
            FocusPreviousElement::Yes,
            FireEvents::Yes,
            ThrowExceptions::No,
            IgnoreDomState::Yes,
            None,
        ));
    }
}

/// The step of the HTML element removing steps that hides a removed popover, which C++ runs for `removed_node`, an HTML
/// element whose popover visibility state is showing.
/// https://html.spec.whatwg.org/multipage/infrastructure.html#dom-trees:concept-node-remove-ext
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_popover_removing_steps(removed_node: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let removed_node = unsafe { NodeRef::from_cell(removed_node, &main_thread) };

    // 5. If removedNode's popover attribute is not in the No Popover state, then run the hide popover algorithm given
    //    removedNode, false, false, false, true, and null.
    // OPTIMIZATION: The hide popover algorithm immediately returns for a hidden popover, so C++ only calls this where
    //               removal can actually hide it.
    not_thrown(hide_popover(
        &mut main_thread,
        removed_node,
        FocusPreviousElement::No,
        FireEvents::No,
        ThrowExceptions::No,
        IgnoreDomState::Yes,
        None,
    ));
}

/// The closeAction of the popover close watcher of `element`, which is to hide a popover given element, true, true,
/// false, and null.
/// https://html.spec.whatwg.org/multipage/popover.html#show-popover
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_popover_close_watcher_closed(element: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    not_thrown(hide_popover(
        &mut main_thread,
        element,
        FocusPreviousElement::Yes,
        FireEvents::Yes,
        ThrowExceptions::No,
        IgnoreDomState::No,
        None,
    ));
}

/// Runs light dismiss open popovers for a trusted pointer event of `event_type` whose target is `target`.
/// https://html.spec.whatwg.org/multipage/popover.html#light-dismiss-open-popovers
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_light_dismiss_open_popovers(target: &NodeCell, event_type: LightDismissEventType) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let target = unsafe { NodeRef::from_cell(target, &main_thread) };
    light_dismiss_open_popovers(&mut main_thread, target, event_type);
}

/// Hides the popovers that `element`, which is added to the top layer, is no descendant of, see
/// hide_all_popovers_until_topmost_popover_ancestor().
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_hide_all_popovers_until_topmost_popover_ancestor(element: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    hide_all_popovers_until_topmost_popover_ancestor(&mut main_thread, element);
}

/// The last step of the task that a toggle event task queued for `element` with `tracker`, which sets that toggle task
/// tracker of the element to null.
/// https://html.spec.whatwg.org/multipage/interactive-elements.html#queue-a-details-toggle-event-task
/// https://html.spec.whatwg.org/multipage/popover.html#queue-a-popover-toggle-event-task
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_toggle_task_ran(element: &NodeCell, tracker: ToggleTaskTracker) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    match tracker {
        ToggleTaskTracker::Details => details::toggle_task_ran(element),
        ToggleTaskTracker::Popover => {
            // 2. Set element's popover toggle task tracker to null.
            if let Some(extras) = popover_extras(element) {
                extras.toggle_task_id.set(0);
            }
        }
    }
}

/// Runs check popover validity given `element`, whether it is `expected_to_be_showing`, false for throwExceptions, and
/// null, for the activation behaviors of buttons.
/// https://html.spec.whatwg.org/multipage/popover.html#check-popover-validity
pub(crate) fn is_valid_popover(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    expected_to_be_showing: bool,
) -> bool {
    let expected_to_be_showing = if expected_to_be_showing {
        ExpectedToBeShowing::Yes
    } else {
        ExpectedToBeShowing::No
    };
    not_thrown(check_popover_validity(
        main_thread,
        element,
        expected_to_be_showing,
        ThrowExceptions::No,
        None,
        IgnoreDomState::No,
    ))
}

/// Runs show popover given `element`, false, and `source`, for the activation behaviors of buttons.
pub(crate) fn show_popover_from(main_thread: &mut MainThread<'_>, element: NodeRef, source: NodeRef) {
    not_thrown(show_popover(main_thread, element, ThrowExceptions::No, Some(source)));
}

/// Runs the hide popover algorithm given `element`, true, true, false, and `source`, for the activation behaviors of
/// buttons.
pub(crate) fn hide_popover_from(main_thread: &mut MainThread<'_>, element: NodeRef, source: NodeRef) {
    not_thrown(hide_popover(
        main_thread,
        element,
        FocusPreviousElement::Yes,
        FireEvents::Yes,
        ThrowExceptions::No,
        IgnoreDomState::No,
        Some(source),
    ));
}

/// The popover IDL attribute of `this`.
/// https://html.spec.whatwg.org/multipage/popover.html#dom-popover
pub(crate) fn popover(main_thread: &MainThread<'_>, this: NodeRef) -> Option<&'static str> {
    // The popover IDL attribute must reflect the popover attribute, limited to only known values.
    popover_attribute_state(main_thread, this).map(PopoverAttributeState::keyword)
}

/// Sets the popover IDL attribute of `this` to `value`.
/// https://html.spec.whatwg.org/multipage/popover.html#dom-popover
pub(crate) fn set_popover(main_thread: &mut MainThread<'_>, this: NodeRef, value: Option<ak::Utf16String>) {
    // The popover IDL attribute must reflect the popover attribute, limited to only known values.
    match value {
        Some(value) => set_an_attribute_value(main_thread, this, POPOVER, value, 0, 0),
        None => {
            // SAFETY: The interned local name lives for as long as the program does.
            let popover = unsafe { BorrowedString::from_raw(POPOVER) };
            remove_an_attribute_by_name(main_thread, this, popover);
        }
    }
}

/// https://html.spec.whatwg.org/multipage/popover.html#dom-showpopover
pub(crate) fn show_popover_method(
    main_thread: &mut MainThread<'_>,
    this: NodeRef,
    source: Option<NodeRef>,
) -> Result<(), PopoverException> {
    // 1. Let source be options["source"] if it exists; otherwise, null.
    // 2. Run show popover given this, true, and source.
    show_popover(main_thread, this, ThrowExceptions::Yes, source)
}

/// https://html.spec.whatwg.org/multipage/popover.html#dom-hidepopover
/// https://whatpr.org/html/9457/popover.html#dom-hidepopover
pub(crate) fn hide_popover_method(main_thread: &mut MainThread<'_>, this: NodeRef) -> Result<(), PopoverException> {
    // The hidePopover() method steps are to run the hide popover algorithm given this, true, true, true, false, and
    // null.
    hide_popover(
        main_thread,
        this,
        FocusPreviousElement::Yes,
        FireEvents::Yes,
        ThrowExceptions::Yes,
        IgnoreDomState::No,
        None,
    )
}

/// https://html.spec.whatwg.org/multipage/popover.html#dom-togglepopover
pub(crate) fn toggle_popover_method(
    main_thread: &mut MainThread<'_>,
    this: NodeRef,
    force: Option<bool>,
    source: Option<NodeRef>,
) -> Result<bool, PopoverException> {
    toggle_popover(main_thread, this, force, source)
}
