/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The inline formatting commands of the editing specification, and the state and value overrides through which they
//! keep their formatting for the text that is inserted next.
//! https://w3c.github.io/editing/docs/execCommand/#inline-formatting-commands
//! https://w3c.github.io/editing/docs/execCommand/#state-override

use hashbrown::HashSet;

use crate::dom::editability::{is_editable, is_editable_or_editing_host, is_editing_host};
use crate::dom::hooks::{self, ElementCreation, SelectionChange};
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::range::{RangeCell, StartOrEnd, range_boundary_points};
use crate::dom::rooted_nodes::with_rooted_nodes;
use crate::dom::strings::units_equal_ascii;
use crate::editing::algorithms::{
    BoundaryPoint, EffectivelyContainedFilter, active_range, child_at_index,
    for_each_formattable_node_effectively_contained, for_each_node_effectively_contained, index_of, is_block_node,
    is_br, is_in_same_editing_host, is_remove_format_candidate, legacy_font_size_for, length_of,
    move_node_preserving_ranges, split_the_parent_of_nodes,
};
use crate::editing::command_values::{
    Command, effective_command_value, standard_inline_indeterminate, standard_inline_value,
    subscript_or_superscript_indeterminate,
};
use crate::editing::deletion::{DeletionDirection, active_range_points, delete_the_selection};
use crate::editing::formatting::{
    boundary_points_of, child_count, clear_the_value, fix_disallowed_ancestors_of_node, set_range_boundary,
    set_the_selections_value,
};
use crate::editing::history;
use crate::editing::insertion::{
    InsertedHtml, insert_html, insert_linebreak_action, insert_paragraph_action, insert_text_action,
};
use crate::html::microsyntaxes::{is_valid_floating_point_number, parse_non_negative_integer};
use crate::selection::caret_navigation::canonical_location_for_editing;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The overridden state or value of a command, as "record current overrides" and "record current states and values"
/// record it.
#[derive(Clone)]
pub(crate) enum OverrideValue {
    State(bool),
    Value(ak::Utf16String),
}

/// A (command, string or boolean) pair, as "record current overrides" and "record current states and values" record
/// them.
/// https://w3c.github.io/editing/docs/execCommand/#record-current-overrides
#[derive(Clone)]
pub(crate) struct RecordedOverride {
    pub(crate) command: Command,
    pub(crate) value: OverrideValue,
}

fn string(ascii: &str) -> ak::Utf16String {
    ak::Utf16String::from_ascii(ascii.as_bytes())
}

fn is_one_of(value: &ak::Utf16String, candidates: &[&str]) -> bool {
    candidates
        .iter()
        .any(|candidate| units_equal_ascii(value.as_units(), candidate))
}

/// The active range of `document`, which the selection keeps alive while nothing changes it.
fn active_range_ref<'a>(main_thread: &mut MainThread<'_>, document: NodeRef) -> Option<&'a RangeCell> {
    // SAFETY: The selection keeps its range alive, and the callers only read it before anything changes the selection.
    active_range(main_thread, document).map(|range| unsafe { range.as_ref() })
}

/// The first formattable node effectively contained in the active range of `document`, or none if there is none.
fn first_formattable_node_effectively_contained(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
) -> Option<NodeRef> {
    let range = active_range_ref(main_thread, document)?;
    let mut first = None;
    for_each_formattable_node_effectively_contained(main_thread, range, |_, node| {
        first = Some(node);
        false
    });
    first
}

/// Whether the effective command value of `node` for `command` is one of the inline command activated values of
/// `command`.
fn has_inline_activated_value(main_thread: &mut MainThread<'_>, node: NodeRef, command: Command) -> bool {
    effective_command_value(main_thread, node, command)
        .is_some_and(|value| is_one_of(&value, command.inline_activated_values()))
}

/// https://w3c.github.io/editing/docs/execCommand/#querycommandstate()
///
/// For an inline formatting command, whose state its inline command activated values define.
pub(crate) fn query_command_state(main_thread: &mut MainThread<'_>, document: NodeRef, command: Command) -> bool {
    // 2. If the state override for command is set, return it.
    if let Some(state_override) = history::state_override(document, command) {
        return state_override;
    }

    // https://w3c.github.io/editing/docs/execCommand/#inline-command-activated-values
    // If a command has inline command activated values defined, its state is true if either no formattable node is
    // effectively contained in the active range, and the active range's start node's effective command value is one
    // of the given values;
    if command.inline_activated_values().is_empty() {
        return false;
    }
    let Some(range) = active_range_ref(main_thread, document) else {
        return false;
    };
    let mut has_formattable_node = false;
    let mut all_have_activated_value = true;
    for_each_formattable_node_effectively_contained(main_thread, range, |main_thread, node| {
        has_formattable_node = true;
        // or if there is at least one formattable node effectively contained in the active range, and all of them have
        // an effective command value equal to one of the given values.
        all_have_activated_value = has_inline_activated_value(main_thread, node, command);
        all_have_activated_value
    });
    if !has_formattable_node {
        let ((start_node, _), _) = range_boundary_points(main_thread, range);
        return has_inline_activated_value(main_thread, NodeRef::from(start_node), command);
    }
    all_have_activated_value
}

/// https://w3c.github.io/editing/docs/execCommand/#querycommandindeterm()
///
/// For an inline formatting command.
pub(crate) fn query_command_indeterm(main_thread: &mut MainThread<'_>, document: NodeRef, command: Command) -> bool {
    let range = active_range_ref(main_thread, document);
    match command {
        // https://w3c.github.io/editing/docs/execCommand/#the-backcolor-command
        // https://w3c.github.io/editing/docs/execCommand/#the-fontname-command
        // https://w3c.github.io/editing/docs/execCommand/#the-forecolor-command
        // https://w3c.github.io/editing/docs/execCommand/#the-hilitecolor-command
        Command::BackColor | Command::FontName | Command::ForeColor | Command::HiliteColor => {
            standard_inline_indeterminate(main_thread, range, command)
        }
        // https://w3c.github.io/editing/docs/execCommand/#the-subscript-command
        // https://w3c.github.io/editing/docs/execCommand/#the-superscript-command
        Command::Subscript | Command::Superscript => {
            subscript_or_superscript_indeterminate(main_thread, range, command)
        }
        Command::Bold | Command::Italic | Command::Strikethrough | Command::Underline => {
            // If a command has inline command activated values defined but nothing else defines when it is
            // indeterminate, it is indeterminate if among formattable nodes effectively contained in the active range,
            // there is at least one whose effective command value is one of the given values and at least one whose
            // effective command value is not one of the given values.
            let Some(range) = range else {
                return false;
            };
            let mut has_at_least_one_match = false;
            let mut has_at_least_one_mismatch = false;
            for_each_formattable_node_effectively_contained(main_thread, range, |main_thread, node| {
                let Some(node_value) = effective_command_value(main_thread, node, command) else {
                    return true;
                };
                if is_one_of(&node_value, command.inline_activated_values()) {
                    has_at_least_one_match = true;
                } else {
                    has_at_least_one_mismatch = true;
                }
                !(has_at_least_one_match && has_at_least_one_mismatch)
            });
            has_at_least_one_match && has_at_least_one_mismatch
        }
        Command::CreateLink | Command::FontSize | Command::Unlink => false,
    }
}

/// https://w3c.github.io/editing/docs/execCommand/#querycommandvalue()
///
/// For an inline formatting command. Those without a value have the empty string as their value.
pub(crate) fn query_command_value(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    command: Command,
) -> ak::Utf16String {
    // 1. If command is not supported or has no value, return the empty string.
    if !matches!(
        command,
        Command::BackColor | Command::FontName | Command::FontSize | Command::ForeColor | Command::HiliteColor
    ) {
        return ak::Utf16String::default();
    }
    let value_override = history::value_override(document, command);

    // 2. If command is "fontSize" and its value override is set, convert the value override to an
    //    integer number of pixels and return the legacy font size for the result.
    if command == Command::FontSize
        && let Some(value_override) = &value_override
    {
        // NB: The sizes are taken where the active range starts, as the effective command value is read there.
        let start_node = active_range_ref(main_thread, document).map(|range| {
            let ((start_node, _), _) = range_boundary_points(main_thread, range);
            NodeRef::from(start_node)
        });
        return legacy_font_size_for(main_thread, &value_override.to_utf16(), start_node);
    }

    // 3. If the value override for command is set, return it.
    if let Some(value_override) = value_override {
        return value_override;
    }

    // 4. Return command's value.
    if command == Command::FontSize {
        return font_size_value(main_thread, document);
    }
    let range = active_range_ref(main_thread, document);
    standard_inline_value(main_thread, range, command)
}

/// https://w3c.github.io/editing/docs/execCommand/#the-fontsize-command
fn font_size_value(main_thread: &mut MainThread<'_>, document: NodeRef) -> ak::Utf16String {
    // 1. If the active range is null, return the empty string.
    let Some(range) = active_range_ref(main_thread, document) else {
        return ak::Utf16String::default();
    };

    // 2. Let pixel size be the effective command value of the first formattable node that is effectively contained in
    //    the active range, or if there is no such node, the effective command value of the active range's start node,
    //    in either case interpreted as a number of pixels.
    let node = first_formattable_node_effectively_contained(main_thread, document).unwrap_or_else(|| {
        let ((start_node, _), _) = range_boundary_points(main_thread, range);
        NodeRef::from(start_node)
    });
    let value = effective_command_value(main_thread, node, Command::FontSize).unwrap_or_default();

    // 3. Return the legacy font size for pixel size.
    legacy_font_size_for(main_thread, &value.to_utf16(), Some(node))
}

/// The value with "#" prepended if it is not a valid CSS color, or none if it is still not one or is currentColor, as
/// the backColor and the foreColor commands take it.
fn color_value(main_thread: &mut MainThread<'_>, value: &ak::Utf16String) -> Option<ak::Utf16String> {
    // 1. If value is not a valid CSS color, prepend "#" to it.
    let mut color = crate::dom::hooks::parse_a_css_color(main_thread, value, None);
    let mut resulting_value = value.clone();
    if color.rgba.is_none() {
        let mut prefixed = vec![u16::from(b'#')];
        prefixed.extend_from_slice(&value.to_utf16());
        resulting_value = ak::Utf16String::from_utf16(&prefixed);
        color = crate::dom::hooks::parse_a_css_color(main_thread, &resulting_value, None);
    }

    // 2. If value is still not a valid CSS color, or if it is currentColor, return false.
    (color.rgba.is_some() && !color.is_current_color).then_some(resulting_value)
}

/// The action of a command whose action toggles the selection's value between `activated_value` and `other_value`, as
/// the bold, italic, strikethrough and underline commands do.
fn toggle_the_selections_value(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    command: Command,
    activated_value: &str,
    other_value: Option<&str>,
) -> bool {
    // If queryCommandState(command) returns true, set the selection's value to [other value].
    let new_value = if query_command_state(main_thread, document, command) {
        other_value.map(string)
    }
    // Otherwise set the selection's value to [activated value].
    else {
        Some(string(activated_value))
    };
    set_the_selections_value(main_thread, document, command, new_value.as_ref());

    // Either way, return true.
    true
}

/// The action of the subscript or the superscript command.
/// https://w3c.github.io/editing/docs/execCommand/#the-subscript-command
/// https://w3c.github.io/editing/docs/execCommand/#the-superscript-command
fn subscript_or_superscript_action(main_thread: &mut MainThread<'_>, document: NodeRef, command: Command) -> bool {
    // NB: This definition is taken from the "subscript" spec, and is the same for "superscript".

    // 1. Call queryCommandState("subscript"), and let state be the result.
    let state = query_command_state(main_thread, document, command);

    // 2. Set the selection's value to null.
    set_the_selections_value(main_thread, document, command, None);

    // 3. If state is false, set the selection's value to "subscript".
    if !state {
        let value = string(if command == Command::Subscript {
            "subscript"
        } else {
            "superscript"
        });
        set_the_selections_value(main_thread, document, command, Some(&value));
    }

    // 4. Return true.
    true
}

/// https://w3c.github.io/editing/docs/execCommand/#the-createlink-command
fn create_link_action(main_thread: &mut MainThread<'_>, document: NodeRef, value: &ak::Utf16String) -> bool {
    // 1. If value is the empty string, return false.
    if value.is_empty() {
        return false;
    }

    // 2. For each editable a element that has an href attribute and is an ancestor of some node effectively contained
    //    in the active range, set that a element's href attribute to value.
    // NB: Setting an attribute runs no script and leaves the tree as it is, so the nodes are found while the attributes
    //     are set.
    crate::dom::rooted_nodes::with_rooted_nodes(main_thread, |main_thread, anchors| {
        if let Some(range) = active_range_ref(main_thread, document) {
            // NB: The list keeps the ancestors alive, and the set answers whether one is in it. No collection moves a
            //     node while this holds node references on the stack, so a node keeps its identity for the walk.
            let mut visited_ancestors = HashSet::new();
            for_each_node_effectively_contained_in(main_thread, range, |node| {
                for ancestor in core::iter::successors(node.parent(), |ancestor| ancestor.parent()) {
                    if !visited_ancestors.insert(ancestor) {
                        break;
                    }
                    anchors.push(ancestor);
                }
            });
        }
        let href = ak::Utf16FlyString::from_utf8("href");
        for index in 0..anchors.len() {
            let anchor = anchors.get(index);
            if anchor.class_id().is_a(NodeClassId::HTMLAnchorElement)
                && crate::dom::editability::is_editable(main_thread, anchor)
                && crate::html::presentational_hints::attribute(
                    anchor.read(main_thread).as_element().expect("an anchor is an element"),
                    "href",
                )
                .is_some()
            {
                history::set_attribute_value(main_thread, anchor, &href, value.clone());
            }
        }
    });

    // 3. Set the selection's value to value.
    set_the_selections_value(main_thread, document, Command::CreateLink, Some(value));

    // 4. Return true.
    true
}

/// Runs `callback` on each node effectively contained in `range`, in tree order.
fn for_each_node_effectively_contained_in(
    main_thread: &mut MainThread<'_>,
    range: &RangeCell,
    mut callback: impl FnMut(NodeRef),
) {
    crate::editing::algorithms::for_each_node_effectively_contained(
        main_thread,
        range,
        crate::editing::algorithms::EffectivelyContainedFilter::Any,
        |_, node| {
            callback(node);
            true
        },
    );
}

/// https://w3c.github.io/editing/docs/execCommand/#the-fontsize-command
fn font_size_action(main_thread: &mut MainThread<'_>, document: NodeRef, value: &ak::Utf16String) -> bool {
    // 1. Strip leading and trailing whitespace from value.
    let units = value.to_utf16();
    let is_whitespace = |unit: &u16| matches!(*unit, 0x09 | 0x0a | 0x0b | 0x0c | 0x0d | 0x20);
    let start = units
        .iter()
        .position(|unit| !is_whitespace(unit))
        .unwrap_or(units.len());
    let end = units
        .iter()
        .rposition(|unit| !is_whitespace(unit))
        .map_or(start, |end| end + 1);
    let mut resulting_value = &units[start..end];

    // 2. If value is not a valid floating point number, and would not be a valid floating point number if a single
    //    leading "+" character were stripped, return false.
    if !is_valid_floating_point_number(resulting_value)
        && !resulting_value
            .strip_prefix(&[u16::from(b'+')])
            .is_some_and(is_valid_floating_point_number)
    {
        return false;
    }

    #[derive(PartialEq)]
    enum Mode {
        Absolute,
        RelativePlus,
        RelativeMinus,
    }

    // 3. If the first character of value is "+", delete the character and let mode be "relative-plus".
    let mut mode = Mode::Absolute;
    if let Some(rest) = resulting_value.strip_prefix(&[u16::from(b'+')]) {
        resulting_value = rest;
        mode = Mode::RelativePlus;
    }
    // 4. Otherwise, if the first character of value is "-", delete the character and let mode be "relative-minus".
    else if let Some(rest) = resulting_value.strip_prefix(&[u16::from(b'-')]) {
        resulting_value = rest;
        mode = Mode::RelativeMinus;
    }

    // 5. Otherwise, let mode be "absolute".
    // NB: This is the default set in step 3.

    // 6. Apply the rules for parsing non-negative integers to value, and let number be the result.
    // INTEROP: The rules return an error for a value with no digit here, such as ".5" or the "-2" of "+-2", and the
    //          spec does not say what happens then. Other browsers parse a legacy font size and return false.
    // NB: A value that is too large for an unsigned long is clamped below anyway.
    let Some(&first_unit) = resulting_value.first() else {
        return false;
    };
    if !(u16::from(b'0')..=u16::from(b'9')).contains(&first_unit) {
        return false;
    }
    let mut number = parse_non_negative_integer(resulting_value).map_or(i64::from(u32::MAX), i64::from);

    // 7. If mode is "relative-plus", add three to number.
    if mode == Mode::RelativePlus {
        number += 3;
    }

    // 8. If mode is "relative-minus", negate number, then add three to it.
    if mode == Mode::RelativeMinus {
        number = -number + 3;
    }

    // 9. If number is less than one, let number equal 1.
    // 10. If number is greater than seven, let number equal 7.
    let number = number.clamp(1, 7);

    // 11. Set value to the string here corresponding to number:
    // 1: x-small
    // 2: small
    // 3: medium
    // 4: large
    // 5: x-large
    // 6: xx-large
    // 7: xxx-large
    let value = string(
        [
            "x-small",
            "small",
            "medium",
            "large",
            "x-large",
            "xx-large",
            "xxx-large",
        ][number as usize - 1],
    );

    // 12. Set the selection's value to value.
    set_the_selections_value(main_thread, document, Command::FontSize, Some(&value));

    // 13. Return true.
    true
}

/// https://w3c.github.io/editing/docs/execCommand/#the-unlink-command
fn unlink_action(main_thread: &mut MainThread<'_>, document: NodeRef) -> bool {
    let is_hyperlink = |main_thread: &MainThread<'_>, node: NodeRef| {
        node.class_id().is_a(NodeClassId::HTMLAnchorElement)
            && crate::html::presentational_hints::attribute(
                node.read(main_thread).as_element().expect("an anchor is an element"),
                "href",
            )
            .is_some()
    };
    crate::dom::rooted_nodes::with_rooted_nodes(main_thread, |main_thread, hyperlinks| {
        // 1. Let hyperlinks be a list of every a element that has an href attribute and is contained in the active
        //    range or is an ancestor of one of its boundary points.
        if let Some(range) = active_range_ref(main_thread, document) {
            let ((start_node, start_offset), (end_node, end_offset)) = range_boundary_points(main_thread, range);
            let (start, end): (BoundaryPoint, BoundaryPoint) = (
                (NodeRef::from(start_node), start_offset),
                (NodeRef::from(end_node), end_offset),
            );
            crate::editing::formatting::for_each_contained_node(main_thread, (start, end), |main_thread, node| {
                if is_hyperlink(main_thread, node) {
                    hyperlinks.push(node);
                }
                core::ops::ControlFlow::Continue(())
            });
            for boundary_node in [start.0, end.0] {
                for ancestor in core::iter::successors(boundary_node.parent(), |ancestor| ancestor.parent()) {
                    if is_hyperlink(main_thread, ancestor) {
                        hyperlinks.push(ancestor);
                    }
                }
            }
        }

        // 2. Clear the value of each member of hyperlinks.
        for index in 0..hyperlinks.len() {
            let member = hyperlinks.get(index);
            crate::dom::rooted_nodes::with_rooted_nodes(main_thread, |main_thread, result| {
                clear_the_value(main_thread, Command::Unlink, member, result);
            });
        }
    });

    // 3. Return true.
    true
}

/// Takes the action for the inline formatting command `command`, with `value`.
/// https://w3c.github.io/editing/docs/execCommand/#take-the-action
///
/// NB: No inline formatting command preserves overrides.
pub(crate) fn take_the_action_for_command(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    command: Command,
    value: &ak::Utf16String,
) -> bool {
    match command {
        // https://w3c.github.io/editing/docs/execCommand/#the-backcolor-command
        // https://w3c.github.io/editing/docs/execCommand/#the-forecolor-command
        // NB: For historical reasons, backColor and hiliteColor behave identically.
        Command::BackColor | Command::ForeColor | Command::HiliteColor => {
            // 1. If value is not a valid CSS color, prepend "#" to it.
            // 2. If value is still not a valid CSS color, or if it is currentColor, return false.
            // AD-HOC: No browser does this. They always return true.
            let Some(value) = color_value(main_thread, value) else {
                return true;
            };

            // 3. Set the selection's value to value.
            set_the_selections_value(main_thread, document, command, Some(&value));

            // 4. Return true.
            true
        }
        // https://w3c.github.io/editing/docs/execCommand/#the-bold-command
        Command::Bold => toggle_the_selections_value(main_thread, document, command, "bold", Some("normal")),
        Command::CreateLink => create_link_action(main_thread, document, value),
        // https://w3c.github.io/editing/docs/execCommand/#the-fontname-command
        Command::FontName => {
            // Set the selection's value to value, then return true.
            set_the_selections_value(main_thread, document, command, Some(value));
            true
        }
        Command::FontSize => font_size_action(main_thread, document, value),
        // https://w3c.github.io/editing/docs/execCommand/#the-italic-command
        Command::Italic => toggle_the_selections_value(main_thread, document, command, "italic", Some("normal")),
        // https://w3c.github.io/editing/docs/execCommand/#the-strikethrough-command
        Command::Strikethrough => toggle_the_selections_value(main_thread, document, command, "line-through", None),
        Command::Subscript | Command::Superscript => subscript_or_superscript_action(main_thread, document, command),
        // https://w3c.github.io/editing/docs/execCommand/#the-underline-command
        Command::Underline => toggle_the_selections_value(main_thread, document, command, "underline", None),
        Command::Unlink => unlink_action(main_thread, document),
    }
}

/// https://w3c.github.io/editing/docs/execCommand/#record-current-overrides
pub(crate) fn record_current_overrides(document: NodeRef) -> Vec<RecordedOverride> {
    // 1. Let overrides be a list of (string, string or boolean) ordered pairs, initially empty.
    let mut overrides = Vec::new();

    // 2. If there is a value override for "createLink", add ("createLink", value override for "createLink") to
    //    overrides.
    if let Some(value_override) = history::value_override(document, Command::CreateLink) {
        overrides.push(RecordedOverride {
            command: Command::CreateLink,
            value: OverrideValue::Value(value_override),
        });
    }

    // 3. For each command in the list "bold", "italic", "strikethrough", "subscript", "superscript", "underline", in
    //    order: if there is a state override for command, add (command, command's state override) to overrides.
    // INTEROP: Preserve the order in which inline styles were enabled so reconstructed typing style has the same nesting.
    for (command, state) in history::state_overrides(document) {
        overrides.push(RecordedOverride {
            command,
            value: OverrideValue::State(state),
        });
    }

    // 4. For each command in the list "fontName", "fontSize", "foreColor", "hiliteColor", in order: if there is a value
    //    override for command, add (command, command's value override) to overrides.
    for command in [
        Command::FontName,
        Command::FontSize,
        Command::ForeColor,
        Command::HiliteColor,
    ] {
        if let Some(value_override) = history::value_override(document, command) {
            overrides.push(RecordedOverride {
                command,
                value: OverrideValue::Value(value_override),
            });
        }
    }

    // 5. Return overrides.
    overrides
}

/// https://w3c.github.io/editing/docs/execCommand/#record-current-states-and-values
pub(crate) fn record_current_states_and_values(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
) -> Vec<RecordedOverride> {
    // 1. Let overrides be a list of (string, string or boolean) ordered pairs, initially empty.
    let mut overrides = Vec::new();

    // 2. Let node be the first formattable node effectively contained in the active range, or null if there is none.
    // 3. If node is null, return overrides.
    let Some(node) = first_formattable_node_effectively_contained(main_thread, document) else {
        return overrides;
    };

    // 4. Add ("createLink", node's effective command value for "createLink") to overrides.
    if let Some(value) = effective_command_value(main_thread, node, Command::CreateLink) {
        overrides.push(RecordedOverride {
            command: Command::CreateLink,
            value: OverrideValue::Value(value),
        });
    }

    // 5. For each command in the list "bold", "italic", "strikethrough", "subscript", "superscript", "underline", in
    //    order: if node's effective command value for command is one of its inline command activated values, add
    //    (command, true) to overrides, and otherwise add (command, false) to overrides.
    for command in [
        Command::Bold,
        Command::Italic,
        Command::Strikethrough,
        Command::Subscript,
        Command::Superscript,
        Command::Underline,
    ] {
        let state = has_inline_activated_value(main_thread, node, command);
        overrides.push(RecordedOverride {
            command,
            value: OverrideValue::State(state),
        });
    }

    // 6. For each command in the list "fontName", "foreColor", "hiliteColor", in order: add (command, command's value)
    //    to overrides.
    for command in [Command::FontName, Command::ForeColor, Command::HiliteColor] {
        let value = query_command_value(main_thread, node.document(), command);
        overrides.push(RecordedOverride {
            command,
            value: OverrideValue::Value(value),
        });
    }

    // 7. Add ("fontSize", node's effective command value for "fontSize") to overrides.
    if let Some(value) = effective_command_value(main_thread, node, Command::FontSize) {
        overrides.push(RecordedOverride {
            command: Command::FontSize,
            value: OverrideValue::Value(value),
        });
    }

    // 8. Return overrides.
    overrides
}

/// https://w3c.github.io/editing/docs/execCommand/#restore-states-and-values
pub(crate) fn restore_states_and_values(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    overrides: &[RecordedOverride],
) {
    // 1. Let node be the first formattable node effectively contained in the active range, or null if there is none.
    let Some(mut node) = first_formattable_node_effectively_contained(main_thread, document) else {
        // 3. Otherwise, for each (command, override) pair in overrides, in order:
        for recorded in overrides {
            match &recorded.value {
                // 1. If override is a boolean, set the state override for command to override.
                OverrideValue::State(state) => history::set_state_override(document, recorded.command, Some(*state)),
                // 2. If override is a string, set the value override for command to override.
                OverrideValue::Value(value) => history::set_value_override(document, recorded.command, Some(value)),
            }
        }
        return;
    };

    // 2. If node is not null,
    // INTEROP: Applying a state wraps the previously styled content. Reconstruct the innermost state first so
    //          earlier enabled styles remain outside later ones, while font values keep their existing order.
    let state_overrides: Vec<&RecordedOverride> = overrides
        .iter()
        .filter(|recorded| matches!(recorded.value, OverrideValue::State(_)))
        .collect();
    let mut remaining_state_overrides = state_overrides.len();

    // then for each (command, override) pair in overrides, in order:
    for recorded in overrides {
        let recorded = if matches!(recorded.value, OverrideValue::State(_)) {
            remaining_state_overrides -= 1;
            state_overrides[remaining_state_overrides]
        } else {
            recorded
        };
        let command = recorded.command;

        match &recorded.value {
            // 1. If override is a boolean, and queryCommandState(command) returns something different from override,
            //    take the action for command, with value equal to the empty string.
            OverrideValue::State(state) => {
                if query_command_state(main_thread, document, command) == *state {
                    continue;
                }
                take_the_action_for_command(main_thread, document, command, &ak::Utf16String::default());
            }
            OverrideValue::Value(value) => {
                // 2. Otherwise, if override is a string, and command is neither "createLink" nor "fontSize", and
                //    queryCommandValue(command) returns something not equivalent to override, take the action for
                //    command, with value equal to override.
                if !matches!(command, Command::CreateLink | Command::FontSize) {
                    if query_command_value(main_thread, document, command) == *value {
                        continue;
                    }
                    take_the_action_for_command(main_thread, document, command, value);
                }
                // 3. Otherwise, if override is a string; and command is "createLink"; and either there is a value
                //    override for "createLink" that is not equal to override, or there is no value override for
                //    "createLink" and node's effective command value for "createLink" is not equal to override: take
                //    the action for "createLink", with value equal to override.
                else if command == Command::CreateLink {
                    let differs = match history::value_override(document, Command::CreateLink) {
                        Some(value_override) => value_override != *value,
                        None => effective_command_value(main_thread, node, Command::CreateLink).as_ref() != Some(value),
                    };
                    if !differs {
                        continue;
                    }
                    take_the_action_for_command(main_thread, document, Command::CreateLink, value);
                }
                // 4. Otherwise, if override is a string; and command is "fontSize"; and either there is a value
                //    override for "fontSize" that is not equal to override, or there is no value override for
                //    "fontSize" and node's effective command value for "fontSize" is not loosely equivalent to
                //    override:
                else {
                    let differs = match history::value_override(document, Command::FontSize) {
                        Some(value_override) => value_override != *value,
                        None => {
                            let effective_value = effective_command_value(main_thread, node, Command::FontSize);
                            !crate::editing::formatting::values_are_loosely_equivalent(
                                main_thread,
                                Command::FontSize,
                                effective_value.as_ref(),
                                Some(value),
                                node,
                            )
                        }
                    };
                    if !differs {
                        continue;
                    }

                    // 1. Convert override to an integer number of pixels, and set override to the legacy font size
                    //    for the result.
                    let value = legacy_font_size_for(main_thread, &value.to_utf16(), Some(node));

                    // 2. Take the action for "fontSize", with value equal to override.
                    take_the_action_for_command(main_thread, document, Command::FontSize, &value);
                }
            }
        }

        // 5. Otherwise, continue this loop from the beginning.
        // NB: The arms above continue the loop where they take no action.

        // 6. Set node to the first formattable node effectively contained in the active range, if there is one.
        if let Some(new_formattable_node) = first_formattable_node_effectively_contained(main_thread, document) {
            node = new_formattable_node;
        }
    }
}

/// Sets the overrides among `overrides` that add formatting: the state overrides that are true, and the value
/// overrides.
///
/// NB: Moving the caret unsets the overrides, but the canonical point is equivalent to the old one. Keep the overrides
///     that add formatting, such as the ones that deleting the selection set to keep the formatting of deleted content.
pub(crate) fn restore_overrides_that_add_formatting(document: NodeRef, overrides: &[RecordedOverride]) {
    for recorded in overrides {
        match &recorded.value {
            OverrideValue::State(true) => history::set_state_override(document, recorded.command, Some(true)),
            OverrideValue::State(false) => {}
            OverrideValue::Value(value) => history::set_value_override(document, recorded.command, Some(value)),
        }
    }
}

/// Unsets the value override for "createLink", and the overrides of the formatting that a link has, the state override
/// for "underline" and the value override for "foreColor", if it was set. Answers whether it was.
pub(crate) fn unset_link_overrides(document: NodeRef) -> bool {
    let inherits_link_style = history::value_override(document, Command::CreateLink).is_some();
    history::set_value_override(document, Command::CreateLink, None);
    if inherits_link_style {
        history::set_state_override(document, Command::Underline, None);
        history::set_value_override(document, Command::ForeColor, None);
    }
    inherits_link_style
}

/// Unsets the link overrides of the document, see unset_link_overrides(), and removes the overrides that it unsets from
/// `overrides`, which "record current overrides" recorded.
pub(crate) fn unset_link_overrides_of(document: NodeRef, overrides: &mut Vec<RecordedOverride>) {
    let inherits_link_style = unset_link_overrides(document);
    overrides.retain(|recorded| {
        recorded.command != Command::CreateLink
            && !(inherits_link_style && matches!(recorded.command, Command::Underline | Command::ForeColor))
    });
}

/// How C++ hands a recorded override over: the command, as the index of its name in `Command`, whether it is a state
/// or a value, and the state, or the raw word of the value.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct EditingRecordedOverride {
    pub command: u8,
    /// 0 for a state that is false, 1 for a state that is true, and 2 for a value.
    pub kind: u8,
    /// The raw word of the value where it is one, or 0.
    pub value: usize,
}

/// The most overrides that "record current overrides" and "record current states and values" record.
pub const EDITING_MAXIMUM_RECORDED_OVERRIDES: usize = 11;

const COMMANDS: [Command; 13] = [
    Command::BackColor,
    Command::Bold,
    Command::CreateLink,
    Command::FontName,
    Command::FontSize,
    Command::ForeColor,
    Command::HiliteColor,
    Command::Italic,
    Command::Strikethrough,
    Command::Subscript,
    Command::Superscript,
    Command::Underline,
    Command::Unlink,
];

fn command_index(command: Command) -> u8 {
    COMMANDS
        .iter()
        .position(|&candidate| candidate == command)
        .expect("every command is in the list") as u8
}

/// The command that C++ names by the raw word `raw_command` of a string, if it is an inline formatting command.
///
/// # Safety
///
/// `raw_command` must be the raw word of a live string.
unsafe fn command_of_raw(raw_command: usize) -> Option<Command> {
    // SAFETY: Guaranteed by the caller.
    let name = unsafe { ak::Utf16FlyString::from_raw_borrowed(raw_command) };
    Command::from_name(name.as_units())
}

/// Runs `steps` with the main thread token and the node `node` is.
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
unsafe fn with_node<R>(node: &NodeCell, steps: impl FnOnce(&mut MainThread<'_>, NodeRef) -> R) -> R {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(node, &main_thread) };
    steps(&mut main_thread, node)
}

/// Whether to restore all the overrides, as "restore states and values" does, or only those that add formatting.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestoreOverrides {
    StatesAndValues,
    /// As "restore states and values" does after the delete or the forwardDelete command preserved the overrides.
    StatesAndValuesAfterDeletion,
    ThoseThatAddFormatting,
}

/// Records the current overrides of the document into `out`, which has room for EDITING_MAXIMUM_RECORDED_OVERRIDES of
/// them, and answers their number. C++ adopts the values.
/// https://w3c.github.io/editing/docs/execCommand/#record-current-overrides
///
/// # Safety
///
/// The document must be live, `out` must have room for EDITING_MAXIMUM_RECORDED_OVERRIDES entries, and the call must
/// be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_record_overrides(
    document: &NodeCell,
    out: *mut EditingRecordedOverride,
) -> usize {
    // SAFETY: Guaranteed by the caller.
    let overrides = unsafe { with_node(document, |_, document| record_current_overrides(document)) };
    let count = overrides.len();
    assert!(count <= EDITING_MAXIMUM_RECORDED_OVERRIDES);
    for (index, recorded) in overrides.into_iter().enumerate() {
        let (kind, value) = match recorded.value {
            OverrideValue::State(state) => (u8::from(state), 0),
            OverrideValue::Value(value) => (2, value.into_raw()),
        };
        // SAFETY: The caller made room for this many entries.
        unsafe {
            out.add(index).write(EditingRecordedOverride {
                command: command_index(recorded.command),
                kind,
                value,
            });
        }
    }
    count
}

/// Restores the `count` overrides from `overrides` that rust_editing_record_overrides() recorded, as `restore` says.
/// https://w3c.github.io/editing/docs/execCommand/#restore-states-and-values
///
/// # Safety
///
/// The document must be live, `overrides` must point to `count` entries whose values are live, and the call must be
/// made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_restore_overrides(
    document: &NodeCell,
    restore: RestoreOverrides,
    overrides: *const EditingRecordedOverride,
    count: usize,
) {
    // SAFETY: Guaranteed by the caller.
    let entries = unsafe { ak::slice_from_raw_parts(overrides, count) };
    let mut overrides: Vec<RecordedOverride> = entries
        .iter()
        .map(|entry| RecordedOverride {
            command: COMMANDS[usize::from(entry.command)],
            value: match entry.kind {
                0 => OverrideValue::State(false),
                1 => OverrideValue::State(true),
                // SAFETY: The value of the entry is live.
                _ => OverrideValue::Value(unsafe { ak::Utf16String::from_raw_borrowed(entry.value) }),
            },
        })
        .collect();
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(document, |main_thread, document| match restore {
            RestoreOverrides::StatesAndValues => restore_states_and_values(main_thread, document, &overrides),
            RestoreOverrides::StatesAndValuesAfterDeletion => {
                // INTEROP: A deleted link's inherited style must not recreate the link on the next keystroke.
                let focus = active_range_ref(main_thread, document).map(|range| {
                    let ((start_node, _), _) = range_boundary_points(main_thread, range);
                    NodeRef::from(start_node)
                });
                if overrides.iter().any(|recorded| recorded.command == Command::CreateLink)
                    && focus.is_some_and(|focus| {
                        !core::iter::successors(Some(focus), |node| node.parent())
                            .any(|node| node.class_id().is_a(NodeClassId::HTMLAnchorElement))
                    })
                {
                    overrides.retain(|recorded| {
                        !matches!(
                            recorded.command,
                            Command::CreateLink | Command::Underline | Command::ForeColor
                        )
                    });
                }
                restore_states_and_values(main_thread, document, &overrides);
            }
            RestoreOverrides::ThoseThatAddFormatting => restore_overrides_that_add_formatting(document, &overrides),
        });
    }
}

/// Takes the action for the inline formatting command that C++ names by the raw word `raw_command` of a string, with
/// the value whose raw word is `raw_value`, and answers what it returns.
/// https://w3c.github.io/editing/docs/execCommand/#take-the-action
///
/// # Safety
///
/// The document must be live, `raw_command` and `raw_value` must be the raw words of live strings, the command must be
/// an inline formatting command, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_inline_command_action(
    document: &NodeCell,
    raw_command: usize,
    raw_value: usize,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (command, value) = unsafe {
        (
            command_of_raw(raw_command).expect("the command is an inline formatting command"),
            ak::Utf16String::from_raw_borrowed(raw_value),
        )
    };
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(document, |main_thread, document| {
            take_the_action_for_command(main_thread, document, command, &value)
        })
    }
}

/// What queryCommandState() returns for the command that C++ names by the raw word `raw_command` of a string, where it
/// has no state of its own: false, but for an inline formatting command, whose state override or inline command
/// activated values define its state.
/// https://w3c.github.io/editing/docs/execCommand/#querycommandstate()
///
/// # Safety
///
/// The document must be live, `raw_command` must be the raw word of a live string, and the call must be made on the
/// main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_inline_command_state(document: &NodeCell, raw_command: usize) -> bool {
    // SAFETY: Guaranteed by the caller.
    let Some(command) = (unsafe { command_of_raw(raw_command) }) else {
        return false;
    };
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(document, |main_thread, document| {
            query_command_state(main_thread, document, command)
        })
    }
}

/// What queryCommandIndeterm() returns for the command that C++ names by the raw word `raw_command` of a string, where
/// it has no indeterminacy of its own: false, but for an inline formatting command.
/// https://w3c.github.io/editing/docs/execCommand/#querycommandindeterm()
///
/// # Safety
///
/// The document must be live, `raw_command` must be the raw word of a live string, and the call must be made on the
/// main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_inline_command_indeterminate(document: &NodeCell, raw_command: usize) -> bool {
    // SAFETY: Guaranteed by the caller.
    let Some(command) = (unsafe { command_of_raw(raw_command) }) else {
        return false;
    };
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(document, |main_thread, document| {
            query_command_indeterm(main_thread, document, command)
        })
    }
}

/// What queryCommandValue() returns for the inline formatting command that C++ names by the raw word `raw_command` of a
/// string, as the raw word of a new string, which C++ adopts.
/// https://w3c.github.io/editing/docs/execCommand/#querycommandvalue()
///
/// # Safety
///
/// The document must be live, `raw_command` must be the raw word of a live string, the command must be an inline
/// formatting command, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_inline_command_value(document: &NodeCell, raw_command: usize) -> usize {
    // SAFETY: Guaranteed by the caller.
    let command = unsafe { command_of_raw(raw_command) }.expect("the command is an inline formatting command");
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(document, |main_thread, document| {
            query_command_value(main_thread, document, command)
        })
    }
    .into_raw()
}

/// Unsets the state override and the value override of the document for every command.
/// https://w3c.github.io/editing/docs/execCommand/#state-override
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_reset_command_overrides(document: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    unsafe { with_node(document, |_, document| history::reset_overrides(document)) }
}

/// INTEROP: Chromium canonicalizes caret positions for editing into the nearest equivalent text position. An
///          element-level caret descends into adjacent editable leaf content, preferring the end of what comes before
///          it and then the start of what comes after it. Commands use the canonical point both between editing phases
///          and when recording their final selection in the editing history.
pub(crate) fn canonicalize_collapsed_selection_for_editing(main_thread: &mut MainThread<'_>, document: NodeRef) {
    let Some((start, end)) = active_range_points(main_thread, document) else {
        return;
    };
    if start != end {
        return;
    }

    let downstream = hooks::selection_focus_is_downstream(main_thread, document);
    let (node, offset) = canonical_location_for_editing(main_thread, document, (start.0, start.1 as usize, downstream));
    if node == start.0 && offset == start.1 as usize {
        return;
    }

    // NB: Moving the caret unsets the overrides, but the canonical point is equivalent to the old one. Keep the
    //     overrides that add formatting, such as the ones that deleting the selection set to keep the formatting of
    //     deleted content.
    let overrides = record_current_overrides(document);
    let offset = u32::try_from(offset).expect("an offset fits in an unsigned long");
    collapse_selection(main_thread, document, (node, offset));
    restore_overrides_that_add_formatting(document, &overrides);
}

/// See canonicalize_collapsed_selection_for_editing().
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_canonicalize_collapsed_selection(document: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    unsafe { with_node(document, canonicalize_collapsed_selection_for_editing) }
}

/// Calls collapse(`point`) on the selection of `document`.
fn collapse_selection(main_thread: &mut MainThread<'_>, document: NodeRef, point: BoundaryPoint) {
    hooks::change_selection(main_thread, document, SelectionChange::Collapse, Some(point));
}

/// Collapses the selection of `document` after `node`, at its parent and one plus its index.
fn collapse_selection_after(main_thread: &mut MainThread<'_>, document: NodeRef, node: NodeRef) {
    if let Some(parent) = node.parent() {
        let index = index_of(main_thread, node);
        collapse_selection(main_thread, document, (parent, index + 1));
    }
}

fn create_html_element(main_thread: &mut MainThread<'_>, document: NodeRef, name: &str) -> NodeRef {
    hooks::create_element_named(
        main_thread,
        document,
        &ak::Utf16FlyString::from_utf8(name),
        ElementCreation::HtmlNamespace,
    )
}

/// https://w3c.github.io/editing/docs/execCommand/#the-inserthorizontalrule-command
fn insert_horizontal_rule_action(main_thread: &mut MainThread<'_>, document: NodeRef) -> bool {
    // 1. Let start node, start offset, end node, and end offset be the active range's start and end nodes and offsets.
    let Some(range) = active_range(main_thread, document) else {
        return false;
    };
    let (mut start, mut end) = boundary_points_of(main_thread, range);

    // 2. While start offset is 0 and start node's parent is not null, set start offset to start node's index, then set
    //    start node to its parent.
    while start.1 == 0
        && let Some(parent) = start.0.parent()
    {
        start = (parent, index_of(main_thread, start.0));
    }

    // 3. While end offset is end node's length, and end node's parent is not null, set end offset to one plus end
    //    node's index, then set end node to its parent.
    while end.1 == length_of(main_thread, end.0)
        && let Some(parent) = end.0.parent()
    {
        end = (parent, index_of(main_thread, end.0) + 1);
    }

    // 4. Call collapse(start node, start offset) on the context object's selection.
    collapse_selection(main_thread, document, start);

    // 5. Call extend(end node, end offset) on the context object's selection.
    hooks::change_selection(main_thread, document, SelectionChange::Extend, Some(end));

    // 6. Delete the selection, with block merging false.
    delete_the_selection(main_thread, document, false, true, DeletionDirection::Forward);

    // 7. If the active range's start node is neither editable nor an editing host, return true.
    let Some((start, _)) = active_range_points(main_thread, document) else {
        return true;
    };
    if !is_editable_or_editing_host(main_thread, start.0) {
        return true;
    }

    // 8. If the active range's start node is a Text node and its start offset is zero, call collapse() on the context
    //    object's selection, with first argument the active range's start node's parent and second argument the active
    //    range's start node's index.
    if start.0.class_id().is_a(NodeClassId::Text)
        && start.1 == 0
        && let Some(parent) = start.0.parent()
    {
        let index = index_of(main_thread, start.0);
        collapse_selection(main_thread, document, (parent, index));
    }

    // 9. If the active range's start node is a Text node and its start offset is the length of its start node, call
    //    collapse() on the context object's selection, with first argument the active range's start node's parent, and
    //    the second argument one plus the active range's start node's index.
    if let Some((start, _)) = active_range_points(main_thread, document)
        && start.0.class_id().is_a(NodeClassId::Text)
        && start.1 == length_of(main_thread, start.0)
    {
        collapse_selection_after(main_thread, document, start.0);
    }

    // 10. Let hr be the result of calling createElement("hr") on the context object.
    let hr = create_html_element(main_thread, document, "hr");

    // 11. Run insertNode(hr) on the active range.
    // NB: The insertion throws where the active range starts in a comment, which deleting the selection can leave it
    //     in. Nothing is inserted then, so the command fails.
    if let Some(range) = active_range_ref(main_thread, document)
        && !history::insert_node_into_range(main_thread, range, hr)
    {
        return false;
    }

    // 12. Fix disallowed ancestors of hr.
    fix_disallowed_ancestors_of_node(main_thread, hr);

    // 13. Run collapse() on the context object's selection, with first argument hr's parent and the second argument
    //     equal to one plus hr's index.
    collapse_selection_after(main_thread, document, hr);

    // 14. Return true.
    true
}

/// https://w3c.github.io/editing/docs/execCommand/#the-insertimage-command
fn insert_image_action(main_thread: &mut MainThread<'_>, document: NodeRef, value: &ak::Utf16String) -> bool {
    // 1. If value is the empty string, return false.
    if value.as_units().is_empty() {
        return false;
    }

    // 2. Delete the selection, with strip wrappers false.
    // AD-HOC: Delete the selection, with strip wrappers *true*. Gecko/WebKit/Blink all remove inline elements that the
    //         deletion leaves empty around the insertion point — instead of keeping them as wrappers. WPT expectations
    //         follow the Gecko/WebKit/Blink behavior. The spec hasn't yet been updated to match.
    //         https://github.com/web-platform-tests/wpt/commit/38a8c54e7095713f7c290318480c68bb6f2322ef
    //         https://github.com/w3c/editing/issues/543
    delete_the_selection(main_thread, document, true, true, DeletionDirection::Forward);

    // 3. Let range be the active range.
    let Some(range) = active_range(main_thread, document) else {
        return true;
    };
    let (start, _) = boundary_points_of(main_thread, range);

    // 4. If the active range's start node is neither editable nor an editing host, return true.
    if !is_editable_or_editing_host(main_thread, start.0) {
        return true;
    }

    // 5. If range's start node is a block node whose sole child is a br, and its start offset is 0, remove its start
    //    node's child from it.
    if is_block_node(main_thread, start.0)
        && let Some(child) = start.0.first_child()
        && child.next_sibling().is_none()
        && is_br(child)
        && start.1 == 0
    {
        history::remove_node(main_thread, child);
    }

    // 6. Let img be the result of calling createElement("img") on the context object.
    let img = create_html_element(main_thread, document, "img");

    // 7. Run setAttribute("src", value) on img.
    history::set_attribute_value(main_thread, img, &ak::Utf16FlyString::from_utf8("src"), value.clone());

    // AD-HOC: Gecko/WebKit/Blink all split ancestor inline elements around the insertion point, instead of inserting
    //         the image into them as the spec's step 8 specifies. WPT expectations follow the Gecko/WebKit/Blink
    //         behavior. The spec hasn't yet been updated to match.
    //         https://github.com/web-platform-tests/wpt/commit/38a8c54e7095713f7c290318480c68bb6f2322ef
    //         https://github.com/w3c/editing/issues/543
    let (start, _) = boundary_points_of(main_thread, range);
    let mut topmost_inline_element = None;
    let mut candidate = Some(start.0);
    while let Some(current) = candidate {
        if is_editing_host(main_thread, current) || is_block_node(main_thread, current) {
            break;
        }
        if current.is_element() {
            topmost_inline_element = Some(current);
        }
        candidate = current.parent();
    }
    if let Some(topmost_inline_element) = topmost_inline_element {
        let (mut current, mut offset) = start;
        loop {
            let parent = current
                .parent()
                .expect("an inline element below the editing host has a parent");
            let gap_offset = if current.class_id().is_a(NodeClassId::Text) {
                if offset > 0 && offset < length_of(main_thread, current) {
                    history::split_text(main_thread, current, offset as usize);
                }
                index_of(main_thread, current) + u32::from(offset > 0)
            } else if !current.is_element() {
                // Nodes that can't be split and can't contain children to redistribute — such as comments — are kept
                // intact, and the gap is placed before them.
                index_of(main_thread, current)
            } else if offset > 0 && offset < child_count(current) {
                let left_part = history::clone_node(main_thread, current);
                history::insert_node_before(main_thread, left_part, parent, Some(current));
                for index in 0..offset {
                    let child = current.first_child().expect("current has more children than offset");
                    let active_range = active_range(main_thread, document);
                    move_node_preserving_ranges(main_thread, active_range, child, left_part, index);
                }
                index_of(main_thread, current)
            } else {
                index_of(main_thread, current) + u32::from(offset > 0)
            };
            if current == topmost_inline_element {
                let child = child_at_index(parent, gap_offset as usize);
                history::insert_node_before(main_thread, img, parent, child);
                break;
            }
            current = parent;
            offset = gap_offset;
        }
    } else {
        // 8. Run insertNode(img) on range.
        // NB: The insertion throws where range starts in a comment, which deleting the selection can leave it in.
        //     Nothing is inserted then, so the command fails.
        // SAFETY: The selection keeps its range alive.
        if !history::insert_node_into_range(main_thread, unsafe { range.as_ref() }, img) {
            return false;
        }
    }

    // 9. Let selection be the result of calling getSelection() on the context object.
    // 10. Run collapse() on selection, with first argument equal to the parent of img and the second argument equal to
    //     one plus the index of img.
    collapse_selection_after(main_thread, document, img);

    // 11. Return true.
    true
}

/// https://w3c.github.io/editing/docs/execCommand/#the-removeformat-command
fn remove_format_action(main_thread: &mut MainThread<'_>, document: NodeRef) -> bool {
    with_rooted_nodes(main_thread, |main_thread, elements_to_remove| {
        // 1. Let elements to remove be a list of every removeFormat candidate effectively contained in the active
        //    range.
        if let Some(range) = active_range_ref(main_thread, document) {
            for_each_node_effectively_contained(
                main_thread,
                range,
                EffectivelyContainedFilter::RemoveFormatCandidate,
                |_, node| {
                    elements_to_remove.push(node);
                    true
                },
            );
        }

        // 2. For each element in elements to remove:
        for index in 0..elements_to_remove.len() {
            let element = elements_to_remove.get(index);

            // 1. While element has children, insert the first child of element into the parent of element immediately
            //    before element, preserving ranges.
            let mut element_index = index_of(main_thread, element);
            while let Some(child) = element.first_child()
                && let Some(parent) = element.parent()
            {
                let active_range = active_range(main_thread, document);
                move_node_preserving_ranges(main_thread, active_range, child, parent, element_index);
                element_index += 1;
            }

            // 2. Remove element from its parent.
            history::remove_node(main_thread, element);
        }
    });

    // 3. If the active range's start node is an editable Text node, and its start offset is neither zero nor its start
    //    node's length, call splitText() on the active range's start node, with argument equal to the active range's
    //    start offset. Then set the active range's start node to the result, and its start offset to zero.
    let Some(range) = active_range(main_thread, document) else {
        return true;
    };
    let (start, _) = boundary_points_of(main_thread, range);
    if is_editable(main_thread, start.0)
        && start.0.class_id().is_a(NodeClassId::Text)
        && start.1 != 0
        && start.1 != length_of(main_thread, start.0)
        && let Some(new_node) = history::split_text(main_thread, start.0, start.1 as usize)
    {
        set_range_boundary(main_thread, range, (new_node, 0), StartOrEnd::Start);
    }

    // 4. If the active range's end node is an editable Text node, and its end offset is neither zero nor its end node's
    //    length, call splitText() on the active range's end node, with argument equal to the active range's end offset.
    let (_, end) = boundary_points_of(main_thread, range);
    if is_editable(main_thread, end.0)
        && end.0.class_id().is_a(NodeClassId::Text)
        && end.1 != 0
        && end.1 != length_of(main_thread, end.0)
    {
        history::split_text(main_thread, end.0, end.1 as usize);
    }

    with_rooted_nodes(main_thread, |main_thread, node_list| {
        // 5. Let node list consist of all editable nodes effectively contained in the active range.
        if let Some(range) = active_range_ref(main_thread, document) {
            for_each_node_effectively_contained(main_thread, range, EffectivelyContainedFilter::Editable, |_, node| {
                node_list.push(node);
                true
            });
        }

        // 6. For each node in node list, while node's parent is a removeFormat candidate in the same editing host as
        //    node, split the parent of the one-node list consisting of node.
        for index in 0..node_list.len() {
            let node = node_list.get(index);
            while let Some(parent) = node.parent()
                && is_remove_format_candidate(main_thread, parent)
                && is_in_same_editing_host(main_thread, parent, node)
            {
                let active_range = active_range(main_thread, document);
                split_the_parent_of_nodes(main_thread, active_range, &[node]);
            }
        }
    });

    // 7. For each of the entries in the following list, in the given order, set the selection's value to null, with
    //    command as given.
    //    1. subscript
    //    2. bold
    //    3. fontName
    //    4. fontSize
    //    5. foreColor
    //    6. hiliteColor
    //    7. italic
    //    8. strikethrough
    //    9. underline
    for command in [
        Command::Subscript,
        Command::Bold,
        Command::FontName,
        Command::FontSize,
        Command::ForeColor,
        Command::HiliteColor,
        Command::Italic,
        Command::Strikethrough,
        Command::Underline,
    ] {
        set_the_selections_value(main_thread, document, command, None);
    }

    // 8. Return true.
    true
}

/// The commands that rust_editing_command_action() takes the action for.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditingCommand {
    InsertHorizontalRule,
    InsertHTML,
    InsertImage,
    InsertLineBreak,
    InsertParagraph,
    InsertText,
    RemoveFormat,
}

/// Takes the action for `command`, with the value whose raw word is `raw_value`, and answers what it returns.
/// https://w3c.github.io/editing/docs/execCommand/#take-the-action
///
/// # Safety
///
/// The document must be live, `raw_value` must be the raw word of a live string, and the call must be made on the main
/// thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_command_action(
    document: &NodeCell,
    command: EditingCommand,
    raw_value: usize,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let value = unsafe { ak::Utf16String::from_raw_borrowed(raw_value) };
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(document, |main_thread, document| match command {
            EditingCommand::InsertHorizontalRule => insert_horizontal_rule_action(main_thread, document),
            EditingCommand::InsertHTML => insert_html(main_thread, document, InsertedHtml::Markup(&value)),
            EditingCommand::InsertImage => insert_image_action(main_thread, document, &value),
            EditingCommand::InsertLineBreak => insert_linebreak_action(main_thread, document),
            EditingCommand::InsertParagraph => insert_paragraph_action(main_thread, document),
            EditingCommand::InsertText => insert_text_action(main_thread, document, value.as_units()),
            EditingCommand::RemoveFormat => remove_format_action(main_thread, document),
        })
    }
}

/// Takes the action for the insertHTML command with the fragment `fragment` that a user paste made of the HTML it
/// sanitized, which is inserted as is, and answers what it returns.
/// https://w3c.github.io/editing/docs/execCommand/#the-inserthtml-command
///
/// # Safety
///
/// The document and the fragment must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_insert_pasted_fragment(document: &NodeCell, fragment: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The document and the fragment are live.
    let (document, fragment) = unsafe {
        (
            NodeRef::from_cell(document, &main_thread),
            NodeRef::from_cell(fragment, &main_thread),
        )
    };
    insert_html(&mut main_thread, document, InsertedHtml::Fragment(fragment))
}
