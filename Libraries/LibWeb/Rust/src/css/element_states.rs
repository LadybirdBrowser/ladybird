/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The boolean pseudo-classes an element is in, as the style engine publishes them as facts and the matchers ask them.

use crate::css::style::arrival_walk::{
    ARRIVAL_ASKS_FOCUS_VISIBLE, ARRIVAL_ASKS_LOCAL_LINK, ARRIVAL_ASKS_MEDIA_STATES,
    ARRIVAL_ASKS_NOTE_LOCAL_LINK_WITHHELD, ARRIVAL_ASKS_NOTE_VALIDITY_WITHHELD,
};
use crate::css::style::bridge::FfiStateFact;
use crate::css::style::input_types::StateFact;
use crate::dom::editability::{is_editable_or_editing_host, is_in_editable_subtree};
use crate::dom::element::{as_element, custom_element_state};
use crate::dom::element_core::{
    ELEMENT_EXTRA_FULLSCREEN, ELEMENT_STATE_BEING_ACTIVATED, ELEMENT_STATE_MARKED_ON_FOCUS_WITHIN_CHAIN,
    INPUT_TYPE_STATE_CHECKBOX, INPUT_TYPE_STATE_HIDDEN, INPUT_TYPE_STATE_RADIO_BUTTON,
};
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::flat_tree_parent;
use crate::dom::top_layer::rendered_in_top_layer;
use crate::html::constraint_validation::{is_candidate_for_constraint_validation, satisfies_its_constraints};
use crate::html::custom_element_registry::custom_element_definition;
use crate::html::dialog;
use crate::html::focus::focused_area;
use crate::html::form_controls::{is_actually_disabled, is_disabled_form_control, is_submit_button};
use crate::html::form_owner::{associated_elements, default_button, form_owner, is_form_associated_element};
use crate::html::gauges::{MeterValueState, meter_values};
use crate::html::input::{InputRangeState, range_state};
use crate::html::input_state::{
    INPUT_FACT_CHECKED_APPLIES, INPUT_FACT_PLACEHOLDER_APPLIES, INPUT_FACT_READONLY_APPLIES,
    INPUT_FACT_REQUIRED_APPLIES, facts, supports_a_picker, type_state,
};
use crate::html::option::selectedness;
use crate::html::presentational_hints::has_attribute;
use crate::html::select::{SELECT_IS_OPEN, SELECT_USER_VALIDITY, has_flag};
use crate::html::text_control::{
    INPUT_CHECKED, INPUT_INDETERMINATE, INPUT_PICKER_IS_OPEN, TEXT_CONTROL_USER_VALIDITY, relevant_value_length,
    text_control_core, text_node,
};
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

unsafe extern "C" {
    /// Whether `element` is in the state `fact`, one of those whose input C++ keeps: `:hover`, `:local-link`, `:target`,
    /// `:picture-in-picture`, the states of a media element, and for `:focus-visible`, whether the element indicates
    /// focus.
    fn web_css_element_matches_state_fact(element: &NodeCell, fact: u8) -> bool;
}

/// The groups of states past those any element can be in that an element's kind can be in.
pub(crate) const QUESTIONS_CONTROL: u8 = 1 << 0;
pub(crate) const QUESTIONS_LINK: u8 = 1 << 1;
pub(crate) const QUESTIONS_MEDIA: u8 = 1 << 2;
pub(crate) const QUESTIONS_METER: u8 = 1 << 3;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ValidityState {
    NotApplicable,
    Valid,
    Invalid,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RequiredState {
    NotApplicable,
    Required,
    Optional,
}

/// A main thread token of its own for a caller that holds one, as the validity of a control is worked out with.
#[inline(always)]
fn main_thread_of(_main_thread: &MainThread<'_>) -> MainThread<'static> {
    // SAFETY: Holding a main thread token proves the call runs on the main thread.
    unsafe { main_thread() }
}

#[inline(always)]
fn is(element: NodeRef, class: NodeClassId) -> bool {
    element.class_id().is_a(class)
}

#[inline(always)]
fn has(main_thread: &MainThread<'_>, element: NodeRef, name: usize) -> bool {
    has_attribute(as_element(main_thread, element), name)
}

/// Whether `element` is in the state `fact`, which C++ keeps the input of.
#[inline(always)]
fn cpp_state(element: NodeRef, fact: StateFact) -> bool {
    // SAFETY: The element is live for the call.
    unsafe { web_css_element_matches_state_fact(element.cell(), fact as u8) }
}

/// Whether `element` indicates focus, were it focused.
/// https://drafts.csswg.org/selectors/#indicate-focus
pub(crate) fn indicates_focus(element: NodeRef) -> bool {
    cpp_state(element, StateFact::FocusVisible)
}

/// https://html.spec.whatwg.org/multipage/semantics-other.html#selector-indeterminate
fn matches_indeterminate(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    // The :indeterminate pseudo-class must match any element falling into one of the following categories:
    // - input elements whose type attribute is in the Checkbox state and whose indeterminateness is true
    // FIXME: - input elements whose type attribute is in the Radio Button state and whose radio button group contains
    //          no input elements whose checkedness state is true.
    if is(element, NodeClassId::HTMLInputElement) {
        // https://whatpr.org/html-attr-input-switch/9546/semantics-other.html#selector-indeterminate
        // input elements whose type attribute is in the Checkbox state, whose switch attribute is not set
        return type_state(element) == INPUT_TYPE_STATE_CHECKBOX
            && text_control_core(&element).has(INPUT_INDETERMINATE)
            && !has(main_thread, element, ak::fly_string_raw!("switch"));
    }
    // - progress elements with no value content attribute
    if is(element, NodeClassId::HTMLProgressElement) {
        return !has(main_thread, element, ak::fly_string_raw!("value"));
    }
    false
}

/// https://html.spec.whatwg.org/multipage/semantics-other.html#selector-read-write
fn matches_read_write(main_thread: &MainThread<'_>, element: NodeRef, disabled: impl FnOnce() -> bool) -> bool {
    // The :read-write pseudo-class must match any element falling into one of the following categories, which for the
    // purposes of Selectors are thus considered user-alterable: [SELECTORS]
    // - input elements to which the readonly attribute applies, and that are mutable (i.e. that do not have the
    //   readonly attribute specified and that are not disabled)
    if is(element, NodeClassId::HTMLInputElement) {
        return facts(type_state(element)) & INPUT_FACT_READONLY_APPLIES != 0
            && !has(main_thread, element, ak::fly_string_raw!("readonly"))
            && !disabled();
    }
    // - textarea elements that do not have a readonly attribute, and that are not disabled
    if is(element, NodeClassId::HTMLTextAreaElement) {
        return !has(main_thread, element, ak::fly_string_raw!("readonly")) && !disabled();
    }
    // - elements that are editing hosts or editable and are neither input elements nor textarea elements
    is_editable_or_editing_host(main_thread, element)
}

/// Whether `element` may be editable or an editing host, which a false answer settles without asking its kind.
fn may_be_editable_or_editing_host(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    if is_in_editable_subtree(main_thread, element) {
        return true;
    }
    element.parent().is_some_and(|parent| {
        is_in_editable_subtree(main_thread, parent)
            || parent.node_type() == crate::dom::node_core::NodeType::DOCUMENT_NODE
    })
}

/// https://drafts.csswg.org/selectors-4/#open-state
fn matches_open(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    // The :open pseudo-class represents an element that has both “open” and “closed” states, and which is currently in
    // the “open” state.

    // https://html.spec.whatwg.org/multipage/semantics-other.html#selector-open
    // The :open pseudo-class must match any element falling into one of the following categories:
    // - details elements that have an open attribute
    // - dialog elements that have an open attribute
    if is(element, NodeClassId::HTMLDetailsElement) || is(element, NodeClassId::HTMLDialogElement) {
        return has(main_thread, element, ak::fly_string_raw!("open"));
    }
    // - select elements that are a drop-down box and whose drop-down boxes are open
    if is(element, NodeClassId::HTMLSelectElement) {
        return has_flag(element, SELECT_IS_OPEN);
    }
    // - input elements that support a picker and whose pickers are open
    if is(element, NodeClassId::HTMLInputElement) {
        return text_control_core(&element).has(INPUT_PICKER_IS_OPEN) && supports_a_picker(main_thread, element);
    }
    false
}

/// https://html.spec.whatwg.org/multipage/semantics-other.html#selector-checked
fn matches_checked(element: NodeRef) -> Option<bool> {
    // The :checked pseudo-class must match any element falling into one of the following categories:
    // - input elements whose type attribute is in the Checkbox state and whose checkedness state is true
    // - input elements whose type attribute is in the Radio Button state and whose checkedness state is true
    if is(element, NodeClassId::HTMLInputElement) {
        let state = type_state(element);
        if state != INPUT_TYPE_STATE_CHECKBOX && state != INPUT_TYPE_STATE_RADIO_BUTTON {
            return None;
        }
        return Some(text_control_core(&element).has(INPUT_CHECKED));
    }
    // - option elements whose selectedness is true
    if is(element, NodeClassId::HTMLOptionElement) {
        return Some(selectedness(element));
    }
    None
}

/// https://html.spec.whatwg.org/multipage/semantics-other.html#selector-enabled
fn can_match_enabled(element: NodeRef) -> bool {
    // The :enabled pseudo-class must match any button, input, select, textarea, optgroup, option, fieldset element, or
    // form-associated custom element that is not actually disabled.
    let class = element.class_id();
    class.is_a(NodeClassId::HTMLButtonElement)
        || class.is_a(NodeClassId::HTMLInputElement)
        || class.is_a(NodeClassId::HTMLSelectElement)
        || class.is_a(NodeClassId::HTMLTextAreaElement)
        || class.is_a(NodeClassId::HTMLOptGroupElement)
        || class.is_a(NodeClassId::HTMLOptionElement)
        || class.is_a(NodeClassId::HTMLFieldSetElement)
        || (class.is_a(NodeClassId::HTMLElement) && crate::html::form_owner::is_form_associated_custom_element(element))
}

/// https://html.spec.whatwg.org/multipage/semantics-other.html#selector-placeholder-shown
fn matches_placeholder_shown(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    // The :placeholder-shown pseudo-class must match any element falling into one of the following categories:
    // - input elements that have a placeholder attribute whose value is currently being presented to the user.
    if is(element, NodeClassId::HTMLInputElement) && has(main_thread, element, ak::fly_string_raw!("placeholder")) {
        return relevant_value_length(main_thread, element) == 0
            && facts(type_state(element)) & INPUT_FACT_PLACEHOLDER_APPLIES != 0
            && has(main_thread, element, ak::fly_string_raw!("placeholder"));
    }
    // - textarea elements that have a placeholder attribute whose value is currently being presented to the user.
    if is(element, NodeClassId::HTMLTextAreaElement) && has(main_thread, element, ak::fly_string_raw!("placeholder")) {
        return text_node(&element).is_some_and(|text| text.read(main_thread).data().units().is_empty())
            && has(main_thread, element, ak::fly_string_raw!("placeholder"));
    }
    false
}

/// https://html.spec.whatwg.org/multipage/semantics-other.html#selector-link
fn matches_link(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    // All a elements that have an href attribute, and all area elements that have an href attribute, must match one of
    // :link and :visited.
    is_link_kind(element) && has(main_thread, element, ak::fly_string_raw!("href"))
}

#[inline(always)]
fn is_link_kind(element: NodeRef) -> bool {
    let class = element.class_id();
    class.is_a(NodeClassId::HTMLAnchorElement)
        || class.is_a(NodeClassId::HTMLAreaElement)
        || class.is_a(NodeClassId::SVGAElement)
        || class.is_a(NodeClassId::MathMLAnchorElement)
}

/// https://drafts.csswg.org/selectors/#visited-pseudo
// FIXME: For simplicity we currently have :visited never match, the first approach the specification suggests to
//        preserve user privacy. We may want to rethink this in the future.
fn matches_visited() -> bool {
    false
}

fn is_default(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    if is_form_associated_element(element)
        && is_submit_button(main_thread, element)
        && form_owner(element).is_some_and(|form| default_button(form) == Some(element))
    {
        return true;
    }
    if is(element, NodeClassId::HTMLInputElement) {
        return facts(type_state(element)) & INPUT_FACT_CHECKED_APPLIES != 0
            && has(main_thread, element, ak::fly_string_raw!("checked"));
    }
    if is(element, NodeClassId::HTMLOptionElement) {
        return has(main_thread, element, ak::fly_string_raw!("selected"));
    }
    false
}

fn is_fullscreen(element: NodeRef) -> bool {
    element
        .element_core()
        .is_some_and(|core| core.extra_flags() & ELEMENT_EXTRA_FULLSCREEN != 0)
}

/// https://drafts.csswg.org/selectors/#modal-state
fn is_modal(element: NodeRef) -> bool {
    // NB: A dialog shown as modal is modal, and so is a fullscreen element.
    is_fullscreen(element) || (is(element, NodeClassId::HTMLDialogElement) && dialog::is_modal(element))
}

fn popover_is_open(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    element
        .html_element_prefix()
        .is_some_and(|prefix| prefix.popover_is_showing())
        && has(main_thread, element, ak::fly_string_raw!("popover"))
}

fn is_being_activated(element: NodeRef) -> bool {
    element
        .element_core()
        .is_some_and(|core| core.has_state_flag(ELEMENT_STATE_BEING_ACTIVATED))
}

fn is_focused(element: NodeRef) -> bool {
    focused_area(element.document()) == Some(element)
}

/// https://html.spec.whatwg.org/multipage/semantics-other.html#selector-focus
fn has_the_focus(element: NodeRef) -> bool {
    // For the purposes of the CSS :focus pseudo-class, an element has the focus when:
    // - it is not itself a navigable container; and
    // - any of the following are true:
    //   - it is one of the elements listed in the current focus chain of the top-level traversable; or
    //   - its shadow root shadowRoot is not null and shadowRoot is the root of at least one element that has the focus.
    // NB: The focused area is the one element of the focus chain that matches :focus, as an element further up the
    //     chain is a navigable container. A focused area that is a navigable container itself gives its shadow hosts
    //     no focus.
    let focused_area = focused_area(element.document());
    if focused_area.is_some_and(|area| is(area, NodeClassId::NavigableContainer)) {
        return focused_area == Some(element);
    }
    let mut node = focused_area;
    while let Some(current) = node {
        if current == element {
            return true;
        }
        let root = current.root();
        if !root.is_shadow_root() {
            return false;
        }
        node = root.host();
    }
    false
}

/// The elements that have the focus, as :focus matches them, while `focused_area` is the focused area of their
/// document: the focused area itself, and the shadow hosts whose shadow trees contain it, in that order.
pub(crate) fn elements_that_have_the_focus(focused_area: Option<NodeRef>) -> impl Iterator<Item = NodeRef> {
    let first = focused_area.filter(|area| area.is_element());
    let hosts = focused_area
        .filter(|area| !is(*area, NodeClassId::NavigableContainer))
        .into_iter()
        .flat_map(|area| {
            core::iter::successors(Some(area), |&node| {
                let root = node.root();
                if root.is_shadow_root() { root.host() } else { None }
            })
            .skip(1)
        });
    first.into_iter().chain(hosts)
}

/// Calls `callback` with each node `:focus-within` holds on in `document`, the focused area and its flat tree
/// ancestors, until it answers false.
fn for_each_node_focus_within_holds_on(document: NodeRef, mut callback: impl FnMut(NodeRef) -> bool) {
    // https://drafts.csswg.org/selectors-4/#useraction-pseudos
    // Specifically, if these match on a given element, they also match on the element's flat tree ancestors, up to and
    // including the first top layer element or the root element, whichever is encountered first.
    let mut node = focused_area(document);
    while let Some(current) = node {
        if !callback(current) {
            return;
        }
        if current.is_element() && rendered_in_top_layer(current) {
            return;
        }
        node = flat_tree_parent(current);
    }
}

fn matches_focus_within(element: NodeRef) -> bool {
    let mut matches = false;
    for_each_node_focus_within_holds_on(element.document(), |node| {
        matches = node == element;
        !matches
    });
    matches
}

/// Marks the elements `:focus-within` holds on in `document`, or takes the marks off, which the arrivals of a subtree
/// read in place of walking the chain for each element.
pub(crate) fn set_marks_on_focus_within_chain(document: NodeRef, marked: bool) {
    for_each_node_focus_within_holds_on(document, |node| {
        if let Some(core) = node.element_core() {
            core.set_state_flag(ELEMENT_STATE_MARKED_ON_FOCUS_WITHIN_CHAIN, marked);
        }
        true
    });
}

/// Whether `:valid`, `:invalid`, `:user-valid` or `:user-invalid` can hold of `element`.
pub(crate) fn can_have_validity(element: NodeRef) -> bool {
    is_form_associated_element(element)
        || is(element, NodeClassId::HTMLFormElement)
        || is(element, NodeClassId::HTMLFieldSetElement)
}

/// Which groups of states the kind of `element` can be in, as QUESTIONS_* bits.
pub(crate) fn state_questions(element: NodeRef) -> u8 {
    let mut questions = 0;
    let class = element.class_id();
    if is_form_associated_element(element)
        || class.is_a(NodeClassId::HTMLOptionElement)
        || class.is_a(NodeClassId::HTMLOptGroupElement)
        || class.is_a(NodeClassId::HTMLFormElement)
        || class.is_a(NodeClassId::HTMLProgressElement)
        || class.is_a(NodeClassId::HTMLDetailsElement)
        || class.is_a(NodeClassId::HTMLDialogElement)
    {
        questions |= QUESTIONS_CONTROL;
    }
    if is_link_kind(element) {
        questions |= QUESTIONS_LINK;
    }
    if class.is_a(NodeClassId::HTMLMediaElement) {
        questions |= QUESTIONS_MEDIA;
    }
    if class.is_a(NodeClassId::HTMLMeterElement) {
        questions |= QUESTIONS_METER;
    }
    questions
}

/// Whether `element` satisfies its constraints, for `:valid` and `:invalid`.
pub(crate) fn validity_state(main_thread: &mut MainThread<'_>, element: NodeRef) -> ValidityState {
    if is_form_associated_element(element) && is_candidate_for_constraint_validation(main_thread, element) {
        return if satisfies_its_constraints(main_thread, element) {
            ValidityState::Valid
        } else {
            ValidityState::Invalid
        };
    }

    let is_form = is(element, NodeClassId::HTMLFormElement);
    if !is_form && !is(element, NodeClassId::HTMLFieldSetElement) {
        return ValidityState::NotApplicable;
    }

    let is_invalid = |main_thread: &mut MainThread<'_>, candidate: NodeRef| {
        is_candidate_for_constraint_validation(main_thread, candidate)
            && !satisfies_its_constraints(main_thread, candidate)
    };
    let has_invalid_elements = if is_form {
        associated_elements(element)
            .is_some_and(|elements| (0..elements.len()).any(|index| is_invalid(main_thread, elements.get(index))))
    } else {
        element
            .descendants()
            .any(|node| node.is_element() && is_form_associated_element(node) && is_invalid(main_thread, node))
    };
    if has_invalid_elements {
        ValidityState::Invalid
    } else {
        ValidityState::Valid
    }
}

/// https://html.spec.whatwg.org/multipage/semantics-other.html#selector-user-valid
/// https://html.spec.whatwg.org/multipage/semantics-other.html#selector-user-invalid
pub(crate) fn user_validity_state(main_thread: &mut MainThread<'_>, element: NodeRef) -> ValidityState {
    let user_validity = if is(element, NodeClassId::HTMLInputElement) || is(element, NodeClassId::HTMLTextAreaElement) {
        text_control_core(&element).has(TEXT_CONTROL_USER_VALIDITY)
    } else if is(element, NodeClassId::HTMLSelectElement) {
        has_flag(element, SELECT_USER_VALIDITY)
    } else {
        return ValidityState::NotApplicable;
    };
    if !user_validity || !is_candidate_for_constraint_validation(main_thread, element) {
        return ValidityState::NotApplicable;
    }
    if satisfies_its_constraints(main_thread, element) {
        ValidityState::Valid
    } else {
        ValidityState::Invalid
    }
}

/// https://html.spec.whatwg.org/multipage/semantics-other.html#selector-in-range
/// https://html.spec.whatwg.org/multipage/semantics-other.html#selector-out-of-range
pub(crate) fn element_range_state(main_thread: &mut MainThread<'_>, element: NodeRef) -> InputRangeState {
    // The :in-range pseudo-class must match all elements that are candidates for constraint validation, have range
    // limitations, and that are neither suffering from an underflow nor suffering from an overflow.
    // The :out-of-range pseudo-class must match all elements that are candidates for constraint validation, have range
    // limitations, and that are either suffering from an underflow or suffering from an overflow.
    if !is(element, NodeClassId::HTMLInputElement) || !is_candidate_for_constraint_validation(main_thread, element) {
        return InputRangeState::NoRangeLimitations;
    }
    range_state(main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/semantics-other.html#selector-optional
/// https://html.spec.whatwg.org/multipage/semantics-other.html#selector-required
pub(crate) fn required_state(main_thread: &MainThread<'_>, element: NodeRef) -> RequiredState {
    let required_or_optional = || {
        if has(main_thread, element, ak::fly_string_raw!("required")) {
            RequiredState::Required
        } else {
            RequiredState::Optional
        }
    };
    if is(element, NodeClassId::HTMLInputElement) {
        let state = type_state(element);
        if facts(state) & INPUT_FACT_REQUIRED_APPLIES != 0 {
            return required_or_optional();
        }
        // AD-HOC: Other browsers also match :optional for hidden inputs.
        return if state == INPUT_TYPE_STATE_HIDDEN {
            RequiredState::Optional
        } else {
            RequiredState::NotApplicable
        };
    }
    if is(element, NodeClassId::HTMLSelectElement) || is(element, NodeClassId::HTMLTextAreaElement) {
        return required_or_optional();
    }
    RequiredState::NotApplicable
}

#[inline(always)]
fn bit(fact: FfiStateFact) -> u64 {
    1 << fact as u8
}

/// The states an arriving element is in, as bits by state fact, but for those C++ answers: `:target` and
/// `:picture-in-picture` always, and those the returned ARRIVAL_ASKS_* bits ask for. `:hover` is left out, as the
/// engine's hover chain holds it. The local link and validity states are left out where the selectors are known not to
/// test them, which the returned bits have C++ note.
pub(crate) fn arrival_states(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    local_link_is_known_untested: bool,
    validity_is_known_untested: bool,
) -> (u64, u8) {
    let mut states = 0;
    let mut asks = 0;
    let mut set = |fact: FfiStateFact, holds: bool| {
        if holds {
            states |= bit(fact);
        }
    };
    let mut questions = state_questions(element);

    set(FfiStateFact::Active, is_being_activated(element));
    set(FfiStateFact::Defined, custom_element_state(element).is_defined());
    set(FfiStateFact::Focus, has_the_focus(element));
    if is_focused(element) {
        asks |= ARRIVAL_ASKS_FOCUS_VISIBLE;
    }
    set(FfiStateFact::Fullscreen, is_fullscreen(element));
    set(FfiStateFact::Modal, is_modal(element));
    set(FfiStateFact::PopoverOpen, popover_is_open(main_thread, element));
    set(
        FfiStateFact::FocusWithin,
        element
            .element_core()
            .is_some_and(|core| core.has_state_flag(ELEMENT_STATE_MARKED_ON_FOCUS_WITHIN_CHAIN)),
    );

    // A custom element's definition says whether it's form-associated, and elements of one name can differ in that.
    let has_definition = custom_element_definition(element).is_some();
    if has_definition {
        questions |= QUESTIONS_CONTROL;
    }
    let is_control = questions & QUESTIONS_CONTROL != 0;

    // Checking for a disabled fieldset can walk all the way to the root. For inputs and
    // textareas :read-write asks the same question as :enabled and :disabled.
    let disabled = is_control && is_actually_disabled(main_thread, element);

    // Read-write is what the editing hosts answer, so it is asked of everything too.
    let read_write = (is_control || may_be_editable_or_editing_host(main_thread, element))
        && matches_read_write(main_thread, element, || disabled);
    set(FfiStateFact::ReadWrite, read_write);
    set(FfiStateFact::ReadOnly, !read_write);

    if questions & QUESTIONS_LINK != 0 {
        let is_link = matches_link(main_thread, element);
        let is_visited = matches_visited();
        set(FfiStateFact::Link, is_link);
        set(FfiStateFact::Visited, is_visited);
        set(FfiStateFact::AnyLink, is_link || is_visited);
        if is_link && local_link_is_known_untested {
            asks |= ARRIVAL_ASKS_NOTE_LOCAL_LINK_WITHHELD;
        } else if is_link || is_visited {
            asks |= ARRIVAL_ASKS_LOCAL_LINK;
        }
    }

    let ask_validity = !(is_control && can_have_validity(element) && validity_is_known_untested);
    if !ask_validity {
        asks |= ARRIVAL_ASKS_NOTE_VALIDITY_WITHHELD;
    }
    if is_control {
        let checked = matches_checked(element);
        set(FfiStateFact::Checked, checked == Some(true));
        set(FfiStateFact::Unchecked, checked == Some(false));
        set(FfiStateFact::Disabled, disabled);
        set(FfiStateFact::Enabled, !disabled && can_match_enabled(element));
        set(FfiStateFact::Indeterminate, matches_indeterminate(main_thread, element));
        set(FfiStateFact::Open, matches_open(main_thread, element));
        set(
            FfiStateFact::PlaceholderShown,
            matches_placeholder_shown(main_thread, element),
        );

        let form_associated = is_form_associated_element(element);
        if form_associated || is(element, NodeClassId::HTMLOptionElement) {
            set(FfiStateFact::Default, is_default(main_thread, element));
        }

        if form_associated {
            let required = required_state(main_thread, element);
            set(FfiStateFact::Required, required == RequiredState::Required);
            set(FfiStateFact::Optional, required == RequiredState::Optional);

            if ask_validity {
                let user_validity = user_validity_state(main_thread, element);
                set(FfiStateFact::UserValid, user_validity == ValidityState::Valid);
                set(FfiStateFact::UserInvalid, user_validity == ValidityState::Invalid);
            }
        }

        if ask_validity && can_have_validity(element) {
            let validity = validity_state(main_thread, element);
            set(FfiStateFact::Valid, validity == ValidityState::Valid);
            set(FfiStateFact::Invalid, validity == ValidityState::Invalid);
        }

        if ask_validity && is(element, NodeClassId::HTMLInputElement) {
            let range = element_range_state(main_thread, element);
            set(FfiStateFact::InRange, range == InputRangeState::InRange);
            set(FfiStateFact::OutOfRange, range == InputRangeState::OutOfRange);
        }
    }

    if questions & QUESTIONS_MEDIA != 0 {
        asks |= ARRIVAL_ASKS_MEDIA_STATES;
    }

    if questions & QUESTIONS_METER != 0 {
        let meter = meter_values(main_thread, element);
        set(
            FfiStateFact::EvenLessGoodValue,
            meter.value_state == MeterValueState::EvenLessGood,
        );
        set(FfiStateFact::HighValue, meter.actual > meter.high);
        set(FfiStateFact::LowValue, meter.actual < meter.low);
        set(
            FfiStateFact::OptimalValue,
            meter.value_state == MeterValueState::Optimal,
        );
        set(
            FfiStateFact::SuboptimalValue,
            meter.value_state == MeterValueState::Suboptimal,
        );
    }

    (states, asks)
}

/// Whether one boolean pseudo-class holds on `element` right now.
///
/// The match is exhaustive over the state facts, so a pseudo-class cannot be added without deciding whether it is a
/// fact an element carries.
pub(crate) fn element_matches_state(main_thread: &MainThread<'_>, element: NodeRef, fact: StateFact) -> bool {
    let mut owned = main_thread_of(main_thread);
    let main_thread = &mut owned;
    match fact {
        StateFact::Active => is_being_activated(element),
        StateFact::Defined => custom_element_state(element).is_defined(),
        StateFact::Focus => has_the_focus(element),
        StateFact::FocusVisible => is_focused(element) && cpp_state(element, fact),
        StateFact::Fullscreen => is_fullscreen(element),
        StateFact::Modal => is_modal(element),
        StateFact::PopoverOpen => popover_is_open(main_thread, element),
        StateFact::Checked => matches_checked(element) == Some(true),
        StateFact::Unchecked => matches_checked(element) == Some(false),
        StateFact::Disabled => is_actually_disabled(main_thread, element),
        StateFact::Enabled => can_match_enabled(element) && !is_actually_disabled(main_thread, element),
        StateFact::Indeterminate => matches_indeterminate(main_thread, element),
        StateFact::Open => matches_open(main_thread, element),
        StateFact::PlaceholderShown => matches_placeholder_shown(main_thread, element),
        StateFact::EvenLessGoodValue
        | StateFact::HighValue
        | StateFact::LowValue
        | StateFact::OptimalValue
        | StateFact::SuboptimalValue => {
            if !is(element, NodeClassId::HTMLMeterElement) {
                return false;
            }
            let meter = meter_values(main_thread, element);
            match fact {
                StateFact::EvenLessGoodValue => meter.value_state == MeterValueState::EvenLessGood,
                StateFact::HighValue => meter.actual > meter.high,
                StateFact::LowValue => meter.actual < meter.low,
                StateFact::OptimalValue => meter.value_state == MeterValueState::Optimal,
                _ => meter.value_state == MeterValueState::Suboptimal,
            }
        }
        StateFact::AnyLink => matches_link(main_thread, element) || matches_visited(),
        StateFact::Default => is_default(main_thread, element),
        StateFact::FocusWithin => matches_focus_within(element),
        StateFact::InRange => element_range_state(main_thread, element) == InputRangeState::InRange,
        StateFact::OutOfRange => element_range_state(main_thread, element) == InputRangeState::OutOfRange,
        StateFact::Invalid => validity_state(main_thread, element) == ValidityState::Invalid,
        StateFact::Valid => validity_state(main_thread, element) == ValidityState::Valid,
        StateFact::Link => matches_link(main_thread, element),
        StateFact::Optional => required_state(main_thread, element) == RequiredState::Optional,
        StateFact::Required => required_state(main_thread, element) == RequiredState::Required,
        StateFact::ReadOnly | StateFact::ReadWrite => {
            let read_write =
                matches_read_write(main_thread, element, || is_disabled_form_control(main_thread, element));
            read_write == matches!(fact, StateFact::ReadWrite)
        }
        StateFact::UserInvalid => user_validity_state(main_thread, element) == ValidityState::Invalid,
        StateFact::UserValid => user_validity_state(main_thread, element) == ValidityState::Valid,
        StateFact::Visited => matches_visited(),
        StateFact::Hover
        | StateFact::LocalLink
        | StateFact::Target
        | StateFact::PictureInPicture
        | StateFact::Buffering
        | StateFact::Muted
        | StateFact::Paused
        | StateFact::Playing
        | StateFact::Seeking
        | StateFact::Stalled => cpp_state(element, fact),
        // FIXME: Nothing autofills yet, and volume is never locked, so no element is ever in these states.
        StateFact::Autofill | StateFact::VolumeLocked => false,
    }
}

/// Whether `element` is in the state `fact`, by its `FfiStateFact` value, for C++.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn style_engine_element_matches_state(element: &NodeCell, fact: FfiStateFact) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (main_thread, element) = unsafe { main_thread_and_node(element) };
    element_matches_state(&main_thread, element, StateFact::ALL[fact as usize])
}
