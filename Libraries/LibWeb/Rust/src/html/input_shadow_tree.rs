/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The internal shadow tree of input elements: the editor of a text input with its placeholder, the clear button of a
//! search field, the stepper buttons of a number input, the date and time fields with their picker indicator, the label
//! of a button, the swatch of a color input, the track, the thumb and the ticks of a range input, the alternative text of
//! an image button, and the button and the label of a file input. C++ keeps the event listeners of the buttons.
//!
//! The element keeps the parts of the tree of a text input in its payload, see html/html_input_element.rs, and the other
//! parts of these trees in its InputExtras.

use crate::css::computed_value_views::ComputedValuesView;
use crate::css::css_enums;
use crate::css::selector::PseudoElementType;
use crate::css::state_invalidation::invalidate_after_validity_change;
use crate::css::state_invalidation::record_current_state;
use crate::css::style::computed_style_read::is_in_display_none_subtree;
use crate::css::style::input_types::StateFact;
use crate::css::style::replaced_content::record_replaced_content_input;
use crate::css::style::sheet_input::flush_deferred_style_change_event;
use crate::dom::pre_insert::append;
use crate::dom::pseudo_element::set_associated_shadow_host_pseudo_element;
use crate::dom::shadow_root::create_user_agent_shadow_root;
use crate::dom::shadow_root::needs_user_agent_shadow_root;
use crate::dom::shadow_root::remove_shadow_root;
use libgc_api::Trace;

use crate::css::property_metadata::property_id;
use crate::css::style::element_facts::{ELEMENT_FACTS_BOX_KIND, record_element_facts};
use crate::dom::cssom_view::element_scroll_offset;
use crate::dom::dispatch::{ListenerSteps, listen_for_events};
use crate::dom::element::{Element, as_element, set_inline_style_property};
use crate::dom::element_core::INPUT_TYPE_STATE_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_CHECKBOX;
use crate::dom::element_core::INPUT_TYPE_STATE_COLOR;
use crate::dom::element_core::INPUT_TYPE_STATE_FILE_UPLOAD;
use crate::dom::element_core::INPUT_TYPE_STATE_HIDDEN;
use crate::dom::element_core::INPUT_TYPE_STATE_IMAGE_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_NUMBER;
use crate::dom::element_core::INPUT_TYPE_STATE_PASSWORD;
use crate::dom::element_core::INPUT_TYPE_STATE_RADIO_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_RANGE;
use crate::dom::element_core::INPUT_TYPE_STATE_RESET_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_SEARCH;
use crate::dom::element_core::INPUT_TYPE_STATE_SUBMIT_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_TIME;
use crate::dom::element_factory;
use crate::dom::element_factory::CreatedElementName;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeMember;
use crate::dom::node_interface::string_replace_all;
use crate::dom::node_objects::create_text;
use crate::dom::node_ref::NodeRef;
use crate::dom::pre_insert::PreInsertValidity;
use crate::dom::pre_insert::pre_insert;
use crate::dom::queries::containing_shadow_root;
use crate::dom::remove::remove;
use crate::dom::replace::replace_all_collecting;
use crate::dom::rooted_nodes::with_rooted_node_list;
use crate::dom::rooted_nodes::with_rooted_nodes;
use crate::dom::strings::BorrowedString;
use crate::dom::strings::StringField;
use crate::dom::strings::units_equal;
use crate::dom::strings::units_equal_ascii;
use crate::html::data_list_suggestions::close_data_list_suggestions;
use crate::html::data_list_suggestions::show_data_list_suggestions;
use crate::html::date_time_fields;
use crate::html::file_input;
use crate::html::focus::focused_area;
use crate::html::form_controls::is_disabled_form_control;
use crate::html::form_controls::non_negative_attribute;
use crate::html::html_element::remove_attribute;
use crate::html::html_element::set_attribute_value;
use crate::html::html_input_element::TextInputParts;
use crate::html::html_input_element::input_payload;
use crate::html::image_provider::shared_resource_request_is_pending;
use crate::html::image_provider::shown_image_data;
use crate::html::input;
use crate::html::input_activation::show_the_picker_if_applicable;
use crate::html::input_extras::ensure_input_extras;
use crate::html::input_extras::input_extras;
use crate::html::input_interaction::{commit_pending_changes, step_for_user_interaction};
use crate::html::input_state::INPUT_FACT_DATA_LIST_SUGGESTIONS;
use crate::html::input_state::INPUT_FACT_HAS_DATE_PICKER;
use crate::html::input_state::INPUT_FACT_HAS_SELECTABLE_TEXT;
use crate::html::input_state::INPUT_FACT_MAXLENGTH_APPLIES;
use crate::html::input_state::INPUT_FACT_PLACEHOLDER_APPLIES;
use crate::html::input_state::facts;
use crate::html::input_state::is_open;
use crate::html::input_state::sanitize_value;
use crate::html::input_state::supports_data_list_suggestions;
use crate::html::input_state::type_state;
use crate::html::input_state::value;
use crate::html::option;
use crate::html::presentational_hints::attribute;
use crate::html::presentational_hints::has_attribute;
use crate::html::text_control::SELECTION_DIRECTION_NONE;
use crate::html::text_control::SelectionSource;
use crate::html::text_control::relevant_value;
use crate::html::text_control::relevant_value_length;
use crate::html::text_control::relevant_value_was_changed;
use crate::html::text_control::set_text_node;
use crate::html::text_control::set_text_node_data;
use crate::html::text_control::set_the_selection_range;
use crate::html::text_control::text_control_core;
use crate::html::text_control::text_node;
use crate::stage::MainThread;
use crate::stage::MayRunScript;

/// The parts of the shadow tree of an input of another type than a text input, and the buttons of a text input, which the
/// element keeps in its InputExtras.
#[derive(Default, Trace)]
pub(crate) struct InputShadowParts {
    slider_runnable_track: NodeMember,
    slider_progress_element: NodeMember,
    slider_thumb_container: NodeMember,
    slider_thumb: NodeMember,
    slider_ticks_element: NodeMember,
    color_well_element: NodeMember,
    search_clear_button: NodeMember,
    up_button_element: NodeMember,
    down_button_element: NodeMember,
    image_button_alt_text_node: NodeMember,
    file_button: NodeMember,
    file_label: NodeMember,
}

fn text_input_parts(input: &NodeRef) -> &TextInputParts {
    &input_payload(input).text_input_parts
}

/// Whether `element` is the inner text element of the input that hosts its root, a user agent shadow root.
pub(crate) fn is_inner_editor_of_text_input(element: NodeRef) -> bool {
    let root = element.root();
    if !root.is_shadow_root() || !root.is_user_agent_internal_shadow_root() {
        return false;
    }
    let Some(input) = root
        .host()
        .filter(|host| host.class_id().is_a(NodeClassId::HTMLInputElement))
    else {
        return false;
    };
    inner_text_element(input) == Some(element)
}

/// The element of the shadow tree of `input` that its text is in, where it has made one.
pub(crate) fn inner_text_element(input: NodeRef) -> Option<NodeRef> {
    part(&text_input_parts(&input).inner_text_element)
}

fn shadow_parts<'a>(input: NodeRef) -> Option<&'a InputShadowParts> {
    input_extras(input).map(|extras| &extras.shadow_parts)
}

fn ensure_shadow_parts<'a>(main_thread: &mut MainThread<'_>, input: NodeRef) -> &'a InputShadowParts {
    &ensure_input_extras(main_thread, input).shadow_parts
}

fn part(member: &NodeMember) -> Option<NodeRef> {
    // SAFETY: The input traces the parts of its shadow tree, which keeps them alive.
    unsafe { NodeRef::from_member(member) }
}

/// The track and the thumb of the slider of `input`, if it is shown as one.
pub(crate) fn slider_track_and_thumb(input: NodeRef) -> Option<(NodeRef, NodeRef)> {
    let parts = shadow_parts(input)?;
    Some((part(&parts.slider_runnable_track)?, part(&parts.slider_thumb)?))
}

/// Whether `node` is the button that clears `input`, a search field, which is its ::-webkit-search-cancel-button.
pub(crate) fn is_search_clear_button(input: NodeRef, node: NodeRef) -> bool {
    shadow_parts(input).and_then(|parts| part(&parts.search_clear_button)) == Some(node)
}

fn set_part(member: &NodeMember, node: Option<NodeRef>) {
    member.set(node.map(NodeRef::pointer));
}

fn has_date_picker(input: NodeRef) -> bool {
    facts(type_state(input)) & INPUT_FACT_HAS_DATE_PICKER != 0
}

fn create_element(main_thread: &mut MayRunScript<'_>, input: NodeRef, name: CreatedElementName) -> NodeRef {
    element_factory::create_html_element(main_thread, input.document(), name)
}

/// A new element named `name`, with the attributes `attributes`.
fn create_element_with(
    main_thread: &mut MayRunScript<'_>,
    input: NodeRef,
    name: CreatedElementName,
    attributes: &[(BorrowedString<'static>, &str)],
) -> NodeRef {
    let element = create_element(main_thread, input, name);
    for (name, value) in attributes {
        set_attribute_value(main_thread, element, *name, ak::Utf16String::from_utf8(value));
    }
    element
}

/// A new div element with the style attribute `style`.
fn styled_div(main_thread: &mut MayRunScript<'_>, input: NodeRef, style: &str) -> NodeRef {
    create_element_with(
        main_thread,
        input,
        CreatedElementName::Div,
        &[(const { BorrowedString::constant("style") }, style)],
    )
}

fn associate(main_thread: &mut MainThread<'_>, element: NodeRef, pseudo_element: PseudoElementType) {
    set_associated_shadow_host_pseudo_element(main_thread, element, pseudo_element);
}

/// Gives `element` the style attribute `style`, where it has another. An absent attribute is an empty one.
pub(crate) fn set_style(main_thread: &mut MayRunScript<'_>, element: NodeRef, style: &str) {
    let current = attribute(as_element(main_thread, element), ak::fly_string_raw!("style"));
    if current.map_or(style.is_empty(), |current| units_equal_ascii(current.units(), style)) {
        return;
    }
    set_attribute_value(
        main_thread,
        element,
        const { BorrowedString::constant("style") },
        ak::Utf16String::from_utf8(style),
    );
}

/// An svg element with the style `style` and the view box `view_box`, holding a path that `fill` fills, with the style
/// `path_style` where given, and that `d` draws, appended to `parent`.
fn append_icon(
    main_thread: &mut MayRunScript<'_>,
    input: NodeRef,
    parent: NodeRef,
    (style, view_box): (&str, &str),
    path_style: Option<&str>,
    (fill, d): (&str, &str),
) {
    let icon = create_element_with(
        main_thread,
        input,
        CreatedElementName::Svg,
        &[
            (const { BorrowedString::constant("style") }, style),
            (
                const { BorrowedString::constant("xmlns") },
                "http://www.w3.org/2000/svg",
            ),
            (const { BorrowedString::constant("viewBox") }, view_box),
        ],
    );
    append(main_thread, parent, icon);
    let path = create_element_with(
        main_thread,
        input,
        CreatedElementName::SvgPath,
        &[(const { BorrowedString::constant("fill") }, fill)],
    );
    if let Some(path_style) = path_style {
        set_attribute_value(
            main_thread,
            path,
            const { BorrowedString::constant("style") },
            ak::Utf16String::from_utf8(path_style),
        );
    }
    set_attribute_value(
        main_thread,
        path,
        const { BorrowedString::constant("d") },
        ak::Utf16String::from_utf8(d),
    );
    append(main_thread, icon, path);
}

const STEPPER_BUTTON_STYLE_WHEN_VISIBLE: &str = "display: flex; flex: 1; align-items: center; justify-content: center; \
                                                 padding: 0 2px; border: none; background: none; color: GrayText; \
                                                 line-height: 0; cursor: default;";
const STEPPER_BUTTON_STYLE_WHEN_HIDDEN: &str = "display: none;";
const PLACEHOLDER_STYLE_WHEN_VISIBLE: &str = "display: block; width: 100%; min-height: 1lh; overflow: hidden; \
                                              text-overflow: inherit; white-space: nowrap; margin-inline-start: -100%; \
                                              pointer-events: none; user-select: none;";
const HIDDEN_TEXT_INPUT_DECORATION_STYLE: &str = "display: none;";

/// Has the text of `input` follow the text-overflow of the input or not, after its focus changed or it scrolled.
pub(crate) fn update_text_overflow(main_thread: &mut MayRunScript<'_>, input: NodeRef, is_focused: bool) {
    let Some(inner_text) = part(&text_input_parts(&input).inner_text_element) else {
        return;
    };
    // INTEROP: The text of an input that has the focus or is scrolled has no ellipsis in other engines.
    let shows_ellipsis = !is_focused && element_scroll_offset(inner_text).is_zero();
    let value = ak::Utf16String::from_utf8(if shows_ellipsis { "inherit" } else { "clip" });
    set_inline_style_property(main_thread, inner_text, property_id::TEXT_OVERFLOW, Some(&value));
}

/// Notes that `element` scrolled away from where it starts, or back there.
pub(crate) fn element_started_or_stopped_being_scrolled(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    let Some(input) = containing_shadow_root(element)
        .and_then(NodeRef::host)
        .filter(|host| host.class_id() == NodeClassId::HTMLInputElement)
    else {
        return;
    };
    if part(&text_input_parts(&input).inner_text_element) == Some(element) {
        let is_focused = focused_area(input.document()) == Some(input);
        update_text_overflow(main_thread, input, is_focused);
    }
}

/// Makes the shadow tree of `input` where it has none.
pub(crate) fn create_shadow_tree_if_needed(main_thread: &mut MayRunScript<'_>, input: NodeRef) {
    if !needs_user_agent_shadow_root(main_thread, input) {
        return;
    }
    match type_state(input) {
        INPUT_TYPE_STATE_HIDDEN | INPUT_TYPE_STATE_RADIO_BUTTON | INPUT_TYPE_STATE_CHECKBOX => {}
        INPUT_TYPE_STATE_BUTTON | INPUT_TYPE_STATE_SUBMIT_BUTTON | INPUT_TYPE_STATE_RESET_BUTTON => {
            create_button_input_shadow_tree(main_thread, input);
        }
        INPUT_TYPE_STATE_FILE_UPLOAD => create_file_input_shadow_tree(main_thread, input),
        INPUT_TYPE_STATE_IMAGE_BUTTON => {
            if image_button_shows_alternative_text(as_element(main_thread, input)) {
                create_image_button_alt_text_shadow_tree(main_thread, input);
            }
        }
        INPUT_TYPE_STATE_COLOR => create_color_input_shadow_tree(main_thread, input),
        INPUT_TYPE_STATE_RANGE => create_range_input_shadow_tree(main_thread, input),
        // FIXME: This could be better factored. Everything except the above types becomes a text input.
        _ => create_text_input_shadow_tree(main_thread, input),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PlaceholderUpdate {
    Immediate,
    BeforeStyle,
}

/// Has the shadow tree of `input` show its value and its attributes.
pub(crate) fn update_shadow_tree(main_thread: &mut MayRunScript<'_>, input: NodeRef) {
    update_shadow_tree_with_placeholder_policy(main_thread, input, PlaceholderUpdate::Immediate);
}

fn update_shadow_tree_with_placeholder_policy(
    main_thread: &mut MayRunScript<'_>,
    input: NodeRef,
    placeholder_update: PlaceholderUpdate,
) {
    match type_state(input) {
        INPUT_TYPE_STATE_COLOR => update_color_well_element(main_thread, input),
        INPUT_TYPE_STATE_FILE_UPLOAD => update_file_input_shadow_tree(main_thread, input),
        INPUT_TYPE_STATE_IMAGE_BUTTON => update_image_button_alt_text_shadow_tree(main_thread, input),
        INPUT_TYPE_STATE_RANGE => update_slider_shadow_tree_elements(main_thread, input),
        INPUT_TYPE_STATE_BUTTON | INPUT_TYPE_STATE_RESET_BUTTON | INPUT_TYPE_STATE_SUBMIT_BUTTON => {
            update_button_input_shadow_tree(main_thread, input);
        }
        _ => update_text_input_shadow_tree(main_thread, input, placeholder_update),
    }
}

/// Drops what the shadow tree of `input`, which the type change steps just removed, kept here, and makes the new one
/// where `should_materialize_shadow_tree` says so.
pub(crate) fn type_changed(
    main_thread: &mut MayRunScript<'_>,
    input: NodeRef,
    old_state: u8,
    should_materialize_shadow_tree: bool,
) {
    // NB: The shadow tree is made again only where it is needed, so nothing of the old one may stay referenced.
    remove_shadow_root(main_thread, input);
    set_text_node(input, None);
    let parts = text_input_parts(&input);
    set_part(&parts.inner_text_element, None);
    set_part(&parts.placeholder_element, None);
    set_part(&parts.placeholder_text_node, None);
    if facts(old_state) & INPUT_FACT_HAS_DATE_PICKER != 0 {
        date_time_fields::forget(input);
    }
    if let Some(parts) = shadow_parts(input) {
        set_part(&parts.search_clear_button, None);
        set_part(&parts.image_button_alt_text_node, None);
        set_part(&parts.file_button, None);
        set_part(&parts.file_label, None);
    }
    if should_materialize_shadow_tree {
        create_shadow_tree_if_needed(main_thread, input);
    }
}

/// Write the value before updating the selection, whose offsets refer to this text. The decorations are
/// updated later with the rest of the shadow tree.
fn set_value_text(main_thread: &mut MayRunScript<'_>, input: NodeRef, value: &ak::Utf16String) {
    let mut text = text_node(&input);
    if text.is_none() && !value.is_empty() {
        ensure_text_node(main_thread, input);
        text = text_node(&input);
    }
    if let Some(text) = text {
        set_text_node_data(main_thread, text, value);
    }
}

/// Has `input`, whose value a script just set, show it: its text node, its selection and its shadow tree.
/// `value_changed` says whether the value changed.
pub(crate) fn show_value_set_by_script(main_thread: &mut MayRunScript<'_>, input: NodeRef, value_changed: bool) {
    let value = text_control_core(&input).value();
    // NB: What the user typed can differ from the value that came of it, and does not outlive a value that a script
    //     sets, even one that is the same as before.
    if !value_changed && relevant_value(main_thread, input) == value {
        return;
    }
    set_value_text(main_thread, input, &value);

    // AD-HOC: Changing the value may change which validity pseudo-classes match.
    // NB: What the text node holds can make the validity bad input, so this has to come after it is updated.
    invalidate_after_validity_change(main_thread, input);

    // NB: The relevant value is read from the text node — so, this has to come after the text node is updated.
    relevant_value_was_changed(main_thread, input);

    if value_changed && facts(type_state(input)) & INPUT_FACT_HAS_SELECTABLE_TEXT != 0 {
        // NB: The length truncates to the width of the offsets, as it did in C++.
        #[expect(clippy::cast_possible_truncation, reason = "the offsets are 32 bits wide")]
        let length = value.length_in_code_units() as u32;
        set_the_selection_range(
            main_thread,
            input,
            Some(length),
            Some(length),
            SELECTION_DIRECTION_NONE,
            SelectionSource::ValueChange,
        );
    }

    update_shadow_tree_with_placeholder_policy(main_thread, input, PlaceholderUpdate::BeforeStyle);
    refresh_data_list_suggestions(main_thread, input);
}

/// Has `input`, whose value the reset or clear algorithm just set, show it. `value_changed` says whether the value
/// changed.
pub(crate) fn show_reset_value(main_thread: &mut MayRunScript<'_>, input: NodeRef, value_changed: bool) {
    let value = text_control_core(&input).value();
    set_value_text(main_thread, input, &value);

    // NB: The relevant value is read from the text node — so, this has to come after the text node is updated.
    if value_changed {
        relevant_value_was_changed(main_thread, input);
    }

    update_shadow_tree(main_thread, input);
}

/// https://html.spec.whatwg.org/multipage/input.html#attr-input-placeholder
fn shows_placeholder(main_thread: &mut MainThread<'_>, input: NodeRef) -> bool {
    if relevant_value_length(main_thread, input) != 0 {
        return false;
    }
    if facts(type_state(input)) & INPUT_FACT_PLACEHOLDER_APPLIES == 0 {
        return false;
    }
    has_attribute(as_element(main_thread, input), ak::fly_string_raw!("placeholder"))
}

/// https://html.spec.whatwg.org/multipage/input.html#attr-input-placeholder
fn placeholder(main_thread: &MainThread<'_>, input: NodeRef) -> ak::Utf16String {
    let Some(placeholder) = attribute(as_element(main_thread, input), ak::fly_string_raw!("placeholder")) else {
        return ak::Utf16String::default();
    };
    // The attribute, if specified, must have a value that contains no U+000A LINE FEED (LF) or U+000D CARRIAGE RETURN (CR) characters.
    let units: Vec<u16> = placeholder
        .to_utf16_string()
        .to_utf16()
        .iter()
        .copied()
        .filter(|&unit| unit != u16::from(b'\r') && unit != u16::from(b'\n'))
        .collect();
    ak::Utf16String::from_utf16(&units)
}

/// Shows or hides the decorations of the text input of `input`, which follow its relevant value.
pub(crate) fn update_text_input_decorations(main_thread: &mut MayRunScript<'_>, input: NodeRef) {
    update_text_decorations(main_thread, input, PlaceholderUpdate::Immediate);
}

fn update_text_decorations(main_thread: &mut MayRunScript<'_>, input: NodeRef, placeholder_update: PlaceholderUpdate) {
    // Whether the placeholder shows is decided by the control's value, which no attribute carries,
    // so `:placeholder-shown` moves with it and the style engine has to be told.
    record_current_state(main_thread, input, StateFact::PlaceholderShown);

    if let Some(button) = shadow_parts(input).and_then(|parts| part(&parts.search_clear_button)) {
        if text_control_core(&input).value.units().is_empty() {
            set_style(main_thread, button, HIDDEN_TEXT_INPUT_DECORATION_STYLE);
        } else if has_attribute(as_element(main_thread, button), ak::fly_string_raw!("style")) {
            remove_attribute(main_thread, button, &ak::fly_string!("style"));
        }
    }

    let Some(placeholder) = placeholder_element(input) else {
        return;
    };
    // Only the visibility of the shadow element can wait. The host already
    // reflects the new value, selection and :placeholder-shown state.
    if placeholder_update == PlaceholderUpdate::BeforeStyle
        && can_defer_placeholder(input, placeholder)
        && crate::css::style::arrival_walk::defer_input_style(input)
    {
        return;
    }
    update_placeholder_style(main_thread, input, placeholder);
}

fn can_defer_placeholder(input: NodeRef, placeholder: NodeRef) -> bool {
    use crate::dom::node_core::{
        DOCUMENT_HAS_EDITING_HISTORY, DOCUMENT_HAS_MUTATION_LISTENER, DOCUMENT_OBSERVES_ATTRIBUTES,
    };

    let document = input.document_core();
    placeholder.is_connected()
        && !document.may_have_deferred_style_change_event()
        && document.flags() & (DOCUMENT_HAS_EDITING_HISTORY | DOCUMENT_HAS_MUTATION_LISTENER) == 0
        && (document.flags() & DOCUMENT_OBSERVES_ATTRIBUTES == 0
            || !crate::dom::mutation_observers::has_observed_inclusive_ancestor(placeholder))
}

/// A type change can replace the shadow tree between a change of value and the next style update.
pub(crate) fn placeholder_element(input: NodeRef) -> Option<NodeRef> {
    let placeholder = part(&text_input_parts(&input).placeholder_element)?;
    (Some(placeholder.root()) == input.shadow_root()).then_some(placeholder)
}

pub(crate) fn prepare_for_style_computation(main_thread: &mut MayRunScript<'_>, input: NodeRef) {
    if type_state(input) == INPUT_TYPE_STATE_RANGE {
        update_slider_colors(main_thread, input);
    } else if let Some(placeholder) = placeholder_element(input) {
        update_placeholder_style(main_thread, input, placeholder);
    }
}

fn update_placeholder_style(main_thread: &mut MayRunScript<'_>, input: NodeRef, placeholder_element: NodeRef) {
    if shows_placeholder(main_thread, input) {
        set_style(main_thread, placeholder_element, PLACEHOLDER_STYLE_WHEN_VISIBLE);
    } else {
        set_style(main_thread, placeholder_element, HIDDEN_TEXT_INPUT_DECORATION_STYLE);
    }
}

fn button_label(main_thread: &mut MainThread<'_>, input: NodeRef) -> ak::Utf16String {
    if let Some(label) = attribute(as_element(main_thread, input), ak::fly_string_raw!("value")) {
        return label.to_utf16_string();
    }
    match type_state(input) {
        // https://html.spec.whatwg.org/multipage/input.html#reset-button-state-(type=reset)
        // If the element has a value attribute, the button's label must be the value of that attribute;
        // otherwise, it must be an implementation-defined string that means "Reset" or some such.
        INPUT_TYPE_STATE_RESET_BUTTON => ak::Utf16String::from_ascii(b"Reset"),
        // https://html.spec.whatwg.org/multipage/input.html#submit-button-state-(type=submit)
        // If the element has a value attribute, the button's label must be the value of that attribute;
        // otherwise, it must be an implementation-defined string that means "Submit" or some such.
        INPUT_TYPE_STATE_SUBMIT_BUTTON => ak::Utf16String::from_ascii(b"Submit"),
        // https://html.spec.whatwg.org/multipage/input.html#button-state-(type=button)
        // If the element has a value attribute, the button's label must be the value of that attribute;
        // otherwise, it must be the empty string.
        _ => value(main_thread, input),
    }
}

fn update_button_input_shadow_tree(main_thread: &mut MayRunScript<'_>, input: NodeRef) {
    if let Some(text_node) = text_node(&input) {
        let label = button_label(main_thread, input);
        set_text_node_data(main_thread, text_node, &label);
        update_text_input_decorations(main_thread, input);
    }
}

fn update_text_input_shadow_tree(
    main_thread: &mut MayRunScript<'_>,
    input: NodeRef,
    placeholder_update: PlaceholderUpdate,
) {
    update_text_decorations(main_thread, input, placeholder_update);
    if has_date_picker(input) {
        date_time_fields::update(main_thread, input);
    }

    if type_state(input) != INPUT_TYPE_STATE_NUMBER {
        return;
    }
    let Some(parts) = shadow_parts(input) else {
        return;
    };
    let (Some(up_button), Some(down_button)) = (part(&parts.up_button_element), part(&parts.down_button_element))
    else {
        return;
    };
    // The `textfield` appearance is used to hide the stepper buttons.
    let style = if computed_appearance_is(main_thread, input, css_enums::appearance::TEXTFIELD) {
        STEPPER_BUTTON_STYLE_WHEN_HIDDEN
    } else {
        STEPPER_BUTTON_STYLE_WHEN_VISIBLE
    };
    set_style(main_thread, up_button, style);
    set_style(main_thread, down_button, style);
}

// https://html.spec.whatwg.org/multipage/input.html#attr-input-maxlength
pub(crate) fn handle_maxlength_attribute(main_thread: &mut MainThread<'_>, input: NodeRef) {
    // The maxlength attribute, when it applies, is a form control maxlength attribute.
    if let Some(text_node) = text_node(&input)
        && facts(type_state(input)) & INPUT_FACT_MAXLENGTH_APPLIES != 0
    {
        let max_length = non_negative_attribute(as_element(main_thread, input), ak::fly_string_raw!("maxlength"));
        text_node.set_text_max_length(main_thread, u32::try_from(max_length).ok());
    }
}

/// Has `input` show its placeholder attribute, which changed.
pub(crate) fn placeholder_attribute_changed(main_thread: &mut MayRunScript<'_>, input: NodeRef) {
    if let Some(placeholder_text_node) = part(&text_input_parts(&input).placeholder_text_node) {
        let placeholder = placeholder(main_thread, input);
        set_text_node_data(main_thread, placeholder_text_node, &placeholder);
        update_text_input_decorations(main_thread, input);
    } else {
        create_placeholder_element_if_needed(main_thread, input);
        if text_input_parts(&input).placeholder_element.get().is_some() {
            update_text_input_decorations(main_thread, input);
        }
    }
}

// OPTIMIZATION: An input that generates no box needs no shadow tree, which is rendering state only. So the tree is made
//               as the style update installs a style of the input that is not display:none and not in a display:none
//               subtree, and its elements arrive in the next pass of that same style update, before layout reads them.
//               An input that is display:none, such as the hidden edit field of a list row, never makes one.
pub(crate) fn ensure_text_node(main_thread: &mut MayRunScript<'_>, input: NodeRef) -> Option<NodeRef> {
    if let Some(text_node) = text_node(&input) {
        return Some(text_node);
    }
    let inner_text = part(&text_input_parts(&input).inner_text_element)?;
    // NB: An input without the node has an empty value, or a value that the steps that called this are about to show.
    let text = create_text(main_thread, input, text_control_core(&input).value());
    set_text_node(input, Some(text));
    if type_state(input) == INPUT_TYPE_STATE_PASSWORD {
        text.set_is_password_input_text(true);
    }
    handle_maxlength_attribute(main_thread, input);
    append(main_thread, inner_text, text);
    Some(text)
}

fn create_button_input_shadow_tree(main_thread: &mut MayRunScript<'_>, input: NodeRef) {
    let shadow_root = create_user_agent_shadow_root(main_thread, input, false);
    let text_container = create_element_with(
        main_thread,
        input,
        CreatedElementName::Span,
        &[(
            const { BorrowedString::constant("style") },
            "display: inline-block; pointer-events: none;",
        )],
    );
    let label = button_label(main_thread, input);
    let text = create_text(main_thread, input, label);
    set_text_node(input, Some(text));
    append(main_thread, text_container, text);
    append(main_thread, shadow_root, text_container);
}

fn create_text_input_shadow_tree(main_thread: &mut MayRunScript<'_>, input: NodeRef) {
    let shadow_root = create_user_agent_shadow_root(main_thread, input, false);
    let parts = text_input_parts(&input);
    let type_state = type_state(input);
    let has_date_picker = has_date_picker(input);

    let element = styled_div(
        main_thread,
        input,
        "display: flex; height: 100%; align-items: center; white-space: pre; border: none; flex: 1; \
         min-inline-size: 0; text-overflow: inherit;",
    );
    append(main_thread, shadow_root, element);

    let mut text_container = element;
    if type_state == INPUT_TYPE_STATE_NUMBER || has_date_picker {
        text_container = styled_div(
            main_thread,
            input,
            "display: flex; align-items: center; flex: 1; min-inline-size: 0; text-overflow: inherit;",
        );
        append(main_thread, element, text_container);
    }

    if has_date_picker {
        // NB: Date and time inputs are edited one field at a time, so they have no editable text.
        set_part(&parts.inner_text_element, None);
        set_text_node(input, None);
        let container = styled_div(
            main_thread,
            input,
            "flex: 1; min-width: 0; height: 1lh; overflow: hidden; white-space: pre;",
        );
        append(main_thread, text_container, container);
        listen_for_events(
            main_thread,
            container,
            ak::fly_string!("mousedown"),
            input,
            ListenerSteps(date_time_fields::handle_mousedown),
        );
        date_time_fields::create_in(main_thread, input, container);
    }

    // https://drafts.csswg.org/css-ui-4/#input-rules
    if !has_date_picker {
        let is_focused = focused_area(input.document()) == Some(input);
        let inner_text = styled_div(
            main_thread,
            input,
            "inline-size: 100%; min-height: 1lh; overflow: auto; scrollbar-width: none; text-overflow: inherit; \
                 white-space: pre;",
        );
        set_part(&parts.inner_text_element, Some(inner_text));
        append(main_thread, text_container, inner_text);
        if is_focused {
            update_text_overflow(main_thread, input, true);
        }

        // OPTIMIZATION: An input with no value shows no text, so it makes the text node only once it has a value to
        //               show or is focused, where the caret is painted in the node. Until then the box of the element
        //               above has the baselines of the empty line the node would make.
        set_text_node(input, None);
        if !text_control_core(&input).value.units().is_empty() || is_focused {
            ensure_text_node(main_thread, input);
        }
    }

    set_part(&parts.placeholder_element, None);
    set_part(&parts.placeholder_text_node, None);
    create_placeholder_element_if_needed(main_thread, input);

    if type_state == INPUT_TYPE_STATE_SEARCH {
        let shadow_parts = ensure_shadow_parts(main_thread, input);
        let button = create_element_with(
            main_thread,
            input,
            CreatedElementName::Button,
            &[
                (const { BorrowedString::constant("type") }, "button"),
                (const { BorrowedString::constant("aria-label") }, "Clear search"),
            ],
        );
        set_part(&shadow_parts.search_clear_button, Some(button));
        append(main_thread, element, button);

        // A filled circle with an X cut out of its center.
        append_icon(
            main_thread,
            input,
            button,
            ("display: block; width: 100%; height: 100%;", "0 0 16 16"),
            Some("fill-rule: evenodd;"),
            (
                "currentColor",
                "M8 0a8 8 0 1 0 0 16A8 8 0 1 0 8 0ZM4.5 5.7 5.7 4.5 8 6.8 10.3 4.5 11.5 5.7 9.2 8 11.5 10.3 10.3 11.5 8 \
                 9.2 5.7 11.5 4.5 10.3 6.8 8Z",
            ),
        );
        associate(main_thread, button, PseudoElementType::WebkitSearchCancelButton);
    }
    if type_state == INPUT_TYPE_STATE_NUMBER {
        // NB: The buttons start out with the style they have when shown, so that the style application that follows
        //     only rewrites their declarations when appearance hides them.

        let stepper_container = styled_div(
            main_thread,
            input,
            "display: flex; flex-direction: column; align-self: stretch;",
        );
        append(main_thread, element, stepper_container);

        let shadow_parts = ensure_shadow_parts(main_thread, input);
        for (member, step, d) in [
            (
                &shadow_parts.up_button_element,
                ListenerSteps(|main_thread, input, _| step_for_user_interaction(main_thread, input, false, false)),
                "M7.41,15.41L12,10.83L16.59,15.41L18,14L12,8L6,14L7.41,15.41Z",
            ),
            (
                &shadow_parts.down_button_element,
                ListenerSteps(|main_thread, input, _| step_for_user_interaction(main_thread, input, true, false)),
                "M7.41,8.58L12,13.17L16.59,8.58L18,10L12,16L6,10L7.41,8.58Z",
            ),
        ] {
            let button = create_element_with(
                main_thread,
                input,
                CreatedElementName::Button,
                &[(
                    const { BorrowedString::constant("style") },
                    STEPPER_BUTTON_STYLE_WHEN_VISIBLE,
                )],
            );
            set_part(member, Some(button));
            append_icon(
                main_thread,
                input,
                button,
                ("width: 0.7em; height: 0.5em;", "5 7 14 10"),
                None,
                ("currentColor", d),
            );
            append(main_thread, stepper_container, button);
            listen_for_events(main_thread, button, ak::fly_string!("mousedown"), input, step);
            listen_for_events(
                main_thread,
                button,
                ak::fly_string!("mouseup"),
                input,
                ListenerSteps(|main_thread, input, _| commit_pending_changes(main_thread, input)),
            );
        }
    }

    if has_date_picker {
        // NB: The picker indicator opens the picker, as the field itself is for typing a value.
        let picker_indicator = styled_div(
            main_thread,
            input,
            "display: flex; align-items: center; padding-inline-start: 4px; opacity: 0.7; cursor: default;",
        );
        append(main_thread, element, picker_indicator);
        let d = if type_state == INPUT_TYPE_STATE_TIME {
            "M12,2A10,10 0 1,0 22,12A10,10 0 0,0 12,2M12,20A8,8 0 1,1 20,12A8,8 0 0,1 12,20M12.5,7H11V13L16.2,16.2L17,\
             14.9L12.5,12.2V7Z"
        } else {
            "M19,4H18V2H16V4H8V2H6V4H5A2,2 0 0,0 3,6V20A2,2 0 0,0 5,22H19A2,2 0 0,0 21,20V6A2,2 0 0,0 19,4M19,20H5V10H19V\
             20M19,8H5V6H19V8M7,12H12V17H7V12Z"
        };
        append_icon(
            main_thread,
            input,
            picker_indicator,
            ("width: 1em; height: 1em;", "0 0 24 24"),
            None,
            ("currentColor", d),
        );
        show_the_picker_on_click(main_thread, input, picker_indicator);
    }

    update_text_input_shadow_tree(main_thread, input, PlaceholderUpdate::Immediate);
}

// OPTIMIZATION: Most text inputs have no placeholder attribute, so the element that shows the placeholder and its text
//               node are made only once the attribute is there. They are kept, hidden, when the attribute goes away.
fn create_placeholder_element_if_needed(main_thread: &mut MayRunScript<'_>, input: NodeRef) {
    let parts = text_input_parts(&input);
    if parts.placeholder_element.get().is_some()
        || !has_attribute(as_element(main_thread, input), ak::fly_string_raw!("placeholder"))
    {
        return;
    }

    // NB: The placeholder comes right after the editable text, or after the date and time fields for the types that
    //     have them.
    let preceding_node = if has_date_picker(input) {
        date_time_fields::container(input)
    } else {
        part(&parts.inner_text_element)
    };

    // NB: A type change drops the shadow tree but not the pointers to its parts, so a part that is not in the shadow
    //     tree of the element belongs to a shadow tree that is gone.
    let Some(preceding_node) = preceding_node else {
        return;
    };
    if Some(preceding_node.root()) != input.shadow_root() {
        return;
    }

    let placeholder_element = create_element(main_thread, input, CreatedElementName::Div);
    set_part(&parts.placeholder_element, Some(placeholder_element));
    let parent = preceding_node.parent().expect("a part of the shadow tree has a parent");
    let validity = pre_insert(
        main_thread,
        placeholder_element,
        parent,
        preceding_node.next_sibling(),
        &[placeholder_element],
    );
    debug_assert!(validity == PreInsertValidity::Valid, "the shadow tree takes the node");
    associate(main_thread, placeholder_element, PseudoElementType::Placeholder);

    let placeholder = placeholder(main_thread, input);
    let placeholder_text_node = create_text(main_thread, input, placeholder);
    set_part(&parts.placeholder_text_node, Some(placeholder_text_node));
    append(main_thread, placeholder_element, placeholder_text_node);
}

fn create_color_input_shadow_tree(main_thread: &mut MayRunScript<'_>, input: NodeRef) {
    let shadow_root = create_user_agent_shadow_root(main_thread, input, false);

    let color = sanitize_value(main_thread, input, text_control_core(&input).value());

    // NB: The default stylesheet styles the wrapper and the swatch through their pseudo-elements, so that author styles
    //     can override it.
    let swatch_wrapper = create_element(main_thread, input, CreatedElementName::Div);
    append(main_thread, shadow_root, swatch_wrapper);
    associate(main_thread, swatch_wrapper, PseudoElementType::WebkitColorSwatchWrapper);

    let parts = ensure_shadow_parts(main_thread, input);
    let color_well = create_element(main_thread, input, CreatedElementName::Div);
    set_part(&parts.color_well_element, Some(color_well));
    set_inline_style_property(main_thread, color_well, property_id::BACKGROUND_COLOR, Some(&color));
    append(main_thread, swatch_wrapper, color_well);
    associate(main_thread, color_well, PseudoElementType::ColorSwatch);
}

fn update_color_well_element(main_thread: &mut MayRunScript<'_>, input: NodeRef) {
    if let Some(color_well) = shadow_parts(input).and_then(|parts| part(&parts.color_well_element)) {
        let value = text_control_core(&input).value();
        set_inline_style_property(main_thread, color_well, property_id::BACKGROUND_COLOR, Some(&value));
    }
}

const SLIDER_THUMB_CONTAINER_STYLE: &str =
    "display: grid; grid-template-rows: minmax(0, 1fr); inline-size: 100%; block-size: 100%; align-items: inherit;";

fn create_range_input_shadow_tree(main_thread: &mut MayRunScript<'_>, input: NodeRef) {
    let shadow_root = create_user_agent_shadow_root(main_thread, input, false);

    // NB: Center the track inside an internal flex container so author styles on
    //     the input's display property do not affect its alignment.
    let slider_container = styled_div(
        main_thread,
        input,
        "display: flex; align-items: center; width: 100%; height: 100%;",
    );
    append(main_thread, shadow_root, slider_container);

    let parts = ensure_shadow_parts(main_thread, input);
    let track = create_element(main_thread, input, CreatedElementName::Div);
    set_part(&parts.slider_runnable_track, Some(track));
    append(main_thread, slider_container, track);
    associate(main_thread, track, PseudoElementType::SliderTrack);

    let progress = create_element(main_thread, input, CreatedElementName::Div);
    set_part(&parts.slider_progress_element, Some(progress));
    append(main_thread, track, progress);
    associate(main_thread, progress, PseudoElementType::SliderFill);

    // Keep the thumb's positioning grid inside the track so pages can style the track's display.
    let thumb_container = styled_div(main_thread, input, SLIDER_THUMB_CONTAINER_STYLE);
    set_part(&parts.slider_thumb_container, Some(thumb_container));
    append(main_thread, track, thumb_container);

    let thumb = create_element(main_thread, input, CreatedElementName::Div);
    set_part(&parts.slider_thumb, Some(thumb));
    append(main_thread, thumb_container, thumb);
    associate(main_thread, thumb, PseudoElementType::SliderThumb);

    set_part(&parts.slider_ticks_element, None);
    if let Some(extras) = input_extras(input) {
        extras.slider_tick_positions.borrow_mut().clear();
    }
    update_slider_shadow_tree_elements(main_thread, input);
}

/// The width of the thumb of a range input in the UA style sheet.
const THUMB_WIDTH: f64 = 16.0;

fn update_slider_shadow_tree_elements(main_thread: &mut MayRunScript<'_>, input: NodeRef) {
    let type_state = type_state(input);
    let sanitized_value = sanitize_value(main_thread, input, text_control_core(&input).value());
    let value = input::convert_string_to_number(type_state, &sanitized_value.to_utf16()).unwrap_or(0.0);
    let minimum = input::minimum(main_thread, input).expect("a range input has a minimum");
    let maximum = input::maximum(main_thread, input).expect("a range input has a maximum");
    let position = if maximum > minimum {
        (value - minimum) / (maximum - minimum) * 100.0
    } else {
        0.0
    };

    // NB: The thumb travels between the ends of the track without overhanging them, and the fill reaches its center.
    //     The fill assumes the 16px thumb width from the UA style sheet.
    let thumb_offset = THUMB_WIDTH * position / 100.0;

    let parts = shadow_parts(input);
    let track = parts.and_then(|parts| part(&parts.slider_runnable_track));
    if track.is_some()
        && let Some(thumb_container) = parts.and_then(|parts| part(&parts.slider_thumb_container))
    {
        // The thumb occupies the middle column. The two outer columns share its travel along the inline axis.
        let style = format!(
            "{SLIDER_THUMB_CONTAINER_STYLE} grid-template-columns: minmax(0, {position}fr) auto minmax(0, {}fr);",
            100.0 - position
        );
        set_style(main_thread, thumb_container, &style);
    }

    // NB: Only the native slider rounds its track and shows how far the value is along it; a slider with
    //     `appearance: none` leaves both for the author to style. Writing the thumb container's style can update
    //     style, which can change the appearance, so it is read after that write.
    let is_native = !computed_appearance_is(main_thread, input, css_enums::appearance::NONE);

    if let Some(track) = track {
        // NB: A slider with `appearance: none` draws no band for its track, and its track wraps the thumb, so that a
        //     thumb of any size sits in the middle of the slider. An author who sizes the track positions the thumb
        //     on it themselves.
        let style = if is_native {
            "border-radius: 2px; align-items: center;"
        } else {
            "border-radius: 0; align-items: start; block-size: auto; background-color: transparent;"
        };
        set_style(main_thread, track, style);
    }

    if let Some(progress) = parts.and_then(|parts| part(&parts.slider_progress_element)) {
        let size = ak::Utf16String::from_utf8(&format!("calc({position}% + {}px)", THUMB_WIDTH / 2.0 - thumb_offset));
        set_inline_style_property(main_thread, progress, property_id::INLINE_SIZE, Some(&size));
    }

    update_slider_colors(main_thread, input);
    update_slider_ticks(main_thread, input);
}

fn update_slider_colors(main_thread: &mut MayRunScript<'_>, input: NodeRef) {
    // NB: Writing an inline style can flush a pending style change. Read the slider's colors after that flush.
    flush_deferred_style_change_event(main_thread, input.document());
    let Some(parts) = shadow_parts(input) else {
        return;
    };
    let (Some(thumb), Some(progress)) = (part(&parts.slider_thumb), part(&parts.slider_progress_element)) else {
        return;
    };

    let is_native = !computed_appearance_is(main_thread, input, css_enums::appearance::NONE);

    // https://drafts.csswg.org/css-ui-4/#widget-accent
    // The UA should use the specified accent-color to draw whichever parts of the element’s control(s) would have
    // otherwise been styled with an accent color.
    // NB: On an enabled native slider, these are the thumb and fill.
    let color = if is_disabled_form_control(main_thread, input) {
        ak::Utf16String::from_ascii(b"GrayText")
    } else if is_native && let Some(style) = as_element(main_thread, input).installed_style() {
        let accent_color = style.computed_values().used_accent_color();
        ak::Utf16String::from_utf8(&format!("#{:06x}", accent_color.0 & 0xff_ffff))
    } else {
        ak::Utf16String::from_ascii(b"AccentColor")
    };
    set_inline_style_property(main_thread, thumb, property_id::BACKGROUND_COLOR, Some(&color));

    let fill_color = if is_native {
        color
    } else {
        ak::Utf16String::from_ascii(b"transparent")
    };
    set_inline_style_property(main_thread, progress, property_id::BACKGROUND_COLOR, Some(&fill_color));
}

/// The element that the list attribute of `input` names, where it is a datalist element.
/// https://html.spec.whatwg.org/multipage/input.html#concept-input-list
pub(crate) fn suggestions_source_element(main_thread: &MainThread<'_>, input: NodeRef) -> Option<NodeRef> {
    // The suggestions source element is the first element in the tree in tree order to have an ID equal to the value of the list attribute,
    // if that element is a datalist element. If there is no list attribute, or if there is no element with that ID,
    // or if the first element with that ID is not a datalist element, then there is no suggestions source element.
    let list = attribute(as_element(main_thread, input), ak::fly_string_raw!("list"))?;
    let root = input.root();
    let mut current = Some(root);
    while let Some(node) = current {
        if let Some(core) = node.element_core()
            && core.id().is_some_and(|id| units_equal(id.units(), list.units()))
        {
            return (node.class_id() == NodeClassId::HTMLDataListElement).then_some(node);
        }
        current = node.next_in_subtree(root);
    }
    None
}

// NB: A native slider marks the values its suggestions source element suggests with ticks below its track, at the
//     positions the center of its thumb takes for them.
pub(crate) fn update_slider_ticks(main_thread: &mut MayRunScript<'_>, input: NodeRef) {
    let Some(parts) = shadow_parts(input) else {
        return;
    };
    let Some(track) = part(&parts.slider_runnable_track) else {
        return;
    };

    let mut positions = Vec::new();
    let is_native = !computed_appearance_is(main_thread, input, css_enums::appearance::NONE);
    if is_native
        && has_attribute(as_element(main_thread, input), ak::fly_string_raw!("list"))
        && let Some(data_list) = suggestions_source_element(main_thread, input)
    {
        let type_state = type_state(input);
        let minimum = input::minimum(main_thread, input).expect("a range input has a minimum");
        let maximum = input::maximum(main_thread, input).expect("a range input has a maximum");
        let mut current = data_list.next_in_subtree(data_list);
        while let Some(node) = current {
            current = node.next_in_subtree(data_list);
            if node.class_id() != NodeClassId::HTMLOptionElement || option::is_disabled(main_thread, node) {
                continue;
            }
            let text = option::value(main_thread, node);
            let text = text.to_utf16();
            let value = input::convert_string_to_number(type_state, &text);
            if let Some(value) = value
                && value >= minimum
                && value <= maximum
                && maximum > minimum
                && !input::is_number_mismatching_step(main_thread, input, &text, value)
            {
                positions.push((value - minimum) / (maximum - minimum) * 100.0);
            }
        }
    }

    let unchanged = match input_extras(input) {
        Some(extras) => *extras.slider_tick_positions.borrow() == positions,
        None => positions.is_empty(),
    };
    if unchanged {
        return;
    }
    let tick_positions = &ensure_input_extras(main_thread, input).slider_tick_positions;
    *tick_positions.borrow_mut() = positions.clone();

    if positions.is_empty() {
        if let Some(ticks) = part(&parts.slider_ticks_element) {
            remove(main_thread, ticks, false);
        }
        set_part(&parts.slider_ticks_element, None);
        return;
    }
    let ticks = match part(&parts.slider_ticks_element) {
        Some(ticks) => ticks,
        None => {
            let ticks = styled_div(
                main_thread,
                input,
                "position: absolute; inset-inline: 0; inset-block-start: calc(100% + 2px); block-size: 4px; \
                     pointer-events: none;",
            );
            set_part(&parts.slider_ticks_element, Some(ticks));
            // NB: The ticks go before the thumb in tree order, so the thumb paints over them.
            let validity = pre_insert(main_thread, ticks, track, part(&parts.slider_thumb_container), &[ticks]);
            debug_assert!(validity == PreInsertValidity::Valid, "the shadow tree takes the node");
            ticks
        }
    };

    with_rooted_nodes(main_thread, |main_thread, list| {
        replace_all_collecting(main_thread, None, ticks, list);
    });
    for position in positions {
        let style = format!(
            "position: absolute; inset-inline-start: calc({position}% + {}px); inline-size: 1px; block-size: 100%; \
             background-color: color-mix(in srgb, CanvasText 40%, transparent);",
            THUMB_WIDTH / 2.0 - THUMB_WIDTH * position / 100.0 - 0.5
        );
        let tick = styled_div(main_thread, input, &style);
        append(main_thread, ticks, tick);
    }
}

/// Has `input` show the suggestions of its suggestions source element, which changed.
pub(crate) fn suggestions_source_element_did_change(main_thread: &mut MayRunScript<'_>, input: NodeRef) {
    if type_state(input) == INPUT_TYPE_STATE_RANGE {
        update_slider_ticks(main_thread, input);
    } else {
        refresh_data_list_suggestions(main_thread, input);
    }
}

fn refresh_data_list_suggestions(main_thread: &mut MayRunScript<'_>, input: NodeRef) {
    if !is_open(input) || facts(type_state(input)) & INPUT_FACT_DATA_LIST_SUGGESTIONS == 0 {
        return;
    }
    if supports_data_list_suggestions(main_thread, input) {
        show_data_list_suggestions(main_thread, input);
    } else {
        close_data_list_suggestions(input);
    }
}

/// https://html.spec.whatwg.org/multipage/rendering.html#images-3
/// [...] a button whose content is the element's alternative text.
/// INTEROP: Without an alt attribute, other engines fall back to the value attribute, most of them to the title attribute
///          before it, and then to a "Submit" label, so that an image button without an image still renders as a button.
fn image_button_alternative_text(element: Element<'_>) -> ak::Utf16String {
    [
        ak::fly_string_raw!("alt"),
        ak::fly_string_raw!("title"),
        ak::fly_string_raw!("value"),
    ]
    .into_iter()
    .find_map(|name| attribute(element, name))
    .map_or_else(|| ak::Utf16String::from_ascii(b"Submit"), StringField::to_utf16_string)
}

/// https://html.spec.whatwg.org/multipage/rendering.html#images-3
/// Whether `input`, an image button, renders as its alternative text: it has no image, and is not about to get one.
fn image_button_renders_as_alt_text(input: NodeRef) -> bool {
    let has_image_data = shown_image_data(input).is_some_and(|(image_data, _)| image_data.is_some());
    !has_image_data && !shared_resource_request_is_pending(input)
}

/// Whether `input`, an image button, shows its alternative text in its shadow tree, rather than its image in an image
/// box.
pub(super) fn image_button_shows_alternative_text(input: Element<'_>) -> bool {
    image_button_renders_as_alt_text(input.node().into()) && !image_button_alternative_text(input).is_empty()
}

fn create_image_button_alt_text_shadow_tree(main_thread: &mut MayRunScript<'_>, input: NodeRef) {
    assert!(input.shadow_root().is_none());
    let shadow_root = create_user_agent_shadow_root(main_thread, input, false);

    // Keep the wrapper from introducing a block or a bidi isolate so the fallback behaves as ordinary phrasing content.
    let wrapper = styled_div(main_thread, input, "display: inline; unicode-bidi: normal;");
    let parts = ensure_shadow_parts(main_thread, input);
    let alternative_text = image_button_alternative_text(as_element(main_thread, input));
    let text = create_text(main_thread, input, alternative_text);
    set_part(&parts.image_button_alt_text_node, Some(text));
    append(main_thread, wrapper, text);
    append(main_thread, shadow_root, wrapper);
}

fn remove_image_button_alt_text_shadow_tree(main_thread: &mut MayRunScript<'_>, input: NodeRef) {
    let Some(parts) = shadow_parts(input) else {
        return;
    };
    if part(&parts.image_button_alt_text_node).is_none() {
        return;
    }
    remove_shadow_root(main_thread, input);
    set_part(&parts.image_button_alt_text_node, None);
}

pub(crate) fn update_image_button_alt_text_shadow_tree(main_thread: &mut MayRunScript<'_>, input: NodeRef) {
    // Whether an image button renders as its alternative text decides which box it asks for.
    record_element_facts(main_thread, input, ELEMENT_FACTS_BOX_KIND);

    if input.shadow_root().is_none() && !installed_style_needs_shadow_tree(main_thread, input) {
        return;
    }

    let alternative_text = image_button_alternative_text(as_element(main_thread, input));
    if type_state(input) != INPUT_TYPE_STATE_IMAGE_BUTTON
        || !image_button_renders_as_alt_text(input)
        || alternative_text.is_empty()
    {
        remove_image_button_alt_text_shadow_tree(main_thread, input);
        return;
    }

    let Some(text) = shadow_parts(input).and_then(|parts| part(&parts.image_button_alt_text_node)) else {
        // NB: Where a style update made the tree, it did so from the text that the input has now.
        if needs_user_agent_shadow_root(main_thread, input) {
            create_image_button_alt_text_shadow_tree(main_thread, input);
        }
        return;
    };
    set_text_node_data(main_thread, text, &alternative_text);
}

/// Shows the picker of `input`, if applicable, on each click on `button`, a node of its shadow tree.
fn show_the_picker_on_click(main_thread: &mut MainThread<'_>, input: NodeRef, button: NodeRef) {
    listen_for_events(
        main_thread,
        button,
        ak::fly_string!("click"),
        input,
        ListenerSteps(|main_thread, input, _| show_the_picker_if_applicable(main_thread, input)),
    );
}

fn create_file_input_shadow_tree(main_thread: &mut MayRunScript<'_>, input: NodeRef) {
    let shadow_root = create_user_agent_shadow_root(main_thread, input, false);

    let parts = ensure_shadow_parts(main_thread, input);
    let button = create_element(main_thread, input, CreatedElementName::Button);
    set_part(&parts.file_button, Some(button));
    append(main_thread, shadow_root, button);
    associate(main_thread, button, PseudoElementType::FileSelectorButton);

    let label = create_element_with(
        main_thread,
        input,
        CreatedElementName::Label,
        &[(const { BorrowedString::constant("style") }, "padding-left: 4px;")],
    );
    set_part(&parts.file_label, Some(label));

    show_the_picker_on_click(main_thread, input, button);

    update_file_input_shadow_tree(main_thread, input);

    append(main_thread, shadow_root, label);
}

// NB: A file name can hold line breaks, which would start new lines in the label that shows it on one line. The label
//     shows one space for each, or for a CR LF pair, while the file keeps its name.
fn file_name_for_label(name: ak::Utf16String) -> ak::Utf16String {
    const LINE_BREAKS: [u16; 7] = [0x0A, 0x0B, 0x0C, 0x0D, 0x85, 0x2028, 0x2029];
    let units = name.to_utf16();
    if !units.iter().any(|unit| LINE_BREAKS.contains(unit)) {
        return name;
    }

    let mut label = Vec::with_capacity(units.len());
    let mut previous_unit = 0;
    for &unit in units.iter() {
        if unit == 0x0A && previous_unit == 0x0D {
            previous_unit = unit;
            continue;
        }
        label.push(if LINE_BREAKS.contains(&unit) {
            u16::from(b' ')
        } else {
            unit
        });
        previous_unit = unit;
    }
    ak::Utf16String::from_utf16(&label)
}

/// String replace all with `string` within `parent`.
pub(super) fn replace_all_text(main_thread: &mut MayRunScript<'_>, parent: NodeRef, string: &ak::Utf16String) {
    let string = BorrowedString::of(string);
    // SAFETY: The list lives for the call.
    unsafe { with_rooted_node_list(|list| string_replace_all(main_thread, parent, string, list)) };
}

pub(crate) fn update_file_input_shadow_tree(main_thread: &mut MayRunScript<'_>, input: NodeRef) {
    let Some(parts) = shadow_parts(input) else {
        return;
    };
    let (Some(button), Some(label)) = (part(&parts.file_button), part(&parts.file_label)) else {
        return;
    };

    let files_label = if has_attribute(as_element(main_thread, input), ak::fly_string_raw!("multiple")) {
        "files"
    } else {
        "file"
    };
    replace_all_text(
        main_thread,
        button,
        &ak::Utf16String::from_ascii(format!("Select {files_label}...").as_bytes()),
    );

    let label_text = match file_input::selected_file_count(input) {
        0 => ak::Utf16String::from_ascii(format!("No {files_label} selected.").as_bytes()),
        1 => file_name_for_label(file_input::first_selected_file_name(input).unwrap_or_default()),
        count => ak::Utf16String::from_ascii(format!("{count} files selected.").as_bytes()),
    };
    replace_all_text(main_thread, label, &label_text);

    record_replaced_content_input(main_thread, input);
}

/// Whether the style that `input` installed needs its shadow tree.
pub(super) fn installed_style_needs_shadow_tree(main_thread: &MainThread<'_>, input: NodeRef) -> bool {
    as_element(main_thread, input)
        .installed_style()
        .is_some_and(|style| !is_in_display_none_subtree(style))
}

/// Whether the computed value of the appearance property of `input` is `appearance`.
fn computed_appearance_is(main_thread: &MainThread<'_>, input: NodeRef, appearance: u8) -> bool {
    as_element(main_thread, input)
        .installed_style()
        .is_some_and(|style| style.computed_values().appearance() == appearance)
}

/// Has the shadow tree of `input` follow its computed properties, which changed.
pub(crate) fn computed_properties_changed(main_thread: &mut MayRunScript<'_>, input: NodeRef) {
    if installed_style_needs_shadow_tree(main_thread, input) {
        create_shadow_tree_if_needed(main_thread, input);
    }
    update_shadow_tree(main_thread, input);
}

pub(crate) fn animated_style_changed(main_thread: &mut MayRunScript<'_>, input: NodeRef, old: ComputedValuesView<'_>) {
    if type_state(input) != INPUT_TYPE_STATE_RANGE {
        return;
    }
    let Some(style) = as_element(main_thread, input).installed_style() else {
        return;
    };
    let new = style.computed_values();
    if old.appearance() != new.appearance() {
        computed_properties_changed(main_thread, input);
    } else if new.appearance() != css_enums::appearance::NONE && old.used_accent_color() != new.used_accent_color() {
        // NB: Animating 'color' can also change the used accent color through 'currentColor'.
        update_slider_colors(main_thread, input);
    }
}
