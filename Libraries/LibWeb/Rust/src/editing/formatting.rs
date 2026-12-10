/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The algorithms of the editing specification that change the formatting of nodes: the values of the inline
//! formatting commands, wrapping, indenting, justifying and toggling lists.
//! https://w3c.github.io/editing/docs/execCommand/#assorted-common-algorithms
//! https://w3c.github.io/editing/docs/execCommand/#inline-formatting-commands
//! https://w3c.github.io/editing/docs/execCommand/#block-formatting-commands

use core::ops::ControlFlow;
use core::ptr::NonNull;

use ak::Utf16StringUnits;

use crate::css::property_metadata::property_id;
use crate::css::serialize::serialize_style_value_to_utf16;
use crate::css::style_value::StyleValueData;
use crate::dom::attributes::synchronize_attribute;
use crate::dom::editability;
use crate::dom::hooks::{self, CommandOverrideChange, CreatedElementName, ElementCreation};
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::range::{
    RangeCell, RangeException, RelativeBoundaryPointPosition, StartOrEnd, position_of_boundary_point,
    range_boundary_points, set_the_start_or_end,
};
use crate::dom::rooted_nodes::{RootedNodes, with_rooted_nodes};
use crate::dom::strings::{equals_ignoring_ascii_case, units_equal, units_equal_ascii};
use crate::editing::algorithms::{
    BoundaryPoint, EffectivelyContainedFilter, JustifyAlignment, NodeOrName, active_range, alignment_value_of_node,
    block_extend_a_range, declared_value, for_each_node_effectively_contained, index_of, is_allowed_child_of_node,
    is_block_node, is_br, is_html_element, is_in_same_editing_host, is_inline_node, is_invisible_node, is_list,
    is_modifiable_element, is_prohibited_paragraph_child, is_visible_node, length_of, local_name,
    move_node_preserving_ranges, next_in_pre_order, normalize_sublists_in_node, property_in_style_attribute,
    remove_extraneous_line_breaks_at_the_end_of_node, remove_extraneous_line_breaks_before_node,
    remove_node_preserving_its_descendants, resolved_display, split_the_parent_of_nodes,
};
use crate::editing::command_values::{
    Command, effective_command_value, is_indentation_element, is_simple_indentation_element,
    is_simple_modifiable_element, specified_command_value,
};
use crate::editing::history;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// A value of a command: a string, or null.
pub(crate) type Value<'a> = Option<&'a ak::Utf16String>;

/// The commands whose values "record the values" records, in that order.
/// https://w3c.github.io/editing/docs/execCommand/#record-the-values
const RECORDED_COMMANDS: [Command; 9] = [
    Command::Subscript,
    Command::Bold,
    Command::FontName,
    Command::FontSize,
    Command::ForeColor,
    Command::HiliteColor,
    Command::Italic,
    Command::Strikethrough,
    Command::Underline,
];

/// The values of the fontSize command that name a legacy font size, from 1 to 7.
const NAMED_FONT_SIZES: [&str; 7] = [
    "x-small",
    "small",
    "medium",
    "large",
    "x-large",
    "xx-large",
    "xxx-large",
];

fn string(ascii: &str) -> ak::Utf16String {
    ak::Utf16String::from_ascii(ascii.as_bytes())
}

fn fly_string(ascii: &str) -> ak::Utf16FlyString {
    ak::Utf16FlyString::from_utf8(ascii)
}

fn value_is(value: Value<'_>, ascii: &str) -> bool {
    value.is_some_and(|value| units_equal_ascii(value.as_units(), ascii))
}

fn is_element_named(node: NodeRef, name: Utf16StringUnits<'_>) -> bool {
    local_name(&node).is_some_and(|local_name| units_equal(local_name, name))
}

fn is_html_element_named_units(node: NodeRef, name: Utf16StringUnits<'_>) -> bool {
    is_html_element(node) && is_element_named(node, name)
}

fn has_attributes(node: NodeRef) -> bool {
    node.element_core()
        .is_some_and(|element| !element.attributes().is_empty())
}

fn is_editable(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    editability::is_editable(main_thread, node)
}

fn is_allowed_child_of_name(main_thread: &MainThread<'_>, node: NodeRef, name: &str) -> bool {
    is_allowed_child_of_node(
        main_thread,
        NodeOrName::Node(node),
        NodeOrName::Name(Utf16StringUnits::Ascii(name.as_bytes())),
    )
}

/// Pushes the children of `node` to `list`.
fn push_children(list: &mut RootedNodes<'_>, node: NodeRef) {
    let mut child = node.first_child();
    while let Some(current) = child {
        list.push(current);
        child = current.next_sibling();
    }
}

/// The number of children of `node`.
fn child_count(node: NodeRef) -> u32 {
    u32::try_from(core::iter::successors(node.first_child(), |child| child.next_sibling()).count())
        .expect("a child count fits in an unsigned long")
}

/// Whether `a` is before `b` in tree order.
fn is_before_in_tree_order(main_thread: &MainThread<'_>, a: NodeRef, b: NodeRef) -> bool {
    a != b
        && position_of_boundary_point((a.read(main_thread), 0), (b.read(main_thread), 0))
            == RelativeBoundaryPointPosition::Before
}

/// Sets the start or the end of `range` to `point`, as setStart() or setEnd() does, which must not throw.
fn set_range_boundary(
    main_thread: &mut MainThread<'_>,
    range: NonNull<RangeCell>,
    point: BoundaryPoint,
    start_or_end: StartOrEnd,
) {
    // SAFETY: The range is the live active range.
    let core = unsafe { range.as_ref() }.core();
    let exception = set_the_start_or_end(main_thread, core, point.0.read(main_thread), point.1, start_or_end);
    assert!(exception == RangeException::None, "the boundary point is valid");
    hooks::range_boundary_points_set(main_thread, range);
}

/// The boundary points of the range `range`.
fn boundary_points_of(main_thread: &MainThread<'_>, range: NonNull<RangeCell>) -> (BoundaryPoint, BoundaryPoint) {
    // SAFETY: The range is live.
    let ((start_node, start_offset), (end_node, end_offset)) =
        range_boundary_points(main_thread, unsafe { range.as_ref() });
    (
        (NodeRef::from(start_node), start_offset),
        (NodeRef::from(end_node), end_offset),
    )
}

/// Whether `node` is contained in the range from `start` to `end`.
/// https://dom.spec.whatwg.org/#contained
fn is_contained(main_thread: &MainThread<'_>, node: NodeRef, start: BoundaryPoint, end: BoundaryPoint) -> bool {
    // A node node is contained in a live range range if node's root is range's root, and (node, 0) is after range's
    // start, and (node, node's length) is before range's end.
    node.root() == start.0.root()
        && position_of_boundary_point((node.read(main_thread), 0), (start.0.read(main_thread), start.1))
            == RelativeBoundaryPointPosition::After
        && position_of_boundary_point(
            (node.read(main_thread), length_of(main_thread, node)),
            (end.0.read(main_thread), end.1),
        ) == RelativeBoundaryPointPosition::Before
}

/// Calls `callback` for each node contained in the range from `start` to `end`, in tree order, until it breaks.
fn for_each_contained_node(
    main_thread: &mut MainThread<'_>,
    (start, end): (BoundaryPoint, BoundaryPoint),
    mut callback: impl FnMut(&mut MainThread<'_>, NodeRef) -> ControlFlow<()>,
) {
    let mut past_end = Some(end.0);
    while let Some(current) = past_end
        && current.next_sibling().is_none()
    {
        past_end = current.parent();
    }
    let past_end = past_end.and_then(NodeRef::next_sibling);

    let mut node = Some(start.0);
    while let Some(current) = node
        && Some(current) != past_end
    {
        if is_contained(main_thread, current, start, end) && callback(main_thread, current).is_break() {
            return;
        }
        node = next_in_pre_order(current, None);
    }
}

/// Pushes to `list` each node contained in the range from `start` to `end`, in tree order, for which `filter` holds,
/// which is given the list as it is so far.
fn push_contained_nodes(
    main_thread: &mut MainThread<'_>,
    range: (BoundaryPoint, BoundaryPoint),
    list: &mut RootedNodes<'_>,
    mut filter: impl FnMut(&mut MainThread<'_>, &RootedNodes<'_>, NodeRef) -> bool,
) {
    for_each_contained_node(main_thread, range, |main_thread, node| {
        if filter(main_thread, list, node) {
            list.push(node);
        }
        ControlFlow::Continue(())
    });
}

/// Whether `ancestor` is an ancestor of `node`.
fn is_ancestor_of(ancestor: NodeRef, node: NodeRef) -> bool {
    core::iter::successors(node.parent(), |parent| parent.parent()).any(|parent| parent == ancestor)
}

impl Command {
    /// The name of the command.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::BackColor => "backColor",
            Self::Bold => "bold",
            Self::CreateLink => "createLink",
            Self::FontName => "fontName",
            Self::FontSize => "fontSize",
            Self::ForeColor => "foreColor",
            Self::HiliteColor => "hiliteColor",
            Self::Italic => "italic",
            Self::Strikethrough => "strikethrough",
            Self::Subscript => "subscript",
            Self::Superscript => "superscript",
            Self::Underline => "underline",
            Self::Unlink => "unlink",
        }
    }

    /// https://w3c.github.io/editing/docs/execCommand/#inline-command-activated-values
    pub(crate) fn inline_activated_values(self) -> &'static [&'static str] {
        match self {
            Self::Bold => &["bold", "600", "700", "800", "900"],
            Self::Italic => &["italic", "oblique"],
            Self::Strikethrough => &["line-through"],
            Self::Subscript => &["subscript"],
            Self::Superscript => &["superscript"],
            Self::Underline => &["underline"],
            Self::BackColor
            | Self::CreateLink
            | Self::FontName
            | Self::FontSize
            | Self::ForeColor
            | Self::HiliteColor
            | Self::Unlink => &[],
        }
    }

    /// Whether the command has a value specified.
    /// https://w3c.github.io/editing/docs/execCommand/#value
    fn has_value(self) -> bool {
        matches!(
            self,
            Self::BackColor | Self::FontName | Self::FontSize | Self::ForeColor | Self::HiliteColor
        )
    }
}

/// https://w3c.github.io/editing/docs/execCommand/#equivalent-values
pub(crate) fn values_are_equivalent(
    main_thread: &mut MainThread<'_>,
    command: Command,
    a: Value<'_>,
    b: Value<'_>,
    context: Option<NodeRef>,
) -> bool {
    // Two quantities are equivalent values for a command if either both are null,
    let (a, b) = match (a, b) {
        (None, None) => return true,
        // NB: Both need to be strings for all remaining conditions.
        (Some(a), Some(b)) => (a, b),
        _ => return false,
    };

    // or both are strings and the command defines equivalent values and they match the definition.
    if matches!(command, Command::BackColor | Command::ForeColor | Command::HiliteColor) {
        // Either both strings are valid CSS colors and have the same red, green, blue, and alpha components, or neither
        // string is a valid CSS color.
        let a_color = hooks::parse_a_css_color(main_thread, a, context).rgba;
        let b_color = hooks::parse_a_css_color(main_thread, b, context).rgba;
        return a_color == b_color;
    }
    if command == Command::Bold {
        // Either the two strings are equal, or one is "bold" and the other is "700", or one is "normal" and the other
        // is "400".
        if a == b {
            return true;
        }
        let either_is = |ascii: &str| *a == ascii || *b == ascii;
        return (either_is("bold") && either_is("700")) || (either_is("normal") && either_is("400"));
    }

    // or both are strings and they're equal and the command does not define any equivalent values,
    a == b
}

/// https://w3c.github.io/editing/docs/execCommand/#loosely-equivalent-values
pub(crate) fn values_are_loosely_equivalent(
    main_thread: &mut MainThread<'_>,
    command: Command,
    a: Value<'_>,
    b: Value<'_>,
    context: NodeRef,
) -> bool {
    // Two quantities are loosely equivalent values for a command if either they are equivalent values for the command,
    if values_are_equivalent(main_thread, command, a, b, Some(context)) {
        return true;
    }

    // or if the command is the fontSize command; one of the quantities is one of "x-small", "small", "medium", "large",
    // "x-large", "xx-large", or "xxx-large"; and the other quantity is the resolved value of "font-size" on a font
    // element whose size attribute has the corresponding value set ("1" through "7" respectively).
    let (Command::FontSize, Some(a), Some(b)) = (command, a, b) else {
        return false;
    };
    const SIZE_QUANTITIES: [&str; 7] = ["1", "2", "3", "4", "5", "6", "7"];
    let named_index = |value: &ak::Utf16String| NAMED_FONT_SIZES.iter().position(|name| *value == *name);
    let index = |value: &ak::Utf16String| {
        named_index(value).or_else(|| SIZE_QUANTITIES.iter().position(|size| *value == *size))
    };
    let a_index = index(a);
    if a_index.is_some() && a_index == index(b) {
        return true;
    }

    // NB: Compare the resolved value of "font-size" with the font sizes of font elements with each size attribute.
    // NB: The font elements are taken to sit where context does, so they share its font family.
    let resolved_value_index = |main_thread: &mut MainThread<'_>, quantity: &ak::Utf16String| -> Option<usize> {
        let units = quantity.to_utf16();
        if !units.ends_with(&[u16::from(b'p'), u16::from(b'x')]) {
            return None;
        }
        crate::editing::algorithms::legacy_font_size_index_of(main_thread, &units, context)
    };
    if let Some(a_named_index) = named_index(a)
        && Some(a_named_index) == resolved_value_index(main_thread, b)
    {
        return true;
    }
    if let Some(b_named_index) = named_index(b)
        && Some(b_named_index) == resolved_value_index(main_thread, a)
    {
        return true;
    }
    false
}

fn specified_value_of(main_thread: &mut MainThread<'_>, node: NodeRef, command: Command) -> Option<ak::Utf16String> {
    specified_command_value(main_thread, node, command)
}

/// Whether the effective command value of `command` is loosely equivalent to `new_value` on `node`.
fn effective_value_is_loosely_equivalent(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    command: Command,
    new_value: Value<'_>,
) -> bool {
    let effective_value = effective_command_value(main_thread, node, command);
    values_are_loosely_equivalent(main_thread, command, effective_value.as_ref(), new_value, node)
}

/// Whether `node` is an Element whose specified command value for `command` is neither null nor equivalent to `value`.
fn has_other_specified_value(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    command: Command,
    value: Value<'_>,
) -> bool {
    if !node.is_element() {
        return false;
    }
    let specified_value = specified_value_of(main_thread, node, command);
    specified_value.is_some()
        && !values_are_equivalent(main_thread, command, specified_value.as_ref(), value, Some(node))
}

/// The inclusive ancestor of `node`, or of its parent where it is not an Element, whose specified command value for
/// `command` is not null, or the first ancestor of it that is not an Element, if any.
fn ancestor_with_specified_value(main_thread: &mut MainThread<'_>, node: NodeRef, command: Command) -> Option<NodeRef> {
    // 1. Let ancestor equal node.
    let mut ancestor = Some(node);

    // 2. If ancestor is not an Element, set it to its parent.
    if !node.is_element() {
        ancestor = node.parent();
    }

    // 3. While ancestor is an Element and its specified command value for command is null, set it to its parent.
    while let Some(current) = ancestor
        && current.is_element()
        && specified_value_of(main_thread, current, command).is_none()
    {
        ancestor = current.parent();
    }
    ancestor
}

/// https://w3c.github.io/editing/docs/execCommand/#record-the-values
///
/// The values are those of each node of `node_list`, for each command of RECORDED_COMMANDS in turn.
pub(crate) fn record_the_values_of_nodes(
    main_thread: &mut MainThread<'_>,
    node_list: &[NodeRef],
) -> Vec<Option<ak::Utf16String>> {
    // 1. Let values be a list of (node, command, specified command value) triples, initially empty.
    let mut values = Vec::with_capacity(node_list.len() * RECORDED_COMMANDS.len());

    // 2. For each node in node list, for each command in the list "subscript", "bold", "fontName",
    //    "fontSize", "foreColor", "hiliteColor", "italic", "strikethrough", and "underline" in that
    //    order:
    for &node in node_list {
        for command in RECORDED_COMMANDS {
            // 1. Let ancestor equal node.
            // 2. If ancestor is not an Element, set it to its parent.
            // 3. While ancestor is an Element and its specified command value for command is null, set
            //    it to its parent.
            let ancestor = ancestor_with_specified_value(main_thread, node, command);

            // 4. If ancestor is an Element, add (node, command, ancestor's specified command value for
            //    command) to values. Otherwise add (node, command, null) to values.
            values.push(match ancestor {
                Some(ancestor) if ancestor.is_element() => specified_value_of(main_thread, ancestor, command),
                _ => None,
            });
        }
    }

    // 3. Return values.
    values
}

/// https://w3c.github.io/editing/docs/execCommand/#restore-the-values
///
/// `values` are those that record_the_values_of_nodes() recorded for `node_list`, which the caller roots.
pub(crate) fn restore_the_values_of_nodes(
    main_thread: &mut MainThread<'_>,
    node_list: &[NodeRef],
    values: &[Option<ak::Utf16String>],
) {
    // 1. For each (node, command, value) triple in values:
    for (index, value) in values.iter().enumerate() {
        let node = node_list[index / RECORDED_COMMANDS.len()];
        let command = RECORDED_COMMANDS[index % RECORDED_COMMANDS.len()];
        let value = value.as_ref();

        // 1. Let ancestor equal node.
        // 2. If ancestor is not an Element, set it to its parent.
        // 3. While ancestor is an Element and its specified command value for command is null, set it to its parent.
        let ancestor =
            ancestor_with_specified_value(main_thread, node, command).filter(|ancestor| ancestor.is_element());

        // 4. If value is null and ancestor is an Element, push down values on node for command, with new value null.
        if value.is_none() && ancestor.is_some() {
            push_down_values(main_thread, command, node, None);
            continue;
        }

        // 5. Otherwise, if ancestor is an Element and its specified command value for command is not equivalent to
        //    value, or if ancestor is not an Element and value is not null, force the value of command to value on
        //    node.
        let should_force = match ancestor {
            Some(ancestor) => {
                let ancestor_value = specified_value_of(main_thread, ancestor, command);
                !values_are_equivalent(main_thread, command, ancestor_value.as_ref(), value, Some(node))
            }
            None => value.is_some(),
        };
        if should_force {
            force_the_value(main_thread, node, command, value);
        }
    }
}

/// https://w3c.github.io/editing/docs/execCommand/#set-the-tag-name
pub(crate) fn set_the_tag_name(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    new_name: &ak::Utf16FlyString,
) -> NodeRef {
    // 1. If element is an HTML element with local name equal to new name, return element.
    if is_html_element_named_units(element, new_name.as_units()) {
        return element;
    }

    // 2. If element's parent is null, return element.
    let Some(parent) = element.parent() else {
        return element;
    };

    // 3. Let replacement element be the result of calling createElement(new name) on the ownerDocument of element.
    let replacement_element = hooks::create_element_named(
        main_thread,
        element.document(),
        new_name,
        ElementCreation::CreateElementMethod,
    );

    // 4. Insert replacement element into element's parent immediately before element.
    history::insert_node_before(main_thread, replacement_element, parent, Some(element));

    // 5. Copy all attributes of element to replacement element, in order.
    synchronize_attribute(main_thread, element, || true);
    let mut index = 0;
    while let Some((name, value)) = element
        .element_core()
        .expect("element is an element")
        .attributes()
        .get(index)
        .map(|attribute| {
            (
                attribute.name().as_string().to_fly_string(),
                attribute.value().to_utf16_string(),
            )
        })
    {
        history::set_attribute_value(main_thread, replacement_element, &name, value);
        index += 1;
    }

    // 6. While element has children, append the first child of element as the last child of replacement element, preserving ranges.
    let active_range = active_range(main_thread, element.document());
    while let Some(child) = element.first_child() {
        let index = child_count(replacement_element);
        move_node_preserving_ranges(main_thread, active_range, child, replacement_element, index);
    }

    // 7. Remove element from its parent.
    history::remove_node(main_thread, element);

    // 8. Return replacement element.
    replacement_element
}

/// https://w3c.github.io/editing/docs/execCommand/#wrap
///
/// The caller roots the nodes of `node_list`, which is not empty.
pub(crate) fn wrap(
    main_thread: &mut MainThread<'_>,
    node_list: &[NodeRef],
    mut sibling_criteria: impl FnMut(&mut MainThread<'_>, NodeRef) -> bool,
    new_parent_instructions: impl FnOnce(&mut MainThread<'_>) -> Option<NodeRef>,
    preserve_preceding_line_break: bool,
) -> Option<NodeRef> {
    // 1. If every member of node list is invisible, and none is a br, return null and abort these steps.
    if !node_list
        .iter()
        .any(|&node| is_visible_node(main_thread, node) || is_br(node))
    {
        return None;
    }

    // 2. If node list's first member's parent is null, return null and abort these steps.
    node_list[0].parent()?;

    with_rooted_nodes(main_thread, |main_thread, preceding| {
        // 4. While node list's first member's previousSibling is invisible, prepend it to node list.
        // NB: The siblings are collected in reverse order here, and put before the other members below.
        let mut extended_last = *node_list.last().expect("the node list is not empty");

        // 3. If node list's last member is an inline node that's not a br, and node list's last member's nextSibling is a
        //    br, append that br to node list.
        let mut appended_br = None;
        if is_inline_node(main_thread, extended_last)
            && !is_br(extended_last)
            && let Some(next_sibling) = extended_last.next_sibling()
            && is_br(next_sibling)
        {
            appended_br = Some(next_sibling);
            extended_last = next_sibling;
        }

        let mut first = node_list[0];
        while let Some(previous_sibling) = first.previous_sibling()
            && is_invisible_node(main_thread, previous_sibling)
        {
            preceding.push(previous_sibling);
            first = previous_sibling;
        }

        with_rooted_nodes(main_thread, |main_thread, list| {
            for index in (0..preceding.len()).rev() {
                list.push(preceding.get(index));
            }
            for &node in node_list {
                list.push(node);
            }
            if let Some(br) = appended_br {
                list.push(br);
            }

            // 5. While node list's last member's nextSibling is invisible, append it to node list.
            while let Some(next_sibling) = extended_last.next_sibling()
                && is_invisible_node(main_thread, next_sibling)
            {
                list.push(next_sibling);
                extended_last = next_sibling;
            }

            wrap_steps(
                main_thread,
                list,
                &mut sibling_criteria,
                new_parent_instructions,
                preserve_preceding_line_break,
            )
        })
    })
}

/// The steps of wrap() from step 6 on, for the node list `list`.
fn wrap_steps(
    main_thread: &mut MainThread<'_>,
    list: &RootedNodes<'_>,
    sibling_criteria: &mut impl FnMut(&mut MainThread<'_>, NodeRef) -> bool,
    new_parent_instructions: impl FnOnce(&mut MainThread<'_>) -> Option<NodeRef>,
    preserve_preceding_line_break: bool,
) -> Option<NodeRef> {
    let first_member = list.get(0);
    let last_member = list.last();

    // 6. If the previousSibling of the first member of node list is editable and running sibling criteria on it returns
    //    true, let new parent be the previousSibling of the first member of node list.
    let new_parent = if let Some(previous_sibling) = first_member.previous_sibling()
        && is_editable(main_thread, previous_sibling)
        && sibling_criteria(main_thread, previous_sibling)
    {
        Some(previous_sibling)
    }
    // 7. Otherwise, if the nextSibling of the last member of node list is editable and running sibling criteria on it
    //    returns true, let new parent be the nextSibling of the last member of node list.
    else if let Some(next_sibling) = last_member.next_sibling()
        && is_editable(main_thread, next_sibling)
        && sibling_criteria(main_thread, next_sibling)
    {
        Some(next_sibling)
    }
    // 8. Otherwise, run new parent instructions, and let new parent be the result.
    else {
        new_parent_instructions(main_thread)
    };

    // 9. If new parent is null, abort these steps and return null.
    let new_parent = new_parent?;
    let document = new_parent.document();

    // 10. If new parent's parent is null:
    if new_parent.parent().is_none() {
        // 1. Insert new parent into the parent of the first member of node list immediately before the first member of
        //    node list.
        let parent = first_member
            .parent()
            .expect("the first member of the node list has a parent");
        history::insert_node_before(main_thread, new_parent, parent, Some(first_member));

        // 2. If any range has a boundary point with node equal to the parent of new parent and offset equal to the
        //    index of new parent, add one to that boundary point's offset.
        let new_parent_index = index_of(main_thread, new_parent);
        if let Some(range) = active_range(main_thread, document) {
            let ((start_node, start_offset), _) = boundary_points_of(main_thread, range);
            if start_node == new_parent && start_offset == new_parent_index {
                set_range_boundary(
                    main_thread,
                    range,
                    (start_node, new_parent_index + 1),
                    StartOrEnd::Start,
                );
            }
            let (_, (end_node, end_offset)) = boundary_points_of(main_thread, range);
            if end_node == new_parent && end_offset == new_parent_index {
                set_range_boundary(main_thread, range, (end_node, new_parent_index + 1), StartOrEnd::End);
            }
        }
    }

    // 11. Let original parent be the parent of the first member of node list.
    let original_parent = first_member
        .parent()
        .expect("the first member of the node list has a parent");

    let active_range = active_range(main_thread, document);

    // 12. If new parent is before the first member of node list in tree order:
    if is_before_in_tree_order(main_thread, new_parent, first_member) {
        // 1. If new parent is not an inline node, but the last visible child of new parent and the first visible member
        //    of node list are both inline nodes, and the last child of new parent is not a br, call createElement("br")
        //    on the ownerDocument of new parent and append the result as the last child of new parent.
        if !is_inline_node(main_thread, new_parent) {
            let mut last_visible_child = None;
            let mut child = new_parent.last_child();
            while let Some(current) = child {
                if is_visible_node(main_thread, current) {
                    last_visible_child = Some(current);
                    break;
                }
                child = current.previous_sibling();
            }
            let mut first_visible_member = None;
            for &member in list.as_slice() {
                if is_visible_node(main_thread, member) {
                    first_visible_member = Some(member);
                    break;
                }
            }
            if let (Some(last_visible_child), Some(first_visible_member)) = (last_visible_child, first_visible_member)
                && is_inline_node(main_thread, last_visible_child)
                && is_inline_node(main_thread, first_visible_member)
                && !new_parent.last_child().is_some_and(is_br)
            {
                let br = hooks::create_html_element(main_thread, document, CreatedElementName::Br);
                history::insert_node_before(main_thread, br, new_parent, None);
            }
        }

        // 2. For each node in node list, append node as the last child of new parent, preserving ranges.
        for (index, new_position) in (0..list.len()).zip(child_count(new_parent)..) {
            move_node_preserving_ranges(main_thread, active_range, list.get(index), new_parent, new_position);
        }
    }
    // 13. Otherwise:
    else {
        // 1. If new parent is not an inline node, but the first visible child of new parent and the last visible member
        //    of node list are both inline nodes, and the last member of node list is not a br, call createElement("br")
        //    on the ownerDocument of new parent and insert the result as the first child of new parent.
        if !is_inline_node(main_thread, new_parent) {
            let mut first_visible_child = None;
            let mut child = new_parent.first_child();
            while let Some(current) = child {
                if is_visible_node(main_thread, current) {
                    first_visible_child = Some(current);
                    break;
                }
                child = current.next_sibling();
            }
            let first_visible_child = first_visible_child.expect("new parent has a visible child");
            let mut last_visible_member = None;
            for index in (0..list.len()).rev() {
                if is_visible_node(main_thread, list.get(index)) {
                    last_visible_member = Some(list.get(index));
                    break;
                }
            }
            let last_visible_member = last_visible_member.expect("the node list has a visible member");
            if is_inline_node(main_thread, first_visible_child)
                && is_inline_node(main_thread, last_visible_member)
                && !is_br(list.last())
            {
                let br = hooks::create_html_element(main_thread, document, CreatedElementName::Br);
                history::insert_node_before(main_thread, br, new_parent, new_parent.first_child());
            }
        }

        // 2. For each node in node list, in reverse order, insert node as the first child of new parent, preserving
        //    ranges.
        for index in (0..list.len()).rev() {
            move_node_preserving_ranges(main_thread, active_range, list.get(index), new_parent, 0);
        }
    }

    // 14. If original parent is editable and has no children, remove it from its parent.
    if is_editable(main_thread, original_parent) && original_parent.first_child().is_none() {
        history::remove_node(main_thread, original_parent);
    }

    // 15. If new parent's nextSibling is editable and running sibling criteria on it returns true:
    if let Some(next_sibling) = new_parent.next_sibling()
        && is_editable(main_thread, next_sibling)
        && sibling_criteria(main_thread, next_sibling)
    {
        // 1. If new parent is not an inline node, but new parent's last child and new parent's nextSibling's first
        //    child are both inline nodes, and new parent's last child is not a br, call createElement("br") on the
        //    ownerDocument of new parent and append the result as the last child of new parent.
        // NB: Either child can be missing, such as that of an empty sibling that matches the sibling criteria. The
        //     conditions are checked in order, so an inline new parent never looks at them.
        if !is_inline_node(main_thread, new_parent)
            && new_parent
                .last_child()
                .is_some_and(|last_child| is_inline_node(main_thread, last_child))
            && next_sibling
                .first_child()
                .is_some_and(|first_child| is_inline_node(main_thread, first_child))
            && !new_parent.last_child().is_some_and(is_br)
        {
            let br = hooks::create_html_element(main_thread, document, CreatedElementName::Br);
            history::insert_node_before(main_thread, br, new_parent, None);
        }

        // 2. While new parent's nextSibling has children, append its first child as the last child of new parent,
        //    preserving ranges.
        let mut new_position = child_count(new_parent);
        while let Some(child) = next_sibling.first_child() {
            move_node_preserving_ranges(main_thread, active_range, child, new_parent, new_position);
            new_position += 1;
        }

        // 3. Remove new parent's nextSibling from its parent.
        history::remove_node(main_thread, next_sibling);
    }

    // 16. Remove extraneous line breaks from new parent.
    // INTEROP: Inserting a paragraph keeps the line break before its newly wrapped content.
    if !preserve_preceding_line_break {
        remove_extraneous_line_breaks_before_node(main_thread, new_parent);
    }
    remove_extraneous_line_breaks_at_the_end_of_node(main_thread, new_parent);

    // 17. Return new parent.
    Some(new_parent)
}

/// Deletes `keyword` from the value that the style attribute of `element` sets "text-decoration-line" to.
fn delete_text_decoration_keyword(main_thread: &mut MainThread<'_>, element: NodeRef, keyword: u16) {
    // AD-HOC: The style attribute stores expanded longhands, so the line keywords live in the
    //         `text-decoration-line` longhand rather than in a shorthand value list.
    let Some(block) = hooks::inline_style_declarations(main_thread, element) else {
        return;
    };
    let Some((value, _)) = declared_value(&block, property_id::TEXT_DECORATION_LINE) else {
        return;
    };
    let is_deleted = |value: &StyleValueData| matches!(value, StyleValueData::Keyword { keyword: candidate } if *candidate == keyword);
    let remaining_values: Vec<Vec<u16>> = match &*value {
        StyleValueData::ValueList { values, .. } => {
            let values = values.as_slice();
            if !values.iter().any(|value| is_deleted(value.data())) {
                return;
            }
            values
                .iter()
                .filter(|value| !is_deleted(value.data()))
                .map(|value| serialize_style_value_to_utf16(value.data()))
                .collect()
        }
        data if is_deleted(data) => Vec::new(),
        _ => return,
    };
    drop(block);
    if remaining_values.is_empty() {
        hooks::set_inline_style_property(main_thread, element, property_id::TEXT_DECORATION, None);
        return;
    }
    let new_value = remaining_values.join(&u16::from(b' '));
    hooks::set_inline_style_property(
        main_thread,
        element,
        property_id::TEXT_DECORATION_LINE,
        Some(&ak::Utf16String::from_utf16(&new_value)),
    );
}

/// https://w3c.github.io/editing/docs/execCommand/#clear-the-value
///
/// The nodes of the list it returns are pushed to `result`.
pub(crate) fn clear_the_value(
    main_thread: &mut MainThread<'_>,
    command: Command,
    element: NodeRef,
    result: &mut RootedNodes<'_>,
) {
    // 1. Let command be the current command.

    // 2. If element is not editable, return the empty list.
    if !is_editable(main_thread, element) {
        return;
    }

    // 3. If element's specified command value for command is null, return the empty list.
    if specified_value_of(main_thread, element, command).is_none() {
        return;
    }

    // 4. If element is a simple modifiable element:
    if is_simple_modifiable_element(main_thread, element) {
        // 1. Let children be the children of element.
        let first_result = result.len();
        push_children(result, element);

        // 2. For each child in children, insert child into element's parent immediately before element, preserving
        //    ranges.
        let parent = element.parent().expect("an editable element has a parent");
        let first_index = index_of(main_thread, element);
        let active_range = active_range(main_thread, element.document());
        for (index, element_index) in (first_result..result.len()).zip(first_index..) {
            move_node_preserving_ranges(main_thread, active_range, result.get(index), parent, element_index);
        }

        // 3. Remove element from its parent.
        history::remove_node(main_thread, element);

        // 4. Return children.
        return;
    }

    // 5. If command is "strikethrough", and element has a style attribute that sets "text-decoration" to some value
    //    containing "line-through", delete "line-through" from the value.
    if command == Command::Strikethrough {
        delete_text_decoration_keyword(main_thread, element, crate::css::css_enums::keyword::LINE_THROUGH);
    }

    // 6. If command is "underline", and element has a style attribute that sets "text-decoration" to some value
    //    containing "underline", delete "underline" from the value.
    if command == Command::Underline {
        delete_text_decoration_keyword(main_thread, element, crate::css::css_enums::keyword::UNDERLINE);
    }

    // 7. If the relevant CSS property for command is not null, unset that property of element.
    if let Some(property) = command.relevant_css_property() {
        hooks::set_inline_style_property(main_thread, element, property, None);
    }

    // 8. If element is a font element:
    if element.class_id().is_a(NodeClassId::HTMLFontElement) {
        // 1. If command is "foreColor", unset element's color attribute, if set.
        if command == Command::ForeColor {
            history::remove_attribute(main_thread, element, &fly_string("color"));
        }

        // 2. If command is "fontName", unset element's face attribute, if set.
        if command == Command::FontName {
            history::remove_attribute(main_thread, element, &fly_string("face"));
        }

        // 3. If command is "fontSize", unset element's size attribute, if set.
        if command == Command::FontSize {
            history::remove_attribute(main_thread, element, &fly_string("size"));
        }
    }

    // 9. If element is an a element and command is "createLink" or "unlink", unset the href property of element.
    if element.class_id().is_a(NodeClassId::HTMLAnchorElement)
        && matches!(command, Command::CreateLink | Command::Unlink)
    {
        history::remove_attribute(main_thread, element, &fly_string("href"));
    }

    // 10. If element's specified command value for command is null, return the empty list.
    if specified_value_of(main_thread, element, command).is_none() {
        return;
    }

    // 11. Set the tag name of element to "span", and return the one-node list consisting of the result.
    let span = set_the_tag_name(main_thread, element, &fly_string("span"));
    result.push(span);
}

/// Forces the value of each child of `node` that is not an Element whose specified command value for `command` is
/// neither null nor equivalent to `new_value`, with `command` and `new_value`.
fn force_the_value_of_children(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    command: Command,
    new_value: Value<'_>,
) {
    with_rooted_nodes(main_thread, |main_thread, children| {
        // Let children be all children of node, omitting any that are Elements whose specified command value for
        // command is neither null nor equivalent to new value.
        let mut child = node.first_child();
        while let Some(current) = child {
            if !has_other_specified_value(main_thread, current, command, new_value) {
                children.push(current);
            }
            child = current.next_sibling();
        }

        // Force the value of each node in children, with command and new value as in this invocation of the algorithm.
        for index in 0..children.len() {
            force_the_value(main_thread, children.get(index), command, new_value);
        }
    });
}

/// https://w3c.github.io/editing/docs/execCommand/#force-the-value
pub(crate) fn force_the_value(main_thread: &mut MainThread<'_>, node: NodeRef, command: Command, new_value: Value<'_>) {
    // 1. Let command be the current command.

    // 2. If node's parent is null, abort this algorithm.
    if node.parent().is_none() {
        return;
    }

    // 3. If new value is null, abort this algorithm.
    let Some(new_value_string) = new_value else {
        return;
    };

    // 4. If node is an allowed child of "span":
    if is_allowed_child_of_name(main_thread, node, "span") {
        // 1. Reorder modifiable descendants of node's previousSibling.
        if let Some(previous_sibling) = node.previous_sibling() {
            reorder_modifiable_descendants(main_thread, previous_sibling, command, new_value);
        }

        // 2. Reorder modifiable descendants of node's nextSibling.
        if let Some(next_sibling) = node.next_sibling() {
            reorder_modifiable_descendants(main_thread, next_sibling, command, new_value);
        }

        // 3. Wrap the one-node list consisting of node, with sibling criteria returning true for a simple modifiable
        //    element whose specified command value is equivalent to new value and whose effective command value is
        //    loosely equivalent to new value and false otherwise, and with new parent instructions returning null.
        with_rooted_nodes(main_thread, |main_thread, one_node_list| {
            one_node_list.push(node);
            wrap(
                main_thread,
                one_node_list.as_slice(),
                |main_thread, sibling| {
                    if !is_simple_modifiable_element(main_thread, sibling) {
                        return false;
                    }
                    let specified_value = specified_value_of(main_thread, sibling, command);
                    values_are_equivalent(main_thread, command, specified_value.as_ref(), new_value, Some(sibling))
                        && effective_value_is_loosely_equivalent(main_thread, sibling, command, new_value)
                },
                |_| None,
                false,
            );
        });
    }

    // 5. If node is invisible, abort this algorithm.
    if is_invisible_node(main_thread, node) {
        return;
    }

    // 6. If the effective command value of command is loosely equivalent to new value on node, abort this algorithm.
    if effective_value_is_loosely_equivalent(main_thread, node, command, new_value) {
        return;
    }

    // 7. If node is not an allowed child of "span":
    if !is_allowed_child_of_name(main_thread, node, "span") {
        // 1. Let children be all children of node, omitting any that are Elements whose specified command value for
        //    command is neither null nor equivalent to new value.
        // 2. Force the value of each node in children, with command and new value as in this invocation of the
        //    algorithm.
        force_the_value_of_children(main_thread, node, command, new_value);

        // 3. Abort this algorithm.
        return;
    }

    // 8. If the effective command value of command is loosely equivalent to new value on node, abort this algorithm.
    if effective_value_is_loosely_equivalent(main_thread, node, command, new_value) {
        return;
    }

    // 9. Let new parent be null.
    let mut new_parent: Option<NodeRef> = None;
    let document = node.document();
    let create = |main_thread: &mut MainThread<'_>, name: &str| {
        hooks::create_element_named(main_thread, document, &fly_string(name), ElementCreation::HtmlNamespace)
    };

    // 10. If the CSS styling flag is false:
    let css_styling_flag = hooks::css_styling_flag(main_thread, document);
    if !css_styling_flag {
        // 1. If command is "bold" and new value is "bold", let new parent be the result of calling createElement("b")
        //    on the ownerDocument of node.
        if command == Command::Bold && value_is(new_value, "bold") {
            new_parent = Some(create(main_thread, "b"));
        }

        // 2. If command is "italic" and new value is "italic", let new parent be the result of calling
        //    createElement("i") on the ownerDocument of node.
        if command == Command::Italic && value_is(new_value, "italic") {
            new_parent = Some(create(main_thread, "i"));
        }

        // 3. If command is "strikethrough" and new value is "line-through", let new parent be the result of calling
        //    createElement("s") on the ownerDocument of node.
        if command == Command::Strikethrough && value_is(new_value, "line-through") {
            new_parent = Some(create(main_thread, "s"));
        }

        // 4. If command is "underline" and new value is "underline", let new parent be the result of calling
        //    createElement("u") on the ownerDocument of node.
        if command == Command::Underline && value_is(new_value, "underline") {
            new_parent = Some(create(main_thread, "u"));
        }

        // 5.  If command is "foreColor", and new value is fully opaque with red, green, and blue components in the
        //     range 0 to 255:
        if command == Command::ForeColor {
            // AD-HOC: A color that depends on context, such as a system color or light-dark(), isn't a simple color,
            //         so it stays in a style, rather than becoming the color it has here.
            let new_value_color = hooks::parse_a_css_color(main_thread, new_value_string, Some(node));
            if let Some(color) = new_value_color.rgba
                && color >> 24 == 0xff
                && !new_value_color.depends_on_context
            {
                // 1. Let new parent be the result of calling createElement("font") on the ownerDocument of node.
                let font = create(main_thread, "font");
                new_parent = Some(font);

                // 2. Set the color attribute of new parent to the result of applying the rules for serializing simple color
                //    values to new value (interpreted as a simple color).
                let hex = |nibble: u32| b"0123456789abcdef"[(nibble & 0xf) as usize];
                let mut serialized = [b'#'; 7];
                for (index, shift) in [20, 16, 12, 8, 4, 0].into_iter().enumerate() {
                    serialized[index + 1] = hex(color >> shift);
                }
                history::set_attribute_value(
                    main_thread,
                    font,
                    &fly_string("color"),
                    ak::Utf16String::from_ascii(&serialized),
                );
            }
        }

        // 6. If command is "fontName", let new parent be the result of calling createElement("font") on the
        //    ownerDocument of node, then set the face attribute of new parent to new value.
        if command == Command::FontName {
            let font = create(main_thread, "font");
            new_parent = Some(font);
            history::set_attribute_value(main_thread, font, &fly_string("face"), new_value_string.clone());
        }
    }

    // 11. If command is "createLink" or "unlink":
    if matches!(command, Command::CreateLink | Command::Unlink) {
        // 1. Let new parent be the result of calling createElement("a") on the ownerDocument of node.
        let a = create(main_thread, "a");
        new_parent = Some(a);

        // 2. Set the href attribute of new parent to new value.
        history::set_attribute_value(main_thread, a, &fly_string("href"), new_value_string.clone());

        // 3. Let ancestor be node's parent.
        let mut ancestor = node.parent();

        // 4. While ancestor is not null:
        while let Some(mut current) = ancestor {
            // 1. If ancestor is an a, set the tag name of ancestor to "span", and let ancestor be the result.
            if current.class_id().is_a(NodeClassId::HTMLAnchorElement) {
                current = set_the_tag_name(main_thread, current, &fly_string("span"));
            }

            // 2. Set ancestor to its parent.
            ancestor = current.parent();
        }
    }

    // 12. If command is "fontSize"; and new value is one of "x-small", "small", "medium", "large", "x-large",
    //     "xx-large", or "xxx-large"; and either the CSS styling flag is false, or new value is "xxx-large":
    if command == Command::FontSize
        && let Some(size_index) = NAMED_FONT_SIZES.iter().position(|name| *new_value_string == *name)
        && (!css_styling_flag || value_is(new_value, "xxx-large"))
    {
        // let new parent be the result of calling createElement("font") on the ownerDocument of node,
        let font = create(main_thread, "font");
        new_parent = Some(font);

        // then set the size attribute of new parent to the number from the following table based on new value:
        // * x-small: 1
        // * small: 2
        // * normal: 3
        // * large: 4
        // * x-large: 5
        // * xx-large: 6
        // * xxx-large: 7
        let size = [b'1' + size_index as u8];
        history::set_attribute_value(
            main_thread,
            font,
            &fly_string("size"),
            ak::Utf16String::from_ascii(&size),
        );
    }

    // 13. If command is "subscript" or "superscript" and new value is "subscript", let new parent be the result of
    //     calling createElement("sub") on the ownerDocument of node.
    if matches!(command, Command::Subscript | Command::Superscript) && value_is(new_value, "subscript") {
        new_parent = Some(create(main_thread, "sub"));
    }

    // 14. If command is "subscript" or "superscript" and new value is "superscript", let new parent be the result of
    //     calling createElement("sup") on the ownerDocument of node.
    if matches!(command, Command::Subscript | Command::Superscript) && value_is(new_value, "superscript") {
        new_parent = Some(create(main_thread, "sup"));
    }

    // 15. If new parent is null, let new parent be the result of calling createElement("span") on the ownerDocument of
    //     node.
    let new_parent = match new_parent {
        Some(new_parent) => new_parent,
        None => create(main_thread, "span"),
    };

    // 16. Insert new parent in node's parent before node.
    let parent = node.parent().expect("node has a parent");
    history::insert_node_before(main_thread, new_parent, parent, Some(node));

    // 17. If the effective command value of command for new parent is not loosely equivalent to new value, and the
    //     relevant CSS property for command is not null, set that CSS property of new parent to new value (if the new
    //     value would be valid).
    if !effective_value_is_loosely_equivalent(main_thread, new_parent, command, new_value)
        && let Some(property) = command.relevant_css_property()
    {
        hooks::set_inline_style_property(main_thread, new_parent, property, Some(new_value_string));
    }

    // 18. If command is "strikethrough", and new value is "line-through", and the effective command value of
    //     "strikethrough" for new parent is not "line-through", set the "text-decoration" property of new parent to
    //     "line-through".
    if command == Command::Strikethrough
        && value_is(new_value, "line-through")
        && !value_is(
            effective_command_value(main_thread, new_parent, command).as_ref(),
            "line-through",
        )
    {
        hooks::set_inline_style_property(
            main_thread,
            new_parent,
            property_id::TEXT_DECORATION,
            Some(&string("line-through")),
        );
    }

    // 19. If command is "underline", and new value is "underline", and the effective command value of "underline" for
    //     new parent is not "underline", set the "text-decoration" property of new parent to "underline".
    if command == Command::Underline
        && value_is(new_value, "underline")
        && !value_is(
            effective_command_value(main_thread, new_parent, command).as_ref(),
            "underline",
        )
    {
        hooks::set_inline_style_property(
            main_thread,
            new_parent,
            property_id::TEXT_DECORATION,
            Some(&string("underline")),
        );
    }

    // 20. Append node to new parent as its last child, preserving ranges.
    let active_range = active_range(main_thread, document);
    let index = child_count(new_parent);
    move_node_preserving_ranges(main_thread, active_range, node, new_parent, index);

    // 21. If node is an Element and the effective command value of command for node is not loosely equivalent to new
    //     value:
    if node.is_element() && !effective_value_is_loosely_equivalent(main_thread, node, command, new_value) {
        // 1. Insert node into the parent of new parent before new parent, preserving ranges.
        let new_parent_parent = new_parent.parent().expect("new parent has a parent");
        let index = index_of(main_thread, new_parent);
        move_node_preserving_ranges(main_thread, active_range, node, new_parent_parent, index);

        // 2. Remove new parent from its parent.
        history::remove_node(main_thread, new_parent);

        // 3. Let children be all children of node, omitting any that are Elements whose specified command value for
        //    command is neither null nor equivalent to new value.
        // 4. Force the value of each node in children, with command and new value as in this invocation of the
        //    algorithm.
        force_the_value_of_children(main_thread, node, command, new_value);
    }
}

/// https://w3c.github.io/editing/docs/execCommand/#push-down-values
pub(crate) fn push_down_values(
    main_thread: &mut MainThread<'_>,
    command: Command,
    node: NodeRef,
    new_value: Value<'_>,
) {
    // 1. Let command be the current command.

    // 2. If node's parent is not an Element, abort this algorithm.
    let Some(parent) = node.parent().filter(|parent| parent.is_element()) else {
        return;
    };

    // 3. If the effective command value of command is loosely equivalent to new value on node, abort this algorithm.
    if effective_value_is_loosely_equivalent(main_thread, node, command, new_value) {
        return;
    }

    with_rooted_nodes(main_thread, |main_thread, ancestor_list| {
        // 4. Let current ancestor be node's parent.
        let mut current_ancestor = Some(parent);

        // 5. Let ancestor list be a list of nodes, initially empty.

        // 6. While current ancestor is an editable Element and the effective command value of command is not loosely
        //    equivalent to new value on it, append current ancestor to ancestor list, then set current ancestor to its
        //    parent.
        while let Some(current) = current_ancestor
            && current.is_element()
            && is_editable(main_thread, current)
            && !effective_value_is_loosely_equivalent(main_thread, current, command, new_value)
        {
            ancestor_list.push(current);
            current_ancestor = current.parent();
        }

        // 7. If ancestor list is empty, abort this algorithm.
        if ancestor_list.is_empty() {
            return;
        }

        // 8. Let propagated value be the specified command value of command on the last member of ancestor list.
        let mut propagated_value = specified_value_of(main_thread, ancestor_list.last(), command);

        // 9. If propagated value is null and is not equal to new value, abort this algorithm.
        if propagated_value.is_none() && new_value.is_some() {
            return;
        }

        // 10. If the effective command value of command is not loosely equivalent to new value on the parent of the last
        //     member of ancestor list, and new value is not null, abort this algorithm.
        // INTEROP: Replace simple inline font size wrappers even when no ancestor already has the requested size.
        //          Keep container styles intact.
        let can_replace_inline_font_size = command == Command::FontSize
            && (0..ancestor_list.len()).all(|index| {
                let ancestor = ancestor_list.get(index);
                if !is_simple_modifiable_element(main_thread, ancestor) {
                    return false;
                }
                let display = resolved_display(main_thread, ancestor);
                display.has_value && display.is_inline_outside && display.is_flow_inside
            });
        if !can_replace_inline_font_size
            && new_value.is_some()
            && let Some(last_parent) = ancestor_list.last().parent()
            && !effective_value_is_loosely_equivalent(main_thread, last_parent, command, new_value)
        {
            return;
        }

        // 11. While ancestor list is not empty:
        while !ancestor_list.is_empty() {
            // 1. Let current ancestor be the last member of ancestor list.
            // 2. Remove the last member from ancestor list.
            let current_ancestor = ancestor_list.last();
            ancestor_list.truncate(ancestor_list.len() - 1);

            // 3. If the specified command value of current ancestor for command is not null, set propagated value to that
            //    value.
            // NOTE: Step 6 above guarantees that current_ancestor is an Element.
            let command_value = specified_value_of(main_thread, current_ancestor, command);
            if command_value.is_some() {
                propagated_value = command_value.clone();
            }

            with_rooted_nodes(main_thread, |main_thread, children| {
                // 4. Let children be the children of current ancestor.
                push_children(children, current_ancestor);

                // 5. If the specified command value of current ancestor for command is not null, clear the value of current
                //    ancestor.
                if command_value.is_some() {
                    with_rooted_nodes(main_thread, |main_thread, cleared| {
                        clear_the_value(main_thread, command, current_ancestor, cleared);
                    });
                }

                // 6. For every child in children:
                for index in 0..children.len() {
                    let child = children.get(index);

                    // 1. If child is node, continue with the next child.
                    if child == node {
                        continue;
                    }

                    // 2. If child is an Element whose specified command value for command is neither null nor equivalent to
                    //    propagated value, continue with the next child.
                    if has_other_specified_value(main_thread, child, command, propagated_value.as_ref()) {
                        continue;
                    }

                    // 3. If child is the last member of ancestor list, continue with the next child.
                    if !ancestor_list.is_empty() && child == ancestor_list.last() {
                        continue;
                    }

                    // 4. Force the value of child, with command as in this algorithm and new value equal to propagated value.
                    force_the_value(main_thread, child, command, propagated_value.as_ref());
                }
            });
        }
    });
}

/// https://w3c.github.io/editing/docs/execCommand/#reorder-modifiable-descendants
pub(crate) fn reorder_modifiable_descendants(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    command: Command,
    new_value: Value<'_>,
) {
    // 1. Let candidate equal node.
    let mut candidate = node;

    // 2. While candidate is a modifiable element, and candidate has exactly one child, and that child is also a
    //    modifiable element, and candidate is not a simple modifiable element or candidate's specified command value
    //    for command is not equivalent to new value, set candidate to its child.
    loop {
        if !is_modifiable_element(main_thread, candidate) {
            break;
        }
        let Some(child) = candidate.first_child() else {
            break;
        };
        if child.next_sibling().is_some() || !is_modifiable_element(main_thread, child) {
            break;
        }
        if is_simple_modifiable_element(main_thread, candidate) {
            let specified_value = specified_value_of(main_thread, candidate, command);
            if values_are_equivalent(
                main_thread,
                command,
                specified_value.as_ref(),
                new_value,
                Some(candidate),
            ) {
                break;
            }
        }
        candidate = child;
    }

    // 3. If candidate is node, or is not a simple modifiable element, or its specified command value is not equivalent
    //    to new value, or its effective command value is not loosely equivalent to new value, abort these steps.
    if candidate == node || !is_simple_modifiable_element(main_thread, candidate) {
        return;
    }
    let specified_value = specified_value_of(main_thread, candidate, command);
    if !values_are_equivalent(
        main_thread,
        command,
        specified_value.as_ref(),
        new_value,
        Some(candidate),
    ) || !effective_value_is_loosely_equivalent(main_thread, candidate, command, new_value)
    {
        return;
    }

    // AD-HOC: A color such as currentColor, a system color, or light-dark() resolves where the candidate sits, so
    //         moving the candidate out of its ancestors could change its color. Leave such a candidate where it is.
    if let Some(specified_value) = &specified_value
        && matches!(command, Command::BackColor | Command::ForeColor | Command::HiliteColor)
        && hooks::parse_a_css_color(main_thread, specified_value, None).depends_on_context
    {
        return;
    }

    // 4. While candidate has children, insert the first child of candidate into candidate's parent immediately before
    //    candidate, preserving ranges.
    let active_range = active_range(main_thread, node.document());
    while let Some(child) = candidate.first_child() {
        let parent = candidate.parent().expect("candidate has a parent");
        let index = index_of(main_thread, candidate);
        move_node_preserving_ranges(main_thread, active_range, child, parent, index);
    }

    // 5. Insert candidate into node's parent immediately after node.
    let parent = node.parent().expect("node has a parent");
    history::insert_node_before(main_thread, candidate, parent, node.next_sibling());

    // 6. Append the node as the last child of candidate, preserving ranges.
    let index = child_count(candidate);
    move_node_preserving_ranges(main_thread, active_range, node, candidate, index);
}

/// Pushes to `list` each node effectively contained in the active range `range` that `filter` matches, in tree order.
fn push_nodes_effectively_contained(
    main_thread: &mut MainThread<'_>,
    range: Option<NonNull<RangeCell>>,
    filter: EffectivelyContainedFilter,
    list: &mut RootedNodes<'_>,
) {
    let Some(range) = range else {
        return;
    };
    // SAFETY: The active range is live.
    for_each_node_effectively_contained(main_thread, unsafe { range.as_ref() }, filter, |_, node| {
        list.push(node);
        true
    });
}

/// https://w3c.github.io/editing/docs/execCommand/#set-the-selection's-value
pub(crate) fn set_the_selections_value(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    command: Command,
    new_value: Value<'_>,
) {
    // 1. Let command be the current command.

    // 2. If there is no formattable node effectively contained in the active range:
    let mut has_matching_node = false;
    if let Some(range) = active_range(main_thread, document) {
        // SAFETY: The active range is live.
        for_each_node_effectively_contained(
            main_thread,
            unsafe { range.as_ref() },
            EffectivelyContainedFilter::Formattable,
            |_, _| {
                has_matching_node = true;
                false
            },
        );
    }
    if !has_matching_node {
        let command_name = fly_string(command.name());

        // 1. If command has inline command activated values, set the state override to true if new value is among them
        //    and false if it's not.
        let inline_activated_values = command.inline_activated_values();
        if !inline_activated_values.is_empty() {
            let new_override =
                new_value.is_some_and(|value| inline_activated_values.iter().any(|candidate| *value == *candidate));
            let change = if new_override {
                CommandOverrideChange::SetStateTrue
            } else {
                CommandOverrideChange::SetStateFalse
            };
            hooks::set_command_override(main_thread, document, &command_name, change, None);
        }

        // 2. If command is "subscript", unset the state override for "superscript".
        if command == Command::Subscript {
            let superscript = fly_string(Command::Superscript.name());
            hooks::set_command_override(
                main_thread,
                document,
                &superscript,
                CommandOverrideChange::UnsetState,
                None,
            );
        }

        // 3. If command is "superscript", unset the state override for "subscript".
        if command == Command::Superscript {
            let subscript = fly_string(Command::Subscript.name());
            hooks::set_command_override(
                main_thread,
                document,
                &subscript,
                CommandOverrideChange::UnsetState,
                None,
            );
        }

        // 4. If new value is null, unset the value override (if any).
        if new_value.is_none() {
            hooks::set_command_override(
                main_thread,
                document,
                &command_name,
                CommandOverrideChange::UnsetValue,
                None,
            );
        }
        // 5. Otherwise, if command is "createLink" or it has a value specified, set the value override to new value.
        else if command == Command::CreateLink || command.has_value() {
            hooks::set_command_override(
                main_thread,
                document,
                &command_name,
                CommandOverrideChange::SetValue,
                new_value,
            );
        }

        // 6. Abort these steps.
        return;
    }

    // 3. If the active range's start node is an editable Text node, and its start offset is neither zero nor its start
    //    node's length, call splitText() on the active range's start node, with argument equal to the active range's
    //    start offset. Then set the active range's start node to the result, and its start offset to zero.
    let range = active_range(main_thread, document).expect("a node is effectively contained in the active range");
    let ((start_node, start_offset), _) = boundary_points_of(main_thread, range);
    if is_editable(main_thread, start_node)
        && start_node.class_id().is_a(NodeClassId::Text)
        && start_offset != 0
        && start_offset != length_of(main_thread, start_node)
    {
        let new_node =
            history::split_text(main_thread, start_node, start_offset as usize).expect("the offset is valid");
        set_range_boundary(main_thread, range, (new_node, 0), StartOrEnd::Start);
    }

    // 4. If the active range's end node is an editable Text node, and its end offset is neither zero nor its end node's
    //    length, call splitText() on the active range's end node, with argument equal to the active range's end offset.
    let (_, (end_node, end_offset)) = boundary_points_of(main_thread, range);
    if is_editable(main_thread, end_node)
        && end_node.class_id().is_a(NodeClassId::Text)
        && end_offset != 0
        && end_offset != length_of(main_thread, end_node)
    {
        history::split_text(main_thread, end_node, end_offset as usize);
    }

    // 5. Let element list be all editable Elements effectively contained in the active range.
    with_rooted_nodes(main_thread, |main_thread, element_list| {
        let range = active_range(main_thread, document);
        push_nodes_effectively_contained(
            main_thread,
            range,
            EffectivelyContainedFilter::EditableElement,
            element_list,
        );

        // 6. For each element in element list, clear the value of element.
        with_rooted_nodes(main_thread, |main_thread, cleared| {
            for index in 0..element_list.len() {
                clear_the_value(main_thread, command, element_list.get(index), cleared);
            }
        });
    });

    // 7. Let node list be all editable nodes effectively contained in the active range.
    with_rooted_nodes(main_thread, |main_thread, node_list| {
        let range = active_range(main_thread, document);
        push_nodes_effectively_contained(main_thread, range, EffectivelyContainedFilter::Editable, node_list);

        // 8. For each node in node list:
        for index in 0..node_list.len() {
            let node = node_list.get(index);

            // 1. Push down values on node.
            push_down_values(main_thread, command, node, new_value);

            // INTEROP: Browsers do not change the font size of a br that is the only child of a block, which is the line
            //          break of an empty line.
            if command == Command::FontSize
                && is_br(node)
                && let Some(parent) = node.parent()
                && parent.first_child() == parent.last_child()
                && is_block_node(main_thread, parent)
            {
                continue;
            }

            // 2. If node is an allowed child of "span", force the value of node.
            if is_allowed_child_of_name(main_thread, node, "span") {
                force_the_value(main_thread, node, command, new_value);
            }
        }
    });
}

/// Whether `node` is an allowed child of some ancestor of it in the same editing host.
fn is_allowed_child_of_some_ancestor_in_same_editing_host(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    core::iter::successors(node.parent(), |ancestor| ancestor.parent()).any(|ancestor| {
        is_in_same_editing_host(main_thread, ancestor, node)
            && is_allowed_child_of_node(main_thread, NodeOrName::Node(node), NodeOrName::Node(ancestor))
    })
}

/// Records the values of the one-node list consisting of `node`, runs `steps`, and restores the values.
fn preserving_values_of_node(main_thread: &mut MainThread<'_>, node: NodeRef, steps: impl FnOnce(&mut MainThread<'_>)) {
    with_rooted_nodes(main_thread, |main_thread, one_node_list| {
        one_node_list.push(node);
        let values = record_the_values_of_nodes(main_thread, one_node_list.as_slice());
        steps(main_thread);
        restore_the_values_of_nodes(main_thread, one_node_list.as_slice(), &values);
    });
}

/// Splits the parent of the one-node list consisting of `node`.
fn split_the_parent_of_node(main_thread: &mut MainThread<'_>, node: NodeRef) {
    let active_range = active_range(main_thread, node.document());
    split_the_parent_of_nodes(main_thread, active_range, &[node]);
}

/// https://w3c.github.io/editing/docs/execCommand/#fix-disallowed-ancestors
pub(crate) fn fix_disallowed_ancestors_of_node(main_thread: &mut MainThread<'_>, mut node: NodeRef) {
    // 1. If node is not editable, abort these steps.
    if !is_editable(main_thread, node) {
        return;
    }

    // 2. If node is not an allowed child of any of its ancestors in the same editing host:
    if !is_allowed_child_of_some_ancestor_in_same_editing_host(main_thread, node) {
        // 1. If node is a dd or dt, wrap the one-node list consisting of node, with sibling criteria returning true for
        //    any dl with no attributes and false otherwise, and new parent instructions returning the result of calling
        //    createElement("dl") on the context object. Then abort these steps.
        if node.is_element()
            && local_name(&node).is_some_and(|name| units_equal_ascii(name, "dd") || units_equal_ascii(name, "dt"))
        {
            with_rooted_nodes(main_thread, |main_thread, one_node_list| {
                one_node_list.push(node);
                wrap(
                    main_thread,
                    one_node_list.as_slice(),
                    |_, sibling| {
                        sibling.is_element()
                            && is_element_named(sibling, Utf16StringUnits::Ascii(b"dl"))
                            && !has_attributes(sibling)
                    },
                    |main_thread| {
                        Some(hooks::create_element_named(
                            main_thread,
                            node.document(),
                            &fly_string("dl"),
                            ElementCreation::HtmlNamespace,
                        ))
                    },
                    false,
                );
            });
            return;
        }

        // 2. If "p" is not an allowed child of the editing host of node, abort these steps.
        let editing_host = editability::editing_host(main_thread, node).expect("an editable node has an editing host");
        if !is_allowed_child_of_node(
            main_thread,
            NodeOrName::Name(Utf16StringUnits::Ascii(b"p")),
            NodeOrName::Node(editing_host),
        ) {
            return;
        }

        // 3. If node is not a prohibited paragraph child, abort these steps.
        if !is_prohibited_paragraph_child(node) {
            return;
        }

        // 4. Set the tag name of node to the default single-line container name, and let node be the result.
        let name = hooks::default_single_line_container_name(main_thread, node.document());
        node = set_the_tag_name(main_thread, node, &name);

        // 5. Fix disallowed ancestors of node.
        fix_disallowed_ancestors_of_node(main_thread, node);

        // 6. Let children be node's children.
        // 7. For each child in children, if child is a prohibited paragraph child:
        let mut child = node.first_child();
        while let Some(current) = child {
            if is_prohibited_paragraph_child(current) {
                // 1. Record the values of the one-node list consisting of child, and let values be the result.
                // 2. Split the parent of the one-node list consisting of child.
                // 3. Restore the values from values.
                preserving_values_of_node(main_thread, current, |main_thread| {
                    split_the_parent_of_node(main_thread, current);
                });
            }
            child = current.next_sibling();
        }

        // 8. Abort these steps.
        return;
    }

    // 3. Record the values of the one-node list consisting of node, and let values be the result.
    // 5. Restore the values from values.
    preserving_values_of_node(main_thread, node, |main_thread| {
        // 4. While node is not an allowed child of its parent, split the parent of the one-node list consisting of node.
        while let Some(parent) = node.parent()
            && !is_allowed_child_of_node(main_thread, NodeOrName::Node(node), NodeOrName::Node(parent))
        {
            split_the_parent_of_node(main_thread, node);
        }
    });
}

/// Whether some effective command value of `element` that "record the values of nodes" records differs from that of
/// its parent, so that it gives its children formatting that its parent does not.
pub(crate) fn element_changes_formatting(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    let parent = element.parent().expect("element has a parent");
    RECORDED_COMMANDS.into_iter().any(|command| {
        let element_value = effective_command_value(main_thread, element, command);
        let parent_value = effective_command_value(main_thread, parent, command);
        !values_are_equivalent(
            main_thread,
            command,
            element_value.as_ref(),
            parent_value.as_ref(),
            Some(element),
        )
    })
}

/// https://w3c.github.io/editing/docs/execCommand/#indent
///
/// The caller roots the nodes of `node_list`.
pub(crate) fn indent(main_thread: &mut MainThread<'_>, node_list: &[NodeRef]) {
    // 1. If node list is empty, do nothing and abort these steps.
    let Some(&first_node) = node_list.first() else {
        return;
    };

    // 2. Let first node be the first member of node list.
    let document = first_node.document();

    // 3. If first node's parent is an ol or ul:
    if let Some(parent) = first_node.parent()
        && is_list(parent)
    {
        // 1. Let tag be the local name of the parent of first node.
        let tag = parent
            .element_core()
            .expect("an ol or ul is an element")
            .qualified_name()
            .parts()
            .local_name()
            .to_fly_string();

        // 2. Wrap node list, with sibling criteria returning true for an HTML element with local name tag and false
        //    otherwise, and new parent instructions returning the result of calling createElement(tag) on the
        //    ownerDocument of first node.
        wrap(
            main_thread,
            node_list,
            |_, sibling| sibling.is_element() && is_element_named(sibling, tag.as_units()),
            |main_thread| {
                Some(hooks::create_element_named(
                    main_thread,
                    document,
                    &tag,
                    ElementCreation::HtmlNamespace,
                ))
            },
            false,
        );

        // 3. Abort these steps.
        return;
    }

    // 4. Wrap node list, with sibling criteria returning true for a simple indentation element and false otherwise, and
    //    new parent instructions returning the result of calling createElement("blockquote") on the ownerDocument of
    //    first node. Let new parent be the result.
    let new_parent = wrap(
        main_thread,
        node_list,
        is_simple_indentation_element,
        |main_thread| {
            Some(hooks::create_element_named(
                main_thread,
                document,
                &fly_string("blockquote"),
                ElementCreation::HtmlNamespace,
            ))
        },
        false,
    );

    // 5. Fix disallowed ancestors of new parent.
    if let Some(new_parent) = new_parent {
        fix_disallowed_ancestors_of_node(main_thread, new_parent);
    }
}

/// https://w3c.github.io/editing/docs/execCommand/#outdent
pub(crate) fn outdent(main_thread: &mut MainThread<'_>, node: NodeRef) {
    // 1. If node is not editable, abort these steps.
    if !is_editable(main_thread, node) {
        return;
    }

    // 2. If node is a simple indentation element, remove node, preserving its descendants. Then abort these steps.
    if is_simple_indentation_element(main_thread, node) {
        let active_range = active_range(main_thread, node.document());
        remove_node_preserving_its_descendants(main_thread, active_range, node);
        return;
    }

    // 3. If node is an indentation element:
    if is_indentation_element(main_thread, node) {
        // 1. Unset the dir attribute of node, if any.
        history::remove_attribute(main_thread, node, &fly_string("dir"));

        // 2. Unset the margin, padding, and border CSS properties of node.
        for property in [property_id::BORDER, property_id::MARGIN, property_id::PADDING] {
            hooks::set_inline_style_property(main_thread, node, property, None);
        }

        // 3. Set the tag name of node to "div".
        set_the_tag_name(main_thread, node, &fly_string("div"));

        // 4. Abort these steps.
        return;
    }

    with_rooted_nodes(main_thread, |main_thread, ancestor_list| {
        // 4. Let current ancestor be node's parent.
        let mut current_ancestor = node.parent();

        // 5. Let ancestor list be a list of nodes, initially empty.

        // 6. While current ancestor is an editable Element that is neither a simple indentation element nor an ol nor a ul,
        //    append current ancestor to ancestor list and then set current ancestor to its parent.
        while let Some(current) = current_ancestor
            && current.is_element()
            && is_editable(main_thread, current)
            && !is_simple_indentation_element(main_thread, current)
            && !is_list(current)
        {
            ancestor_list.push(current);
            current_ancestor = current.parent();
        }

        // 7. If current ancestor is not an editable simple indentation element:
        if !current_ancestor.is_some_and(|current| {
            is_editable(main_thread, current) && is_simple_indentation_element(main_thread, current)
        }) {
            // 1. Let current ancestor be node's parent.
            current_ancestor = node.parent();

            // 2. Let ancestor list be the empty list.
            ancestor_list.truncate(0);

            // 3. While current ancestor is an editable Element that is neither an indentation element nor an ol nor a ul,
            //    append current ancestor to ancestor list and then set current ancestor to its parent.
            while let Some(current) = current_ancestor
                && current.is_element()
                && is_editable(main_thread, current)
                && !is_indentation_element(main_thread, current)
                && !is_list(current)
            {
                ancestor_list.push(current);
                current_ancestor = current.parent();
            }
        }

        // 8. If node is an ol or ul and current ancestor is not an editable indentation element:
        let current_is_editable_indentation_element = |main_thread: &mut MainThread<'_>| {
            current_ancestor.is_some_and(|current| {
                is_editable(main_thread, current) && is_indentation_element(main_thread, current)
            })
        };
        if is_list(node) && !current_is_editable_indentation_element(main_thread) {
            // 1. Unset the reversed, start, and type attributes of node, if any are set.
            for name in ["reversed", "start", "type"] {
                history::remove_attribute(main_thread, node, &fly_string(name));
            }

            with_rooted_nodes(main_thread, |main_thread, children| {
                // 2. Let children be the children of node.
                push_children(children, node);

                // 3. If node has attributes, and its parent is not an ol or ul, set the tag name of node to "div".
                if has_attributes(node) && !node.parent().is_some_and(is_list) {
                    set_the_tag_name(main_thread, node, &fly_string("div"));
                }
                // 4. Otherwise:
                else {
                    // 1. Record the values of node's children, and let values be the result.
                    let values = record_the_values_of_nodes(main_thread, children.as_slice());

                    // 2. Remove node, preserving its descendants.
                    let active_range = active_range(main_thread, node.document());
                    remove_node_preserving_its_descendants(main_thread, active_range, node);

                    // 3. Restore the values from values.
                    restore_the_values_of_nodes(main_thread, children.as_slice(), &values);
                }

                // 5. Fix disallowed ancestors of each member of children.
                for index in 0..children.len() {
                    fix_disallowed_ancestors_of_node(main_thread, children.get(index));
                }
            });

            // 6. Abort these steps.
            return;
        }

        // 9. If current ancestor is not an editable indentation element, abort these steps.
        if !current_is_editable_indentation_element(main_thread) {
            return;
        }
        let current_ancestor = current_ancestor.expect("current ancestor is an indentation element");

        // 10. Append current ancestor to ancestor list.
        ancestor_list.push(current_ancestor);

        // 11. Let original ancestor be current ancestor.
        let original_ancestor = current_ancestor;

        // 12. While ancestor list is not empty:
        while !ancestor_list.is_empty() {
            // 1. Let current ancestor be the last member of ancestor list.
            // 2. Remove the last member from ancestor list.
            let current_ancestor = ancestor_list.last();
            ancestor_list.truncate(ancestor_list.len() - 1);

            // 3. Let target be the child of current ancestor that is equal to either node or the last member of ancestor
            //    list.
            let last_member = (!ancestor_list.is_empty()).then(|| ancestor_list.last());
            let target = core::iter::successors(current_ancestor.first_child(), |child| child.next_sibling())
                .find(|&child| child == node || Some(child) == last_member)
                .expect("current ancestor has the target as a child");

            // 4. If target is an inline node that is not a br, and its nextSibling is a br, remove target's nextSibling
            //    from its parent.
            if is_inline_node(main_thread, target)
                && !is_br(target)
                && let Some(next_sibling) = target.next_sibling()
                && is_br(next_sibling)
            {
                history::remove_node(main_thread, next_sibling);
            }

            // 5. Let preceding siblings be the precedings siblings of target, and let following siblings be the followings
            //    siblings of target.
            // NB: Both lists are in tree order, like in the spec's reference implementation. Indenting a list relies on
            //     this, since it looks for a new parent next to the first and last members of the list.
            with_rooted_nodes(main_thread, |main_thread, siblings| {
                let mut sibling = current_ancestor.first_child();
                while let Some(current) = sibling
                    && current != target
                {
                    siblings.push(current);
                    sibling = current.next_sibling();
                }
                let preceding_count = siblings.len();
                let mut sibling = target.next_sibling();
                while let Some(current) = sibling {
                    siblings.push(current);
                    sibling = current.next_sibling();
                }

                // 6. Indent preceding siblings.
                indent(main_thread, &siblings.as_slice()[..preceding_count]);

                // 7. Indent following siblings.
                indent(main_thread, &siblings.as_slice()[preceding_count..]);
            });
        }

        // 13. Outdent original ancestor.
        outdent(main_thread, original_ancestor);
    });
}

/// The keyword of `alignment`.
fn alignment_keyword(alignment: JustifyAlignment) -> &'static str {
    match alignment {
        JustifyAlignment::Center => "center",
        JustifyAlignment::Justify => "justify",
        JustifyAlignment::Left => "left",
        JustifyAlignment::Right => "right",
    }
}

/// The boundary points of the result of block-extending the active range of `document`.
fn block_extend_the_active_range(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
) -> (BoundaryPoint, BoundaryPoint) {
    let range = active_range(main_thread, document).expect("there is an active range");
    let (start, end) = boundary_points_of(main_thread, range);
    block_extend_a_range(main_thread, start, end)
}

/// https://w3c.github.io/editing/docs/execCommand/#justify-the-selection
pub(crate) fn justify_the_selection(main_thread: &mut MainThread<'_>, document: NodeRef, alignment: JustifyAlignment) {
    let align = fly_string("align");

    with_rooted_nodes(main_thread, |main_thread, element_list| {
        // 1. Block-extend the active range, and let new range be the result.
        let new_range = block_extend_the_active_range(main_thread, document);

        // 2. Let element list be a list of all editable Elements contained in new range that either has an attribute in the
        //    HTML namespace whose local name is "align", or has a style attribute that sets "text-align", or is a center.
        push_contained_nodes(main_thread, new_range, element_list, |main_thread, _, node| {
            if !is_editable(main_thread, node) || !node.is_element() {
                return false;
            }

            // AD-HOC: The align attribute of HTML elements is not in the HTML namespace, but in no namespace.
            has_attribute(main_thread, node, &align)
                || property_in_style_attribute(main_thread, node, property_id::TEXT_ALIGN).is_some()
                || is_element_named(node, Utf16StringUnits::Ascii(b"center"))
        });

        // 3. For each element in element list:
        for index in 0..element_list.len() {
            let element = element_list.get(index);

            // 1. If element has an attribute in the HTML namespace whose local name is "align", remove that attribute.
            // AD-HOC: See the note at step 2.
            history::remove_attribute(main_thread, element, &align);

            // 2. Unset the CSS property "text-align" on element, if it's set by a style attribute.
            hooks::set_inline_style_property(main_thread, element, property_id::TEXT_ALIGN, None);

            // 3. If element is a div or span or center with no attributes, remove it, preserving its descendants.
            let is_named = |name: &str| is_element_named(element, Utf16StringUnits::Ascii(name.as_bytes()));
            if (is_named("div") || is_named("span") || is_named("center")) && !has_attributes(element) {
                let active_range = active_range(main_thread, document);
                remove_node_preserving_its_descendants(main_thread, active_range, element);
            }

            // 4. If element is a center with one or more attributes, set the tag name of element to "div".
            if is_named("center") && has_attributes(element) {
                set_the_tag_name(main_thread, element, &fly_string("div"));
            }
        }
    });

    with_rooted_nodes(main_thread, |main_thread, node_list| {
        // 4. Block-extend the active range, and let new range be the result.
        let new_range = block_extend_the_active_range(main_thread, document);

        // 5. Let node list be a list of nodes, initially empty.

        // 6. For each node node contained in new range, append node to node list if the last member of node list (if any)
        //    is not an ancestor of node; node is editable; node is an allowed child of "div"; and node's alignment value is
        //    not alignment.
        push_contained_nodes(main_thread, new_range, node_list, |main_thread, node_list, node| {
            (node_list.is_empty() || !is_ancestor_of(node_list.last(), node))
                && is_editable(main_thread, node)
                && is_allowed_child_of_name(main_thread, node, "div")
                && alignment_value_of_node(main_thread, Some(node)) != alignment
        });

        // 7. While node list is not empty:
        let mut first = 0;
        while first < node_list.len() {
            // 1. Let sublist be a list of nodes, initially empty.
            // 2. Remove the first member of node list and append it to sublist.
            let mut end = first + 1;

            // 3. While node list is not empty, and the first member of node list is the nextSibling of the last member of
            //    sublist, remove the first member of node list and append it to sublist.
            while end < node_list.len() && Some(node_list.get(end)) == node_list.get(end - 1).next_sibling() {
                end += 1;
            }

            // 4. Wrap sublist. Sibling criteria returns true for any div that has one or both of the following two
            //    attributes and no other attributes, and false otherwise:
            //    * An align attribute whose value is an ASCII case-insensitive match for alignment.
            //    * A style attribute which sets exactly one CSS property (including unrecognized or invalid attributes),
            //      which is "text-align", which is set to alignment.
            //
            //    New parent instructions are to call createElement("div") on the context object, then set its CSS property
            //    "text-align" to alignment and return the result.
            let keyword = alignment_keyword(alignment);
            let keyword_units = Utf16StringUnits::Ascii(keyword.as_bytes());
            wrap(
                main_thread,
                &node_list.as_slice()[first..end],
                |main_thread, sibling| {
                    if !sibling.class_id().is_a(NodeClassId::HTMLDivElement) {
                        return false;
                    }
                    let mut number_of_matching_attributes = 0;
                    if attribute_value(main_thread, sibling, &align)
                        .is_some_and(|value| equals_ignoring_ascii_case(value.as_units(), keyword_units))
                    {
                        number_of_matching_attributes += 1;
                    }
                    if has_attribute(main_thread, sibling, &fly_string("style"))
                        && let Some(block) = hooks::inline_style_declarations(main_thread, sibling)
                        && block.properties().entries().len() + block.custom_properties().len() == 1
                        && let Some((text_align, _)) = declared_value(&block, property_id::TEXT_ALIGN)
                    {
                        let align_value = serialize_style_value_to_utf16(&text_align);
                        if equals_ignoring_ascii_case(Utf16StringUnits::Utf16(&align_value), keyword_units) {
                            number_of_matching_attributes += 1;
                        }
                    }
                    sibling.element_core().expect("a div is an element").attributes().len()
                        == number_of_matching_attributes
                },
                |main_thread| {
                    let div = hooks::create_element_named(
                        main_thread,
                        document,
                        &fly_string("div"),
                        ElementCreation::HtmlNamespace,
                    );
                    hooks::set_inline_style_property(main_thread, div, property_id::TEXT_ALIGN, Some(&string(keyword)));
                    Some(div)
                },
                false,
            );
            first = end;
        }
    });
}

/// Whether `element` has an attribute whose qualified name is `name`.
fn has_attribute(main_thread: &mut MainThread<'_>, element: NodeRef, name: &ak::Utf16FlyString) -> bool {
    attribute_value(main_thread, element, name).is_some()
}

/// The value of the attribute of `element` whose qualified name is `name`, if it has one.
fn attribute_value(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: &ak::Utf16FlyString,
) -> Option<ak::Utf16String> {
    // SAFETY: The name lives for the call.
    let qualified_name = unsafe { crate::dom::strings::BorrowedString::from_raw(name.raw_identity()) };
    let index = crate::dom::attributes::get_an_attribute_by_name(main_thread, element, qualified_name)?;
    Some(crate::dom::attributes::attribute_value_at(element, index))
}

/// https://w3c.github.io/editing/docs/execCommand/#selection's-list-state
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionsListState {
    Ol,
    Ul,
    Mixed,
    MixedOl,
    MixedUl,
    None,
}

fn is_ol(node: NodeRef) -> bool {
    node.class_id().is_a(NodeClassId::HTMLOListElement)
}

fn is_ul(node: NodeRef) -> bool {
    node.class_id().is_a(NodeClassId::HTMLUListElement)
}

fn is_li(node: NodeRef) -> bool {
    node.class_id().is_a(NodeClassId::HTMLLIElement)
}

/// Whether `node` is an ol or ul, or the child of an ol or ul, or an allowed child of "li", as the selection's list
/// state and toggling lists ask.
fn is_list_or_list_child_or_allowed_child_of_li(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    is_list(node) || node.parent().is_some_and(is_list) || is_allowed_child_of_name(main_thread, node, "li")
}

/// Pushes to `node_list` each node contained in the range from `start` to `end` that is editable, is not an
/// indentation element, and is a list, a child of one or an allowed child of "li", and of which the last node pushed is
/// not an ancestor.
fn push_list_candidates(
    main_thread: &mut MainThread<'_>,
    new_range: (BoundaryPoint, BoundaryPoint),
    node_list: &mut RootedNodes<'_>,
) {
    push_contained_nodes(main_thread, new_range, node_list, |main_thread, node_list, node| {
        is_editable(main_thread, node)
            && (node_list.is_empty() || !is_ancestor_of(node_list.last(), node))
            && !is_indentation_element(main_thread, node)
            && is_list_or_list_child_or_allowed_child_of_li(main_thread, node)
    });
}

/// https://w3c.github.io/editing/docs/execCommand/#selection's-list-state
pub(crate) fn selections_list_state(main_thread: &mut MainThread<'_>, document: NodeRef) -> SelectionsListState {
    // 1. If the active range is null, return "none".
    if active_range(main_thread, document).is_none() {
        return SelectionsListState::None;
    }

    with_rooted_nodes(main_thread, |main_thread, node_list| {
        // 2. Block-extend the active range, and let new range be the result.
        let new_range = block_extend_the_active_range(main_thread, document);

        // 3. Let node list be a list of nodes, initially empty.

        // 4. For each node contained in new range, append node to node list if the last member of node list (if any) is not
        //    an ancestor of node; node is editable; node is not an indentation element; and node is either an ol or ul, or
        //    the child of an ol or ul, or an allowed child of "li".
        push_list_candidates(main_thread, new_range, node_list);

        // 5. If node list is empty, return "none".
        if node_list.is_empty() {
            return SelectionsListState::None;
        }
        let node_list = node_list.as_slice();

        // 6. If every member of node list is either an ol or the child of an ol or the child of an li child of an ol, and
        //    none is a ul or an ancestor of a ul, return "ol".
        let is_ancestor_of_type = |node: NodeRef, is_type: fn(NodeRef) -> bool| {
            let mut descendant = next_in_pre_order(node, Some(node));
            while let Some(current) = descendant {
                if is_type(current) {
                    return true;
                }
                descendant = next_in_pre_order(current, Some(node));
            }
            false
        };
        let is_type_or_child_of_list_type = |node: NodeRef, is_type: fn(NodeRef) -> bool| {
            is_type(node)
                || node.parent().is_some_and(is_type)
                || node
                    .parent()
                    .is_some_and(|parent| is_li(parent) && parent.parent().is_some_and(is_type))
        };
        let is_type_or_child_or_ancestor_of_list_type = |node: NodeRef, is_type: fn(NodeRef) -> bool| {
            is_type_or_child_of_list_type(node, is_type) || is_ancestor_of_type(node, is_type)
        };

        let every_member_is_only = |is_type: fn(NodeRef) -> bool, is_other_type: fn(NodeRef) -> bool| {
            for &node in node_list {
                if !is_type_or_child_of_list_type(node, is_type) {
                    return false;
                }
                if is_other_type(node) || is_ancestor_of_type(node, is_other_type) {
                    return false;
                }
            }
            true
        };
        if every_member_is_only(is_ol, is_ul) {
            return SelectionsListState::Ol;
        }

        // 7. If every member of node list is either a ul or the child of a ul or the child of an li child of a ul, and none
        //    is an ol or an ancestor of an ol, return "ul".
        if every_member_is_only(is_ul, is_ol) {
            return SelectionsListState::Ul;
        }

        // 8. If some member of node list is either an ol or the child or ancestor of an ol or the child of an li child of
        //    an ol, and some member of node list is either a ul or the child or ancestor of a ul or the child of an li
        //    child of a ul, return "mixed".
        let mut any_is_ol = false;
        let mut any_is_ul = false;
        for &node in node_list {
            if is_type_or_child_or_ancestor_of_list_type(node, is_ol) {
                any_is_ol = true;
            }
            if is_type_or_child_or_ancestor_of_list_type(node, is_ul) {
                any_is_ul = true;
            }
            if any_is_ol && any_is_ul {
                break;
            }
        }
        if any_is_ol && any_is_ul {
            return SelectionsListState::Mixed;
        }

        // 9. If some member of node list is either an ol or the child or ancestor of an ol or the child of an li child of
        //    an ol, return "mixed ol".
        if any_is_ol {
            return SelectionsListState::MixedOl;
        }

        // 10. If some member of node list is either a ul or the child or ancestor of a ul or the child of an li child of a
        //     ul, return "mixed ul".
        if any_is_ul {
            return SelectionsListState::MixedUl;
        }

        // 11. Return "none".
        SelectionsListState::None
    })
}

/// https://w3c.github.io/editing/docs/execCommand/#toggle-lists
pub(crate) fn toggle_lists(main_thread: &mut MainThread<'_>, document: NodeRef, tag_name: &ak::Utf16FlyString) {
    let tag_name_is_ol = units_equal_ascii(tag_name.as_units(), "ol");
    assert!(tag_name_is_ol || units_equal_ascii(tag_name.as_units(), "ul"));

    // 1. Let mode be "disable" if the selection's list state is tag name, and "enable" otherwise.
    let list_state = selections_list_state(main_thread, document);
    let mode_is_enable = !((list_state == SelectionsListState::Ol && tag_name_is_ol)
        || (list_state == SelectionsListState::Ul && !tag_name_is_ol));

    // 2. Let other tag name be "ol" if tag name is "ul", and "ul" if tag name is "ol".
    let other_tag_name = fly_string(if tag_name_is_ol { "ul" } else { "ol" });
    let is_html_element_named_tag_name = |node: NodeRef| is_html_element_named_units(node, tag_name.as_units());
    let create_tag_name = |main_thread: &mut MainThread<'_>| {
        hooks::create_element_named(main_thread, document, tag_name, ElementCreation::HtmlNamespace)
    };

    with_rooted_nodes(main_thread, |main_thread, items| {
        // 3. Let items be a list of all lis that are inclusive ancestors of the active range's start and/or end node.
        let range = active_range(main_thread, document).expect("there is an active range");
        let ((start_node, _), (end_node, _)) = boundary_points_of(main_thread, range);
        for node in [start_node, end_node] {
            let mut ancestor = Some(node);
            while let Some(current) = ancestor {
                if is_li(current) && !items.as_slice().contains(&current) {
                    items.push(current);
                }
                ancestor = current.parent();
            }
        }

        // 4. For each item in items, normalize sublists of item.
        for index in 0..items.len() {
            let active_range = active_range(main_thread, document);
            normalize_sublists_in_node(main_thread, active_range, items.get(index));
        }
    });

    // 5. Block-extend the active range, and let new range be the result.
    // NB: The new range is live, as the steps below change the tree before they look at it again.
    let (start, end) = block_extend_the_active_range(main_thread, document);
    let new_range = hooks::create_range(main_thread, start.0, start.1, end.0, end.1);

    // 6. If mode is "enable", then let lists to convert consist of every editable HTML element with local name other
    //    tag name that is contained in new range, and for every list in lists to convert:
    if mode_is_enable {
        with_rooted_nodes(main_thread, |main_thread, lists_to_convert| {
            let bounds = boundary_points_of(main_thread, new_range);
            push_contained_nodes(main_thread, bounds, lists_to_convert, |main_thread, _, node| {
                is_editable(main_thread, node) && is_html_element_named_units(node, other_tag_name.as_units())
            });
            for index in 0..lists_to_convert.len() {
                let list = lists_to_convert.get(index);

                // 1. If list's previousSibling or nextSibling is an editable HTML element with local name tag name:
                let is_editable_tag_name_list = |main_thread: &MainThread<'_>, sibling: Option<NodeRef>| {
                    sibling.is_some_and(|sibling| {
                        is_html_element_named_tag_name(sibling) && is_editable(main_thread, sibling)
                    })
                };
                if is_editable_tag_name_list(main_thread, list.previous_sibling())
                    || is_editable_tag_name_list(main_thread, list.next_sibling())
                {
                    with_rooted_nodes(main_thread, |main_thread, children| {
                        // 1. Let children be list's children.
                        push_children(children, list);

                        // 2. Record the values of children, and let values be the result.
                        let values = record_the_values_of_nodes(main_thread, children.as_slice());

                        // 3. Split the parent of children.
                        let active_range = active_range(main_thread, document);
                        split_the_parent_of_nodes(main_thread, active_range, children.as_slice());

                        // 4. Wrap children, with sibling criteria returning true for an HTML element with local name tag name and
                        //    false otherwise.
                        wrap(
                            main_thread,
                            children.as_slice(),
                            |_, sibling| is_html_element_named_tag_name(sibling),
                            |_| None,
                            false,
                        );

                        // 5. Restore the values from values.
                        restore_the_values_of_nodes(main_thread, children.as_slice(), &values);
                    });
                }
                // 2. Otherwise, set the tag name of list to tag name.
                else {
                    set_the_tag_name(main_thread, list, tag_name);
                }
            }
        });
    }

    with_rooted_nodes(main_thread, |main_thread, node_list| {
        // 7. Let node list be a list of nodes, initially empty.

        // 8. For each node node contained in new range, if node is editable; the last member of node list (if any) is not
        //    an ancestor of node; node is not an indentation element; and either node is an ol or ul, or its parent is an
        //    ol or ul, or it is an allowed child of "li"; then append node to node list.
        let bounds = boundary_points_of(main_thread, new_range);
        push_list_candidates(main_thread, bounds, node_list);

        // 9. If mode is "enable", remove from node list any ol or ul whose parent is not also an ol or ul.
        if mode_is_enable {
            let mut kept = 0;
            for index in 0..node_list.len() {
                let node = node_list.get(index);
                let is_removed = (is_ol(node) && !node.parent().is_some_and(is_ol))
                    || (is_ul(node) && !node.parent().is_some_and(is_ul));
                if !is_removed {
                    node_list.swap(kept, index);
                    kept += 1;
                }
            }
            node_list.truncate(kept);
        }

        let mut first = 0;

        // 10. If mode is "disable", then while node list is not empty:
        if !mode_is_enable {
            while first < node_list.len() {
                // 1. Let sublist be an empty list of nodes.
                // 2. Remove the first member from node list and append it to sublist.
                let sublist_start = first;
                first += 1;

                // 3. If the first member of sublist is an HTML element with local name tag name, outdent it and continue this
                //    loop from the beginning.
                if is_html_element_named_tag_name(node_list.get(sublist_start)) {
                    outdent(main_thread, node_list.get(sublist_start));
                    continue;
                }

                // 4. While node list is not empty, and the first member of node list is the nextSibling of the last member of
                //    sublist and is not an HTML element with local name tag name, remove the first member from node list and
                //    append it to sublist.
                while first < node_list.len()
                    && Some(node_list.get(first)) == node_list.get(first - 1).next_sibling()
                    && !is_html_element_named_tag_name(node_list.get(first))
                {
                    first += 1;
                }
                let sublist = &node_list.as_slice()[sublist_start..first];

                // 5. Record the values of sublist, and let values be the result.
                let values = record_the_values_of_nodes(main_thread, sublist);

                // 6. Split the parent of sublist.
                let active_range = active_range(main_thread, document);
                split_the_parent_of_nodes(main_thread, active_range, sublist);

                // 7. Fix disallowed ancestors of each member of sublist.
                for &member in sublist {
                    fix_disallowed_ancestors_of_node(main_thread, member);
                }

                // 8. Restore the values from values.
                restore_the_values_of_nodes(main_thread, sublist, &values);
            }
            return;
        }

        // 11. Otherwise, while node list is not empty:
        while first < node_list.len() {
            with_rooted_nodes(main_thread, |main_thread, sublist| {
                // 1. Let sublist be an empty list of nodes.

                // 2. While either sublist is empty, or node list is not empty and its first member is the nextSibling of
                //    sublist's last member:
                // AD-HOC: This condition needs to be a bit different from what the spec describes, because node_list and
                //         sublist can both be empty at the same time: https://github.com/w3c/editing/issues/521
                while first < node_list.len()
                    && (sublist.is_empty() || Some(node_list.get(first)) == sublist.last().next_sibling())
                {
                    let first_member = node_list.get(first);

                    // 1. If node list's first member is a p or div, set the tag name of node list's first member to "li",
                    //    and append the result to sublist. Remove the first member from node list.
                    if first_member.class_id().is_a(NodeClassId::HTMLParagraphElement)
                        || first_member.class_id().is_a(NodeClassId::HTMLDivElement)
                    {
                        let li = set_the_tag_name(main_thread, first_member, &fly_string("li"));
                        sublist.push(li);
                        first += 1;
                    }
                    // 2. Otherwise, if the first member of node list is an li or ol or ul, remove it from node list and
                    //    append it to sublist.
                    else if is_li(first_member) || is_list(first_member) {
                        sublist.push(first_member);
                        first += 1;
                    }
                    // 3. Otherwise:
                    else {
                        // 1. Let nodes to wrap be a list of nodes, initially empty.
                        // 2. While nodes to wrap is empty, or node list is not empty and its first member is the
                        //    nextSibling of nodes to wrap's last member and the first member of node list is an inline node
                        //    and the last member of nodes to wrap is an inline node other than a br, remove the first
                        //    member from node list and append it to nodes to wrap.
                        let nodes_to_wrap_start = first;
                        first += 1;
                        while first < node_list.len()
                            && Some(node_list.get(first)) == node_list.get(first - 1).next_sibling()
                            && is_inline_node(main_thread, node_list.get(first))
                            && is_inline_node(main_thread, node_list.get(first - 1))
                            && !is_br(node_list.get(first - 1))
                        {
                            first += 1;
                        }

                        // 3. Wrap nodes to wrap, with new parent instructions returning the result of calling
                        //    createElement("li") on the context object. Append the result to sublist.
                        let result = wrap(
                            main_thread,
                            &node_list.as_slice()[nodes_to_wrap_start..first],
                            |_, _| false,
                            |main_thread| {
                                Some(hooks::create_element_named(
                                    main_thread,
                                    document,
                                    &fly_string("li"),
                                    ElementCreation::HtmlNamespace,
                                ))
                            },
                            false,
                        );
                        if let Some(result) = result {
                            sublist.push(result);
                        }
                    }
                }

                // 3. If sublist's first member's parent is an HTML element with local name tag name, or if every member of
                //    sublist is an ol or ul, continue this loop from the beginning.
                let first_parent = (!sublist.is_empty()).then(|| sublist.get(0).parent()).flatten();
                if first_parent.is_some_and(is_html_element_named_tag_name) {
                    return;
                }
                if sublist.as_slice().iter().all(|&member| is_list(member)) {
                    return;
                }

                // 4. If sublist's first member's parent is an HTML element with local name other tag name:
                if first_parent.is_some_and(|parent| is_html_element_named_units(parent, other_tag_name.as_units())) {
                    // 1. Record the values of sublist, and let values be the result.
                    let values = record_the_values_of_nodes(main_thread, sublist.as_slice());

                    // 2. Split the parent of sublist.
                    let active_range = active_range(main_thread, document);
                    split_the_parent_of_nodes(main_thread, active_range, sublist.as_slice());

                    // 3. Wrap sublist, with sibling criteria returning true for an HTML element with local name tag name
                    //    and false otherwise, and new parent instructions returning the result of calling
                    //    createElement(tag name) on the context object.
                    wrap(
                        main_thread,
                        sublist.as_slice(),
                        |_, sibling| is_html_element_named_tag_name(sibling),
                        |main_thread| Some(create_tag_name(main_thread)),
                        false,
                    );

                    // 4. Restore the values from values.
                    restore_the_values_of_nodes(main_thread, sublist.as_slice(), &values);

                    // 5. Continue this loop from the beginning.
                    return;
                }

                // 5. Wrap sublist, with sibling criteria returning true for an HTML element with local name tag name and
                //    false otherwise, and new parent instructions being the following:
                let first_member = sublist.get(0);
                let result = wrap(
                    main_thread,
                    sublist.as_slice(),
                    |_, sibling| is_html_element_named_tag_name(sibling),
                    |main_thread| {
                        // 1. If sublist's first member's parent is not an editable simple indentation element, or sublist's
                        //    first member's parent's previousSibling is not an editable HTML element with local name tag name,
                        //    call createElement(tag name) on the context object and return the result.
                        let first_parent = first_member.parent().expect("the first member of sublist has a parent");
                        let Some(list) = first_parent.previous_sibling().filter(|_| {
                            is_editable(main_thread, first_parent)
                                && is_simple_indentation_element(main_thread, first_parent)
                        }) else {
                            return Some(create_tag_name(main_thread));
                        };
                        if !is_html_element_named_tag_name(list) {
                            return Some(create_tag_name(main_thread));
                        }

                        // 2. Let list be sublist's first member's parent's previousSibling.

                        // 3. Normalize sublists of list's lastChild.
                        let last_child = list.last_child().expect("list has children");
                        let active_range = active_range(main_thread, document);
                        normalize_sublists_in_node(main_thread, active_range, last_child);

                        // 4. If list's lastChild is not an editable HTML element with local name tag name, call
                        //    createElement(tag name) on the context object, and append the result as the last child of list.
                        let last_child = list.last_child().expect("list has children");
                        if !is_editable(main_thread, last_child) || !is_html_element_named_tag_name(last_child) {
                            let new_list = create_tag_name(main_thread);
                            history::insert_node_before(main_thread, new_list, list, None);
                        }

                        // 5. Return the last child of list.
                        list.last_child()
                    },
                    false,
                );

                // 6. Fix disallowed ancestors of the previous step's result.
                if let Some(result) = result {
                    fix_disallowed_ancestors_of_node(main_thread, result);
                }
            });
        }
    });
}

// The exports below answer for the editing commands that are still in C++.

/// Runs `steps` with the main thread token and `node`.
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread from an FFI entry point.
unsafe fn with_node<R>(node: &NodeCell, steps: impl FnOnce(&mut MainThread<'_>, NodeRef) -> R) -> R {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(node, &main_thread) };
    steps(&mut main_thread, node)
}

/// Pushes to `items` each li that is an inclusive ancestor of `node` and is not in it yet.
fn push_inclusive_ancestor_lis(items: &mut RootedNodes<'_>, node: NodeRef) {
    for ancestor in core::iter::successors(Some(node), |ancestor| ancestor.parent()) {
        if is_li(ancestor) && !items.as_slice().contains(&ancestor) {
            items.push(ancestor);
        }
    }
}

/// The first two steps of the indent and the outdent commands.
fn normalize_sublists_of_the_lis_around_the_active_range(main_thread: &mut MainThread<'_>, document: NodeRef) {
    with_rooted_nodes(main_thread, |main_thread, items| {
        // 1. Let items be a list of all lis that are inclusive ancestors of the active range's start and/or end node.
        let range = active_range(main_thread, document).expect("there is an active range");
        let ((start_node, _), (end_node, _)) = boundary_points_of(main_thread, range);
        push_inclusive_ancestor_lis(items, start_node);
        push_inclusive_ancestor_lis(items, end_node);

        // 2. For each item in items, normalize sublists of item.
        for index in 0..items.len() {
            let active_range = active_range(main_thread, document);
            normalize_sublists_in_node(main_thread, active_range, items.get(index));
        }
    });
}

/// https://w3c.github.io/editing/docs/execCommand/#the-indent-command
pub(crate) fn indent_command_action(main_thread: &mut MainThread<'_>, document: NodeRef) -> bool {
    // 1. Let items be a list of all lis that are inclusive ancestors of the active range's start and/or end node.
    // 2. For each item in items, normalize sublists of item.
    normalize_sublists_of_the_lis_around_the_active_range(main_thread, document);

    with_rooted_nodes(main_thread, |main_thread, node_list| {
        // 3. Block-extend the active range, and let new range be the result.
        let new_range = block_extend_the_active_range(main_thread, document);

        // 4. Let node list be a list of nodes, initially empty.

        // 5. For each node node contained in new range, if node is editable and is an allowed child of "div" or "ol"
        //    and if the last member of node list (if any) is not an ancestor of node, append node to node list.
        push_contained_nodes(main_thread, new_range, node_list, |main_thread, node_list, node| {
            is_editable(main_thread, node)
                && (is_allowed_child_of_name(main_thread, node, "div")
                    || is_allowed_child_of_name(main_thread, node, "ol"))
                && (node_list.is_empty() || !is_ancestor_of(node_list.last(), node))
        });

        // 6. If the first visible member of node list is an li whose parent is an ol or ul:
        let mut first_visible = None;
        for index in 0..node_list.len() {
            if is_visible_node(main_thread, node_list.get(index)) {
                first_visible = Some(node_list.get(index));
                break;
            }
        }
        if let Some(first_visible) = first_visible
            && is_li(first_visible)
            && first_visible.parent().is_some_and(is_list)
        {
            // 1. Let sibling be node list's first visible member's previousSibling.
            let mut sibling = first_visible.previous_sibling();

            // 2. While sibling is invisible, set sibling to its previousSibling.
            while let Some(current) = sibling
                && is_invisible_node(main_thread, current)
            {
                sibling = current.previous_sibling();
            }

            // 3. If sibling is an li, normalize sublists of sibling.
            if let Some(sibling) = sibling
                && is_li(sibling)
            {
                let active_range = active_range(main_thread, document);
                normalize_sublists_in_node(main_thread, active_range, sibling);
            }
        }

        // 7. While node list is not empty:
        let mut first = 0;
        while first < node_list.len() {
            // 1. Let sublist be a list of nodes, initially empty.
            // 2. Remove the first member of node list and append it to sublist.
            let mut end = first + 1;

            // 3. While the first member of node list is the nextSibling of the last member of sublist, remove the first
            //    member of node list and append it to sublist.
            while end < node_list.len() && Some(node_list.get(end)) == node_list.get(end - 1).next_sibling() {
                end += 1;
            }

            // 4. Indent sublist.
            indent(main_thread, &node_list.as_slice()[first..end]);
            first = end;
        }
    });

    // AD-HOC: Return true.
    true
}

/// Whether `node` has an editable descendant.
fn has_editable_descendants(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    let mut descendant = next_in_pre_order(node, Some(node));
    while let Some(current) = descendant {
        if is_editable(main_thread, current) {
            return true;
        }
        descendant = next_in_pre_order(current, Some(node));
    }
    false
}

/// https://w3c.github.io/editing/docs/execCommand/#the-outdent-command
pub(crate) fn outdent_command_action(main_thread: &mut MainThread<'_>, document: NodeRef) -> bool {
    // 1. Let items be a list of all lis that are inclusive ancestors of the active range's start and/or end node.
    // 2. For each item in items, normalize sublists of item.
    normalize_sublists_of_the_lis_around_the_active_range(main_thread, document);

    with_rooted_nodes(main_thread, |main_thread, node_list| {
        // 3. Block-extend the active range, and let new range be the result.
        let new_range = block_extend_the_active_range(main_thread, document);

        // 4. Let node list be a list of nodes, initially empty.

        // 5. For each node node contained in new range, append node to node list if the last member of node list (if
        //    any) is not an ancestor of node; node is editable; and either node has no editable descendants, or is an
        //    ol or ul, or is an li whose parent is an ol or ul.
        push_contained_nodes(main_thread, new_range, node_list, |main_thread, node_list, node| {
            (node_list.is_empty() || !is_ancestor_of(node_list.last(), node))
                && is_editable(main_thread, node)
                && (!has_editable_descendants(main_thread, node)
                    || is_list(node)
                    || (is_li(node) && node.parent().is_some_and(is_list)))
        });

        // 6. While node list is not empty:
        let mut first = 0;
        while first < node_list.len() {
            // 1. While the first member of node list is an ol or ul or is not the child of an ol or ul, outdent it and
            //    remove it from node list.
            while first < node_list.len()
                && (is_list(node_list.get(first)) || !node_list.get(first).parent().is_some_and(is_list))
            {
                outdent(main_thread, node_list.get(first));
                first += 1;
            }

            // 2. If node list is empty, break from these substeps.
            if first == node_list.len() {
                break;
            }

            // 3. Let sublist be a list of nodes, initially empty.
            // 4. Remove the first member of node list and append it to sublist.
            let mut end = first + 1;

            // 5. While the first member of node list is the nextSibling of the last member of sublist, and the first
            //    member of node list is not an ol or ul, remove the first member of node list and append it to sublist.
            while end < node_list.len()
                && Some(node_list.get(end)) == node_list.get(end - 1).next_sibling()
                && !is_list(node_list.get(end))
            {
                end += 1;
            }
            let sublist = &node_list.as_slice()[first..end];

            // 6. Record the values of sublist, and let values be the result.
            let values = record_the_values_of_nodes(main_thread, sublist);

            // 7. Split the parent of sublist.
            let active_range = active_range(main_thread, document);
            split_the_parent_of_nodes(main_thread, active_range, sublist);

            // 8. Fix disallowed ancestors of each member of sublist.
            for &member in sublist {
                fix_disallowed_ancestors_of_node(main_thread, member);
            }

            // 9. Restore the values from values.
            restore_the_values_of_nodes(main_thread, sublist, &values);
            first = end;
        }
    });

    // 7. Return true.
    true
}

/// Calls `callback` with the alignment value of each visible editable node that is contained in the result of
/// block-extending the active range and has no children, until it breaks, or returns false where the active range is
/// null, as the justify commands do.
fn for_each_alignment_value_in_the_block_extended_active_range(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    mut callback: impl FnMut(JustifyAlignment) -> ControlFlow<()>,
) -> bool {
    let Some(range) = active_range(main_thread, document) else {
        return false;
    };
    let (start, end) = boundary_points_of(main_thread, range);
    let new_range = block_extend_a_range(main_thread, start, end);
    for_each_contained_node(main_thread, new_range, |main_thread, node| {
        if !is_visible_node(main_thread, node) || !is_editable(main_thread, node) || node.first_child().is_some() {
            return ControlFlow::Continue(());
        }
        callback(alignment_value_of_node(main_thread, Some(node)))
    });
    true
}

/// https://w3c.github.io/editing/docs/execCommand/#the-justifycenter-command
pub(crate) fn justify_command_action(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    alignment: JustifyAlignment,
) -> bool {
    // NB: This definition is taken from the "justifyCenter" spec and was made generic.

    // Justify the selection with alignment "[alignment]", then return true.
    justify_the_selection(main_thread, document, alignment);
    true
}

/// https://w3c.github.io/editing/docs/execCommand/#the-justifycenter-command
pub(crate) fn justify_indeterminate(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    alignment: JustifyAlignment,
) -> bool {
    // NOTE: This definition is taken from the "justifyCenter" spec and was made generic.

    // Return false if the active range is null. Otherwise, block-extend the active range.
    // Return true if among visible editable nodes that are contained in the result and have no children, at least one
    // has alignment value "[alignment]" and at least one does not. Otherwise return false.
    let (mut has_alignment, mut has_other_alignment) = (false, false);
    for_each_alignment_value_in_the_block_extended_active_range(main_thread, document, |value| {
        if value == alignment {
            has_alignment = true;
        } else {
            has_other_alignment = true;
        }
        if has_alignment && has_other_alignment {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });
    has_alignment && has_other_alignment
}

/// https://w3c.github.io/editing/docs/execCommand/#the-justifycenter-command
pub(crate) fn justify_state(main_thread: &mut MainThread<'_>, document: NodeRef, alignment: JustifyAlignment) -> bool {
    // NOTE: This definition is taken from the "justifyCenter" spec and was made generic.

    // Return false if the active range is null. Otherwise, block-extend the active range.
    // Return true if there is at least one visible editable node that is contained in the result and has no children,
    // and all such nodes have alignment value "[alignment]". Otherwise return false.
    let (mut has_node, mut all_have_alignment) = (false, true);
    for_each_alignment_value_in_the_block_extended_active_range(main_thread, document, |value| {
        has_node = true;
        if value == alignment {
            return ControlFlow::Continue(());
        }
        all_have_alignment = false;
        ControlFlow::Break(())
    });
    has_node && all_have_alignment
}

/// https://w3c.github.io/editing/docs/execCommand/#the-justifycenter-command
pub(crate) fn justify_value(main_thread: &mut MainThread<'_>, document: NodeRef) -> &'static str {
    // NOTE: This definition is taken from the "justifyCenter" spec and was made generic.

    // Return the empty string if the active range is null. Otherwise, block-extend the active range, and return the
    // alignment value of the first visible editable node that is contained in the result and has no children.
    let mut first_value = None;
    if !for_each_alignment_value_in_the_block_extended_active_range(main_thread, document, |value| {
        first_value = Some(value);
        ControlFlow::Break(())
    }) {
        return "";
    }

    // If there is no such node, return "left".
    match first_value.unwrap_or(JustifyAlignment::Left) {
        JustifyAlignment::Center => "center",
        JustifyAlignment::Justify => "justify",
        JustifyAlignment::Left => "left",
        JustifyAlignment::Right => "right",
    }
}

/// The command that C++ names by the raw word `raw_command` of a string, which must be one of those that `Command`
/// names.
///
/// # Safety
///
/// `raw_command` must be the raw word of a live string.
unsafe fn command_of_raw(raw_command: usize) -> Command {
    // SAFETY: Guaranteed by the caller.
    let name = unsafe { ak::Utf16FlyString::from_raw_borrowed(raw_command) };
    Command::from_name(name.as_units()).expect("the command is an inline formatting command")
}

/// The string whose raw word C++ passes as `raw`, or none where it passes 0.
///
/// # Safety
///
/// `raw` must be 0 or the raw word of a live string.
unsafe fn optional_string_of_raw(raw: usize) -> Option<ak::Utf16String> {
    // SAFETY: Guaranteed by the caller.
    (raw != 0).then(|| unsafe { ak::Utf16String::from_raw_borrowed(raw) })
}

/// The nodes that C++ passes as `count` nodes from `nodes`.
///
/// # Safety
///
/// `nodes` must point to `count` live nodes, which C++ roots, or be anything where `count` is 0.
unsafe fn nodes_of_raw<'a>(nodes: *const NodeRef, count: usize) -> &'a [NodeRef] {
    // SAFETY: Guaranteed by the caller.
    unsafe { ak::slice_from_raw_parts(nodes, count) }
}

/// https://w3c.github.io/editing/docs/execCommand/#set-the-selection's-value
///
/// # Safety
///
/// The document must be live, `raw_command` the raw word of a live string naming an inline formatting command,
/// `new_value` 0 or the raw word of a live string, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_set_the_selections_value(
    document: &NodeCell,
    raw_command: usize,
    new_value: usize,
) {
    // SAFETY: Guaranteed by the caller.
    let (command, new_value) = unsafe { (command_of_raw(raw_command), optional_string_of_raw(new_value)) };
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(document, |main_thread, document| {
            set_the_selections_value(main_thread, document, command, new_value.as_ref());
        });
    }
}

/// https://w3c.github.io/editing/docs/execCommand/#clear-the-value
///
/// # Safety
///
/// The element must be live, `raw_command` the raw word of a live string naming an inline formatting command, and the
/// call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_clear_the_value(element: &NodeCell, raw_command: usize) {
    // SAFETY: Guaranteed by the caller.
    let command = unsafe { command_of_raw(raw_command) };
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(element, |main_thread, element| {
            with_rooted_nodes(main_thread, |main_thread, result| {
                clear_the_value(main_thread, command, element, result);
            });
        });
    }
}

/// https://w3c.github.io/editing/docs/execCommand/#set-the-tag-name
///
/// # Safety
///
/// The element must be live, `new_name` the raw word of a live string, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_set_the_tag_name(element: &NodeCell, new_name: usize) -> NonNull<NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let new_name = unsafe { ak::Utf16FlyString::from_raw_borrowed(new_name) };
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(element, |main_thread, element| {
            NonNull::from(set_the_tag_name(main_thread, element, &new_name).cell())
        })
    }
}

/// https://w3c.github.io/editing/docs/execCommand/#fix-disallowed-ancestors
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_fix_disallowed_ancestors_of_node(node: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    unsafe { with_node(node, fix_disallowed_ancestors_of_node) }
}

/// Records the values of the `count` nodes at `nodes`, see record_the_values_of_nodes(), writing to `values`, which
/// has room for nine values per node, the raw word of each value, which C++ adopts, or 0 where it is null.
///
/// # Safety
///
/// `nodes` must point to `count` live nodes, which C++ roots, `values` to room for nine words per node, and the call
/// must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_record_the_values_of_nodes(
    nodes: *const NodeRef,
    count: usize,
    values: *mut usize,
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller.
    let nodes = unsafe { nodes_of_raw(nodes, count) };
    for (index, value) in record_the_values_of_nodes(&mut main_thread, nodes)
        .into_iter()
        .enumerate()
    {
        // SAFETY: The caller made room for nine words per node.
        unsafe { values.add(index).write(value.map_or(0, ak::Utf16String::into_raw)) };
    }
}

/// Restores the values that rust_editing_record_the_values_of_nodes() recorded for the `count` nodes at `nodes`, see
/// restore_the_values_of_nodes(), from `values`, whose strings C++ keeps.
///
/// # Safety
///
/// `nodes` must point to `count` live nodes, which C++ roots, `values` to nine words per node, each 0 or the raw word
/// of a live string, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_restore_the_values_of_nodes(
    nodes: *const NodeRef,
    count: usize,
    values: *const usize,
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller.
    let nodes = unsafe { nodes_of_raw(nodes, count) };
    let values: Vec<_> = (0..count * RECORDED_COMMANDS.len())
        // SAFETY: The caller passes nine words per node, each 0 or the raw word of a live string.
        .map(|index| unsafe { optional_string_of_raw(values.add(index).read()) })
        .collect();
    restore_the_values_of_nodes(&mut main_thread, nodes, &values);
}

/// The sibling criteria of a wrap that C++ asks for, see rust_editing_wrap().
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WrapSiblingCriteria {
    /// Returning false.
    None,
    /// Returning true for an HTML element with the local name, and no attributes.
    HtmlElementWithoutAttributes,
}

/// https://w3c.github.io/editing/docs/execCommand/#wrap
///
/// Wraps the `count` nodes at `nodes`, with the sibling criteria `criteria` for the local name `name`, and new parent
/// instructions returning the result of calling createElement(name) on the node document of the first node, and keeps
/// the line break before the wrapped nodes where `preserve_preceding_line_break` is set. Answers the new parent, or
/// null.
///
/// # Safety
///
/// `nodes` must point to `count` live nodes, which C++ roots, at least one, `name` must be the raw word of a live
/// string, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_wrap(
    nodes: *const NodeRef,
    count: usize,
    criteria: WrapSiblingCriteria,
    name: usize,
    preserve_preceding_line_break: bool,
) -> *mut NodeCell {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller.
    let nodes = unsafe { nodes_of_raw(nodes, count) };
    // SAFETY: Guaranteed by the caller.
    let name = unsafe { ak::Utf16FlyString::from_raw_borrowed(name) };
    let document = nodes[0].document();
    let result = wrap(
        &mut main_thread,
        nodes,
        |_, sibling| {
            criteria == WrapSiblingCriteria::HtmlElementWithoutAttributes
                && is_html_element_named_units(sibling, name.as_units())
                && !has_attributes(sibling)
        },
        |main_thread| {
            Some(hooks::create_element_named(
                main_thread,
                document,
                &name,
                ElementCreation::HtmlNamespace,
            ))
        },
        preserve_preceding_line_break,
    );
    result.map_or(core::ptr::null_mut(), |node| NonNull::from(node.cell()).as_ptr())
}

/// Whether the element gives its children formatting that its parent does not, see element_changes_formatting().
///
/// # Safety
///
/// The element must be live and have a parent, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_element_changes_formatting(element: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe { with_node(element, element_changes_formatting) }
}

/// Whether the values `a` and `b` of the command that C++ names by the raw word `raw_command` of a string are loosely
/// equivalent at `context`, each 0 for null or the raw word of a live string.
/// https://w3c.github.io/editing/docs/execCommand/#loosely-equivalent-values
///
/// # Safety
///
/// The node must be live, the strings as above, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_values_are_loosely_equivalent(
    raw_command: usize,
    a: usize,
    b: usize,
    context: &NodeCell,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (command, a, b) = unsafe {
        (
            command_of_raw(raw_command),
            optional_string_of_raw(a),
            optional_string_of_raw(b),
        )
    };
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(context, |main_thread, context| {
            values_are_loosely_equivalent(main_thread, command, a.as_ref(), b.as_ref(), context)
        })
    }
}

/// https://w3c.github.io/editing/docs/execCommand/#outdent
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_outdent(node: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    unsafe { with_node(node, outdent) }
}

/// https://w3c.github.io/editing/docs/execCommand/#the-justifycenter-command
///
/// # Safety
///
/// The document must be live and have an active range, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_justify_command_action(document: &NodeCell, alignment: JustifyAlignment) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(document, |main_thread, document| {
            justify_command_action(main_thread, document, alignment)
        })
    }
}

/// https://w3c.github.io/editing/docs/execCommand/#selection's-list-state
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_selections_list_state(document: &NodeCell) -> SelectionsListState {
    // SAFETY: Guaranteed by the caller.
    unsafe { with_node(document, selections_list_state) }
}

/// https://w3c.github.io/editing/docs/execCommand/#toggle-lists
///
/// # Safety
///
/// The document must be live and have an active range, `tag_name` the raw word of a live string, "ol" or "ul", and the
/// call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_toggle_lists(document: &NodeCell, tag_name: usize) {
    // SAFETY: Guaranteed by the caller.
    let tag_name = unsafe { ak::Utf16FlyString::from_raw_borrowed(tag_name) };
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(document, |main_thread, document| {
            toggle_lists(main_thread, document, &tag_name);
        });
    }
}

/// https://w3c.github.io/editing/docs/execCommand/#the-indent-command
///
/// # Safety
///
/// The document must be live and have an active range, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_indent_command_action(document: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe { with_node(document, indent_command_action) }
}

/// https://w3c.github.io/editing/docs/execCommand/#the-outdent-command
///
/// # Safety
///
/// The document must be live and have an active range, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_outdent_command_action(document: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe { with_node(document, outdent_command_action) }
}

/// https://w3c.github.io/editing/docs/execCommand/#the-justifycenter-command
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_justify_indeterminate(document: &NodeCell, alignment: JustifyAlignment) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(document, |main_thread, document| {
            justify_indeterminate(main_thread, document, alignment)
        })
    }
}

/// https://w3c.github.io/editing/docs/execCommand/#the-justifycenter-command
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_justify_state(document: &NodeCell, alignment: JustifyAlignment) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_node(document, |main_thread, document| {
            justify_state(main_thread, document, alignment)
        })
    }
}

/// https://w3c.github.io/editing/docs/execCommand/#the-justifycenter-command
///
/// Returns the raw word of a new string, which C++ adopts.
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_justify_value(document: &NodeCell) -> usize {
    // SAFETY: Guaranteed by the caller.
    let value = unsafe { with_node(document, justify_value) };
    ak::Utf16String::from_ascii(value.as_bytes()).into_raw()
}
