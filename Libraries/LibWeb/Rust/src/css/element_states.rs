/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The boolean pseudo-classes an element is in, as the style engine publishes them as facts and the matchers ask them.

use crate::css::style::bridge::FfiStateFact;
use crate::css::style::dom_inputs::record_element_state_changed;
use crate::css::style::input_types::StateFact;
use crate::css::style::presentational_hints::republish_presentational_hints;
use crate::dom::editability::{is_editable_or_editing_host_even_if_inert, may_be_editable_or_editing_host};
use crate::dom::element::{as_element, custom_element_state};
use crate::dom::element_core::{
    ELEMENT_EXTRA_FULLSCREEN, ELEMENT_STATE_BEING_ACTIVATED, ELEMENT_STATE_MARKED_ON_FOCUS_WITHIN_CHAIN,
    INPUT_TYPE_STATE_CHECKBOX, INPUT_TYPE_STATE_HIDDEN, INPUT_TYPE_STATE_RADIO_BUTTON,
};
use crate::dom::layout_invalidation::set_needs_repaint;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::flat_tree_parent;
use crate::dom::strings::StringField;
use crate::dom::top_layer::rendered_in_top_layer;
use crate::dom::view_transition_tree::has_active_view_transition;
use crate::html::body::{has_link_color_hints, has_link_colors};
use crate::html::constraint_validation::{is_candidate_for_constraint_validation, satisfies_its_constraints};
use crate::html::dialog;
use crate::html::focus::{focused_area, should_indicate_focus};
use crate::html::form_controls::{
    is_actually_disabled, is_disabled_form_control, is_submit_button, push_form_control_paint_facts,
};
use crate::html::form_owner::{associated_elements, default_button, form_owner, is_form_associated_element};
use crate::html::gauges::{MeterValueState, meter_values};
use crate::html::hyperlink::href_value;
use crate::html::input::{InputRangeState, range_state};
use crate::html::input_state::{
    INPUT_FACT_CHECKED_APPLIES, INPUT_FACT_PLACEHOLDER_APPLIES, INPUT_FACT_READONLY_APPLIES,
    INPUT_FACT_REQUIRED_APPLIES, facts, supports_a_picker, type_state,
};
use crate::html::label;
use crate::html::media::{MEDIA_MUTED, MEDIA_SEEKING, media_core};
use crate::html::navigable::urls_equal_excluding_fragments;
use crate::html::option::selectedness;
use crate::html::presentational_hints::has_attribute;
use crate::html::select::{SELECT_IS_OPEN, SELECT_USER_VALIDITY, has_flag, renders_as_list_box};
use crate::html::text_control::{
    INPUT_CHECKED, INPUT_INDETERMINATE, INPUT_PICKER_IS_OPEN, TEXT_CONTROL_USER_VALIDITY, relevant_value_length,
    text_control_core, text_node,
};
use crate::render_state::DocumentHost;
use crate::stage::MainThread;
use liburl_rust::url::ExcludeFragment;

crate::stage::main_thread_ffi_entries!(without_host);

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
    is_editable_or_editing_host_even_if_inert(main_thread, element)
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

/// Whether `element` matches `:-libweb-list-box`, which only the user agent style sheet can use.
fn matches_list_box(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    is(element, NodeClassId::HTMLSelectElement) && renders_as_list_box(main_thread, element)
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
    if is(element, NodeClassId::HTMLInputElement) {
        return facts(type_state(element)) & INPUT_FACT_PLACEHOLDER_APPLIES != 0
            && has(main_thread, element, ak::fly_string_raw!("placeholder"))
            && relevant_value_length(main_thread, element) == 0;
    }
    // - textarea elements that have a placeholder attribute whose value is currently being presented to the user.
    if is(element, NodeClassId::HTMLTextAreaElement) && has(main_thread, element, ak::fly_string_raw!("placeholder")) {
        return text_node(&element).is_some_and(|text| text.read(main_thread).data().units().is_empty());
    }
    false
}

/// https://html.spec.whatwg.org/multipage/semantics-other.html#selector-link
pub(crate) fn matches_link(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    // All a elements that have an href attribute, and all area elements that have an href attribute, must match one of
    // :link and :visited.
    link_href(main_thread, element).is_some()
}

/// The href of the link that `element` is, or none if it is no link.
pub(crate) fn link_href<'a>(main_thread: &'a MainThread<'_>, element: NodeRef) -> Option<&'a StringField> {
    is_link_kind(element)
        .then(|| href_value(main_thread, element))
        .flatten()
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
pub(crate) fn matches_visited() -> bool {
    false
}

/// https://drafts.csswg.org/selectors-4/#local-link-pseudo
fn matches_local_link(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    // The :local-link pseudo-class allows authors to style hyperlinks based on the users current location
    // within a site. It represents an element that is the source anchor of a hyperlink whose target’s
    // absolute URL matches the element’s own document URL. If the hyperlink’s target includes a fragment
    // URL, then the fragment URL of the current URL must also match; if it does not, then the fragment
    // URL portion of the current URL is not taken into account in the comparison.
    let document = element.document();
    let Some(target_url) =
        link_href(main_thread, element).and_then(|href| document.document_object().encoding_parse_url(href.units()))
    else {
        return false;
    };
    let document_url = document.document_core().url.get();
    if target_url.fragment().is_some() {
        return document_url.serialize(ExcludeFragment::No) == target_url.serialize(ExcludeFragment::No);
    }
    urls_equal_excluding_fragments(&document_url, &target_url)
}

/// https://drafts.csswg.org/selectors-4/#useraction-pseudos
fn matches_hover(element: NodeRef) -> bool {
    // NB: Match the top layer boundary used by the style engine's hover chain.
    let mut is_hovered = false;
    let mut current = element.document().document_core().hovered_node();
    while let Some(node) = current {
        if !node.is_connected() {
            return false;
        }
        is_hovered |= node == element;
        if node.is_document() || (node.is_element() && rendered_in_top_layer(node)) {
            return is_hovered;
        }
        current = flat_tree_parent(node);
    }
    false
}

/// Whether the state `fact` of media elements holds on `element`.
fn matches_media_state(element: NodeRef, fact: StateFact) -> bool {
    if !is(element, NodeClassId::HTMLMediaElement) {
        return false;
    }
    let media = media_core(&element);
    match fact {
        StateFact::Buffering => media.blocked(),
        StateFact::Muted => media.has(MEDIA_MUTED),
        StateFact::Paused => media.paused(),
        // :playing tracks the paused attribute alone: it flips synchronously on play() and load(), and does not require
        // a playable media resource.
        StateFact::Playing => !media.paused(),
        StateFact::Seeking => media.has(MEDIA_SEEKING),
        // FIXME: Implement stall timeout. https://html.spec.whatwg.org/multipage/media.html#stall-timeout
        _ => false,
    }
}

fn is_default(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    if is(element, NodeClassId::HTMLInputElement) && facts(type_state(element)) & INPUT_FACT_CHECKED_APPLIES != 0 {
        return has(main_thread, element, ak::fly_string_raw!("checked"));
    }
    if is(element, NodeClassId::HTMLOptionElement) {
        return has(main_thread, element, ak::fly_string_raw!("selected"));
    }
    is_form_associated_element(element)
        && form_owner(element)
            .is_some_and(|form| is_submit_button(main_thread, element) && default_button(form) == Some(element))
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

pub(crate) fn is_being_activated(element: NodeRef) -> bool {
    element
        .element_core()
        .is_some_and(|core| core.has_state_flag(ELEMENT_STATE_BEING_ACTIVATED))
}

/// Publishes the states of `element` that follow from whether it is a link, and to where, which changed.
pub(crate) fn hyperlink_state_changed(main_thread: &mut MainThread<'_>, element: NodeRef) {
    if !element.is_connected() {
        return;
    }
    let is_link = matches_link(main_thread, element);
    let is_visited = matches_visited();
    record_element_state_changed(element, FfiStateFact::Link, is_link);
    record_element_state_changed(element, FfiStateFact::AnyLink, is_link || is_visited);
    record_element_state_changed(
        element,
        FfiStateFact::LocalLink,
        matches_local_link(main_thread, element),
    );
    record_element_state_changed(element, FfiStateFact::Visited, is_visited);
    // The body's link colors are hints on the element by the link state it is now in.
    if has_link_colors(element.document()) {
        republish_presentational_hints(main_thread, element);
    }
}

/// https://html.spec.whatwg.org/multipage/semantics-other.html#selector-active
pub(crate) fn set_being_activated(main_thread: &mut MainThread<'_>, element: NodeRef, active: bool) {
    if is_being_activated(element) != active {
        if let Some(core) = element.element_core() {
            core.set_state_flag(ELEMENT_STATE_BEING_ACTIVATED, active);
        }
        record_element_state_changed(element, FfiStateFact::Active, active);
        // The body's alink colour is a hint on an active link.
        if has_link_color_hints(main_thread, element) {
            republish_presentational_hints(main_thread, element);
        }
    }

    // NB: A checkbox and a radio button show that they are being activated.
    if is(element, NodeClassId::HTMLInputElement)
        && matches!(
            type_state(element),
            INPUT_TYPE_STATE_CHECKBOX | INPUT_TYPE_STATE_RADIO_BUTTON
        )
    {
        push_form_control_paint_facts(main_thread, element);
        set_needs_repaint(main_thread, element);
    }

    // NB: A label element is being activated together with its labeled control.
    if is(element, NodeClassId::HTMLLabelElement)
        && let Some(labeled_control) = label::control(main_thread, element)
    {
        set_being_activated(main_thread, labeled_control, active);
    }
}

/// Sets whether `node` and its ancestors in the flat tree are being activated, up to the first in the top layer.
/// https://drafts.csswg.org/selectors-4/#useraction-pseudos
pub(crate) fn set_node_and_ancestors_being_activated(
    main_thread: &mut MainThread<'_>,
    node: Option<NodeRef>,
    active: bool,
) {
    let mut current = node;
    while let Some(node) = current {
        if node.is_element() {
            set_being_activated(main_thread, node, active);
            if rendered_in_top_layer(node) {
                break;
            }
        }
        current = flat_tree_parent(node);
    }
}

/// https://html.spec.whatwg.org/multipage/semantics-other.html#selector-focus
fn has_the_focus(element: NodeRef, focused_area: Option<NodeRef>) -> bool {
    elements_that_have_the_focus(focused_area).any(|focused| focused == element)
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

/// https://drafts.csswg.org/selectors-4/#useraction-pseudos
/// Specifically, if these match on a given element, they also match on the element's flat tree ancestors, up to and
/// including the first top layer element or the root element, whichever is encountered first.
pub(super) fn focus_within_chain(start: Option<NodeRef>) -> impl Iterator<Item = NodeRef> {
    // OPTIMIZATION: Only look up the flat tree parent if the caller continues the walk.
    let mut node = start;
    start.into_iter().chain(std::iter::from_fn(move || {
        let current = node?;
        if rendered_in_top_layer(current) {
            return None;
        }
        node = flat_tree_parent(current);
        node
    }))
}

pub(super) fn matches_focus_within(element: NodeRef) -> bool {
    focus_within_chain(focused_area(element.document())).any(|node| node == element)
}

/// Marks the elements `:focus-within` holds on in `document`, or takes the marks off, which the arrivals of a subtree
/// read in place of walking the chain for each element.
pub(crate) fn set_marks_on_focus_within_chain(document: NodeRef, marked: bool) {
    for node in focus_within_chain(focused_area(document)) {
        if let Some(core) = node.element_core() {
            core.set_state_flag(ELEMENT_STATE_MARKED_ON_FOCUS_WITHIN_CHAIN, marked);
        }
    }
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

/// The states an arriving element is in, as bits by state fact. `:hover` is left out, as the engine's hover chain holds
/// it. The local link and validity states are left out where the selectors are known not to test them, which is noted.
pub(crate) fn arrival_states(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    host: &DocumentHost,
    focused: bool,
) -> u64 {
    let mut states = 0;
    let mut set = |fact: FfiStateFact, holds: bool| {
        if holds {
            states |= bit(fact);
        }
    };

    let document = element.document();
    let document = document.document_core();
    set(FfiStateFact::Target, document.target_element() == Some(element));
    set(
        FfiStateFact::PictureInPicture,
        document.picture_in_picture_element() == Some(element),
    );
    set(FfiStateFact::Active, is_being_activated(element));
    set(FfiStateFact::ActiveViewTransition, has_active_view_transition(element));
    set(FfiStateFact::Defined, custom_element_state(element).is_defined());
    set(FfiStateFact::Focus, focused);
    set(
        FfiStateFact::FocusVisible,
        focused && focused_area(element.document()) == Some(element) && should_indicate_focus(main_thread, element),
    );
    set(FfiStateFact::Fullscreen, is_fullscreen(element));
    set(FfiStateFact::Modal, is_modal(element));
    set(FfiStateFact::PopoverOpen, popover_is_open(main_thread, element));
    set(
        FfiStateFact::FocusWithin,
        element
            .element_core()
            .is_some_and(|core| core.has_state_flag(ELEMENT_STATE_MARKED_ON_FOCUS_WITHIN_CHAIN)),
    );

    // The form association test includes form-associated custom elements. Other custom
    // elements only need the states of their built-in kind and the usual editability check.
    let class = element.class_id();
    let form_associated = is_form_associated_element(element);
    let is_control = form_associated
        || class.is_a(NodeClassId::HTMLOptionElement)
        || class.is_a(NodeClassId::HTMLOptGroupElement)
        || class.is_a(NodeClassId::HTMLFormElement)
        || class.is_a(NodeClassId::HTMLProgressElement)
        || class.is_a(NodeClassId::HTMLDetailsElement)
        || class.is_a(NodeClassId::HTMLDialogElement);
    let disabled = is_control && is_actually_disabled(main_thread, element);

    // Read-write is what the editing hosts answer, so it is asked of everything too.
    let read_write = (is_control || may_be_editable_or_editing_host(main_thread, element))
        && matches_read_write(main_thread, element, || disabled);
    set(FfiStateFact::ReadWrite, read_write);
    set(FfiStateFact::ReadOnly, !read_write);

    if is_link_kind(element) {
        let is_link = matches_link(main_thread, element);
        let is_visited = matches_visited();
        set(FfiStateFact::Link, is_link);
        set(FfiStateFact::Visited, is_visited);
        set(FfiStateFact::AnyLink, is_link || is_visited);
        if is_link && host.known_selectors_test_local_link() == Some(false) {
            host.engine_memo().local_link_state_is_withheld.set(true);
        } else if is_link || is_visited {
            set(FfiStateFact::LocalLink, matches_local_link(main_thread, element));
        }
    }

    if is_control {
        let can_have_validity =
            form_associated || class.is_a(NodeClassId::HTMLFormElement) || class.is_a(NodeClassId::HTMLFieldSetElement);
        let ask_validity = !(can_have_validity && host.known_selectors_test_validity() == Some(false));
        if !ask_validity {
            host.engine_memo().validity_state_is_withheld.set(true);
        }

        let checked = matches_checked(element);
        set(FfiStateFact::Checked, checked == Some(true));
        set(FfiStateFact::Unchecked, checked == Some(false));
        set(FfiStateFact::Disabled, disabled);
        set(FfiStateFact::Enabled, !disabled && can_match_enabled(element));
        set(FfiStateFact::Indeterminate, matches_indeterminate(main_thread, element));
        set(FfiStateFact::Open, matches_open(main_thread, element));
        set(FfiStateFact::LibwebListBox, matches_list_box(main_thread, element));
        set(
            FfiStateFact::PlaceholderShown,
            matches_placeholder_shown(main_thread, element),
        );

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

        if ask_validity && can_have_validity {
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

    if class.is_a(NodeClassId::HTMLMediaElement) {
        for (fact, state) in [
            (FfiStateFact::Buffering, StateFact::Buffering),
            (FfiStateFact::Muted, StateFact::Muted),
            (FfiStateFact::Paused, StateFact::Paused),
            (FfiStateFact::Playing, StateFact::Playing),
            (FfiStateFact::Seeking, StateFact::Seeking),
            (FfiStateFact::Stalled, StateFact::Stalled),
        ] {
            set(fact, matches_media_state(element, state));
        }
    }

    if class.is_a(NodeClassId::HTMLMeterElement) {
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

    states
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
        StateFact::ActiveViewTransition => has_active_view_transition(element),
        StateFact::Defined => custom_element_state(element).is_defined(),
        StateFact::Focus => has_the_focus(element, focused_area(element.document())),
        StateFact::FocusVisible => {
            focused_area(element.document()) == Some(element) && should_indicate_focus(main_thread, element)
        }
        StateFact::Fullscreen => is_fullscreen(element),
        StateFact::Modal => is_modal(element),
        StateFact::PopoverOpen => popover_is_open(main_thread, element),
        StateFact::Checked => matches_checked(element) == Some(true),
        StateFact::Unchecked => matches_checked(element) == Some(false),
        StateFact::Disabled => is_actually_disabled(main_thread, element),
        StateFact::Enabled => can_match_enabled(element) && !is_actually_disabled(main_thread, element),
        StateFact::Indeterminate => matches_indeterminate(main_thread, element),
        StateFact::Open => matches_open(main_thread, element),
        StateFact::LibwebListBox => matches_list_box(main_thread, element),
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
        StateFact::Hover => matches_hover(element),
        StateFact::LocalLink => matches_local_link(main_thread, element),
        StateFact::Target => element.document().document_core().target_element() == Some(element),
        StateFact::PictureInPicture => element.document().document_core().picture_in_picture_element() == Some(element),
        StateFact::Buffering
        | StateFact::Muted
        | StateFact::Paused
        | StateFact::Playing
        | StateFact::Seeking
        | StateFact::Stalled => matches_media_state(element, fact),
        // FIXME: Nothing autofills yet, and volume is never locked, so no element is ever in these states.
        StateFact::Autofill | StateFact::VolumeLocked => false,
    }
}
