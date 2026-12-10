/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The commands that execCommand() and the queryCommand*() methods find by name, and the commands among them that
//! have no section of their own here: formatBlock, the list commands, and the miscellaneous commands.
//! https://w3c.github.io/editing/docs/execCommand/#properties-of-commands

use core::ops::ControlFlow;

use ak::Utf16StringUnits;

use crate::dom::editability::{is_editable, is_editable_or_editing_host};
use crate::dom::hooks::{self, ElementCreation, SelectionChange};
use crate::dom::node::NodeCell;
use crate::dom::node_core::{DOCUMENT_EDITING_CSS_STYLING_FLAG, DOCUMENT_EDITING_DEFAULT_SINGLE_LINE_CONTAINER_IS_P};
use crate::dom::node_ref::NodeRef;
use crate::dom::rooted_nodes::with_rooted_nodes;
use crate::dom::strings::{equals_ignoring_ascii_case, units_equal_ascii};
use crate::editing::algorithms::JustifyAlignment;
use crate::editing::algorithms::{
    BoundaryPoint, NodeOrName, active_range, block_extend_a_range, is_additional_formattable_block_name,
    is_allowed_child_of_node, is_br, is_formattable_block_name, is_html_element, is_in_same_editing_host,
    is_non_list_single_line_container, is_prohibited_paragraph_child, is_single_line_container, is_visible_node,
    local_name, next_in_pre_order, remove_node_preserving_its_descendants, split_the_parent_of_nodes,
};
use crate::editing::command_values::Command;
use crate::editing::commands::{
    css_styling_flag, default_single_line_container_name, insert_horizontal_rule_action, insert_image_action,
    query_command_indeterm, query_command_state, query_command_value, remove_format_action,
    take_the_action_for_command,
};
use crate::editing::deletion::{active_range_points, delete_action, forward_delete_action};
use crate::editing::formatting::{
    SelectionsListState, fix_disallowed_ancestors_of_node, for_each_contained_node, has_attributes,
    indent_command_action, is_html_element_named_units, justify_command_action, justify_indeterminate, justify_state,
    justify_value, outdent_command_action, record_the_values_of_nodes, restore_the_values_of_nodes,
    selections_list_state, toggle_lists, wrap,
};
use crate::editing::history::{self, HistoryAction, apply_history_action};
use crate::editing::insertion::{
    InsertedHtml, insert_html, insert_linebreak_action, insert_paragraph_action, insert_text_action,
};
use crate::html::title::body_element;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// A command of the editing specification that execCommand() and the queryCommand*() methods support.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditingCommand {
    BackColor,
    Bold,
    CreateLink,
    DefaultParagraphSeparator,
    Delete,
    FontName,
    FontSize,
    ForeColor,
    FormatBlock,
    ForwardDelete,
    HiliteColor,
    Indent,
    InsertHorizontalRule,
    InsertHTML,
    InsertImage,
    InsertLineBreak,
    InsertOrderedList,
    InsertParagraph,
    InsertText,
    InsertUnorderedList,
    Italic,
    JustifyCenter,
    JustifyFull,
    JustifyLeft,
    JustifyRight,
    Outdent,
    Redo,
    RemoveFormat,
    SelectAll,
    Strikethrough,
    StyleWithCSS,
    Subscript,
    Superscript,
    Underline,
    Undo,
    Unlink,
    UseCSS,
}

const COMMANDS: [(&str, EditingCommand); 37] = [
    ("backColor", EditingCommand::BackColor),
    ("bold", EditingCommand::Bold),
    ("createLink", EditingCommand::CreateLink),
    ("defaultParagraphSeparator", EditingCommand::DefaultParagraphSeparator),
    ("delete", EditingCommand::Delete),
    ("fontName", EditingCommand::FontName),
    ("fontSize", EditingCommand::FontSize),
    ("foreColor", EditingCommand::ForeColor),
    ("formatBlock", EditingCommand::FormatBlock),
    ("forwardDelete", EditingCommand::ForwardDelete),
    ("hiliteColor", EditingCommand::HiliteColor),
    ("indent", EditingCommand::Indent),
    ("insertHorizontalRule", EditingCommand::InsertHorizontalRule),
    ("insertHTML", EditingCommand::InsertHTML),
    ("insertImage", EditingCommand::InsertImage),
    ("insertLineBreak", EditingCommand::InsertLineBreak),
    ("insertOrderedList", EditingCommand::InsertOrderedList),
    ("insertParagraph", EditingCommand::InsertParagraph),
    ("insertText", EditingCommand::InsertText),
    ("insertUnorderedList", EditingCommand::InsertUnorderedList),
    ("italic", EditingCommand::Italic),
    ("justifyCenter", EditingCommand::JustifyCenter),
    ("justifyFull", EditingCommand::JustifyFull),
    ("justifyLeft", EditingCommand::JustifyLeft),
    ("justifyRight", EditingCommand::JustifyRight),
    ("outdent", EditingCommand::Outdent),
    ("redo", EditingCommand::Redo),
    ("removeFormat", EditingCommand::RemoveFormat),
    ("selectAll", EditingCommand::SelectAll),
    ("strikethrough", EditingCommand::Strikethrough),
    ("styleWithCSS", EditingCommand::StyleWithCSS),
    ("subscript", EditingCommand::Subscript),
    ("superscript", EditingCommand::Superscript),
    ("underline", EditingCommand::Underline),
    ("undo", EditingCommand::Undo),
    ("unlink", EditingCommand::Unlink),
    ("useCSS", EditingCommand::UseCSS),
];

impl EditingCommand {
    /// The command whose name is an ASCII case-insensitive match for `name`, if there is one.
    fn named(name: Utf16StringUnits<'_>) -> Option<Self> {
        COMMANDS
            .iter()
            .find(|(candidate, _)| equals_ignoring_ascii_case(name, ascii(candidate)))
            .map(|&(_, command)| command)
    }

    /// https://w3c.github.io/editing/docs/execCommand/#preserves-overrides
    fn preserves_overrides(self) -> bool {
        matches!(
            self,
            Self::Delete
                | Self::FormatBlock
                | Self::ForwardDelete
                | Self::Indent
                | Self::InsertHorizontalRule
                | Self::InsertHTML
                | Self::InsertImage
                | Self::InsertLineBreak
                | Self::InsertOrderedList
                | Self::InsertParagraph
                | Self::InsertUnorderedList
                | Self::JustifyCenter
                | Self::JustifyFull
                | Self::JustifyLeft
                | Self::JustifyRight
                | Self::Outdent
        )
    }

    /// The inline formatting command this is, if it is one.
    /// https://w3c.github.io/editing/docs/execCommand/#inline-formatting-commands
    fn inline_formatting_command(self) -> Option<Command> {
        Some(match self {
            Self::BackColor => Command::BackColor,
            Self::Bold => Command::Bold,
            Self::CreateLink => Command::CreateLink,
            Self::FontName => Command::FontName,
            Self::FontSize => Command::FontSize,
            Self::ForeColor => Command::ForeColor,
            Self::HiliteColor => Command::HiliteColor,
            Self::Italic => Command::Italic,
            Self::Strikethrough => Command::Strikethrough,
            Self::Subscript => Command::Subscript,
            Self::Superscript => Command::Superscript,
            Self::Underline => Command::Underline,
            Self::Unlink => Command::Unlink,
            _ => return None,
        })
    }

    /// The alignment of the justify command this is, if it is one.
    fn justify_alignment(self) -> Option<JustifyAlignment> {
        Some(match self {
            Self::JustifyCenter => JustifyAlignment::Center,
            Self::JustifyFull => JustifyAlignment::Justify,
            Self::JustifyLeft => JustifyAlignment::Left,
            Self::JustifyRight => JustifyAlignment::Right,
            _ => return None,
        })
    }
}

fn ascii(string: &str) -> Utf16StringUnits<'_> {
    Utf16StringUnits::Ascii(string.as_bytes())
}

fn fly_string(name: &str) -> ak::Utf16FlyString {
    ak::Utf16FlyString::from_utf8(name)
}

/// Whether `node` is an element whose local name is "dd" or "dt".
fn is_dd_or_dt(node: NodeRef) -> bool {
    local_name(&node).is_some_and(|name| units_equal_ascii(name, "dd") || units_equal_ascii(name, "dt"))
}

/// Whether `node` is an HTML element whose local name is a formattable block name.
fn is_formattable_block(node: NodeRef) -> bool {
    is_html_element(node) && local_name(&node).is_some_and(is_formattable_block_name)
}

/// Whether `node` is the ancestor of a prohibited paragraph child.
fn is_ancestor_of_prohibited_paragraph_child(node: NodeRef) -> bool {
    let mut descendant = node.first_child();
    while let Some(current) = descendant {
        if is_prohibited_paragraph_child(current) {
            return true;
        }
        descendant = next_in_pre_order(current, Some(node));
    }
    false
}

/// The block-extended active range of `document`, if it has an active range.
fn block_extended_active_range(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
) -> Option<(BoundaryPoint, BoundaryPoint)> {
    let (start, end) = active_range_points(main_thread, document)?;
    Some(block_extend_a_range(main_thread, start, end))
}

/// The node that formatBlock reads the type of for `node`: while node's parent is editable and in the same editing host
/// as node, and node is not an HTML element whose local name is a formattable block name, set node to its parent.
fn formattable_block_ancestor(main_thread: &MainThread<'_>, mut node: NodeRef) -> NodeRef {
    while let Some(parent) = node.parent()
        && is_editable(main_thread, parent)
        && is_in_same_editing_host(main_thread, node, parent)
        && !is_formattable_block(node)
    {
        node = parent;
    }
    node
}

/// https://w3c.github.io/editing/docs/execCommand/#the-defaultparagraphseparator-command
fn default_paragraph_separator_action(document: NodeRef, value: Utf16StringUnits<'_>) -> bool {
    // Let value be converted to ASCII lowercase. If value is then equal to "p" or "div", set the context object's
    // default single-line container name to value, then return true.
    let is_p = equals_ignoring_ascii_case(value, ascii("p"));
    if is_p || equals_ignoring_ascii_case(value, ascii("div")) {
        document
            .document_core()
            .set_editing_flag(DOCUMENT_EDITING_DEFAULT_SINGLE_LINE_CONTAINER_IS_P, is_p);
        return true;
    }

    // Otherwise, return false.
    false
}

/// https://w3c.github.io/editing/docs/execCommand/#the-formatblock-command
fn format_block_action(main_thread: &mut MainThread<'_>, document: NodeRef, value: Utf16StringUnits<'_>) -> bool {
    // 1. If value begins with a "<" character and ends with a ">" character, remove the first and last characters from
    //    it.
    let mut range = 0..value.len();
    if value.len() >= 2
        && value.code_unit_at(0) == u16::from(b'<')
        && value.code_unit_at(value.len() - 1) == u16::from(b'>')
    {
        range = 1..value.len() - 1;
    }

    // 2. Let value be converted to ASCII lowercase.
    let lowercased_value: Vec<u16> = range
        .map(|index| {
            let code_unit = value.code_unit_at(index);
            u8::try_from(code_unit).map_or(code_unit, |byte| u16::from(byte.to_ascii_lowercase()))
        })
        .collect();
    let value = Utf16StringUnits::Utf16(&lowercased_value);

    // 3. If value is not a formattable block name, return false.
    if !is_formattable_block_name(value) {
        return false;
    }
    let tag_name = ak::Utf16FlyString::from_utf16(&lowercased_value);

    // 4. Block-extend the active range, and let new range be the result.
    let Some(new_range) = block_extended_active_range(main_thread, document) else {
        return true;
    };

    with_rooted_nodes(main_thread, |main_thread, node_list| {
        // 5. Let node list be an empty list of nodes.
        // 6. For each node node contained in new range, append node to node list if it is editable, the last member of
        //    original node list (if any) is not an ancestor of node, node is either a non-list single-line container or
        //    an allowed child of "p" or a dd or dt, and node is not the ancestor of a prohibited paragraph child.
        for_each_contained_node(main_thread, new_range, |main_thread, node| {
            if is_editable(main_thread, node)
                && (node_list.is_empty() || !is_ancestor(node_list.last(), node))
                && (is_non_list_single_line_container(node)
                    || is_allowed_child_of_node(main_thread, NodeOrName::Node(node), NodeOrName::Name(ascii("p")))
                    || is_dd_or_dt(node))
                && !is_ancestor_of_prohibited_paragraph_child(node)
            {
                node_list.push(node);
            }
            ControlFlow::Continue(())
        });

        // 7. Record the values of node list, and let values be the result.
        let values = record_the_values_of_nodes(main_thread, node_list.as_slice());

        // 8. For each node in node list, while node is the descendant of an editable HTML element in the same editing
        //    host, whose local name is a formattable block name, and which is not the ancestor of a prohibited paragraph
        //    child, split the parent of the one-node list consisting of node.
        for index in 0..node_list.len() {
            let node = node_list.get(index);
            while core::iter::successors(node.parent(), |ancestor| ancestor.parent()).any(|ancestor| {
                is_editable(main_thread, ancestor)
                    && is_html_element(ancestor)
                    && is_in_same_editing_host(main_thread, node, ancestor)
                    && local_name(&ancestor).is_some_and(is_formattable_block_name)
                    && !is_ancestor_of_prohibited_paragraph_child(ancestor)
            }) {
                let active_range = active_range(main_thread, document);
                split_the_parent_of_nodes(main_thread, active_range, &node_list.as_slice()[index..=index]);
            }
        }

        // 9. Restore the values from values.
        restore_the_values_of_nodes(main_thread, node_list.as_slice(), &values);

        // 10. While node list is not empty:
        let mut first = 0;
        while first < node_list.len() {
            with_rooted_nodes(main_thread, |main_thread, sublist| {
                let first_node = node_list.get(first);

                // 1. If the first member of node list is a single-line container:
                if is_single_line_container(first_node) {
                    // AD-HOC: The spec makes note of single-line containers without children, and how they should
                    //         probably disappear given that Firefox and Opera did this at the time. We're going to
                    //         follow their lead and remove the node if it has no children.
                    if first_node.first_child().is_none() {
                        history::remove_node(main_thread, first_node);
                        first += 1;
                        return;
                    }

                    // 1. Let sublist be the children of the first member of node list.
                    let mut child = first_node.first_child();
                    while let Some(current) = child {
                        sublist.push(current);
                        child = current.next_sibling();
                    }

                    // 2. Record the values of sublist, and let values be the result.
                    let values = record_the_values_of_nodes(main_thread, sublist.as_slice());

                    // 3. Remove the first member of node list from its parent, preserving its descendants.
                    let active_range = active_range(main_thread, document);
                    remove_node_preserving_its_descendants(main_thread, active_range, first_node);

                    // 4. Restore the values from values.
                    restore_the_values_of_nodes(main_thread, sublist.as_slice(), &values);

                    // 5. Remove the first member from node list.
                    first += 1;
                }
                // 2. Otherwise:
                else {
                    // 1. Let sublist be an empty list of nodes.
                    // 2. Remove the first member of node list and append it to sublist.
                    sublist.push(first_node);
                    first += 1;

                    // 3. While node list is not empty, and the first member of node list is the nextSibling of the last
                    //    member of sublist, and the first member of node list is not a single-line container, and the
                    //    last member of sublist is not a br, remove the first member of node list and append it to
                    //    sublist.
                    while first < node_list.len()
                        && Some(node_list.get(first)) == sublist.last().next_sibling()
                        && !is_single_line_container(node_list.get(first))
                        && !is_br(sublist.last())
                    {
                        sublist.push(node_list.get(first));
                        first += 1;
                    }
                }

                // 3. Wrap sublist. If value is "div" or "p", sibling criteria returns false; otherwise it returns true
                //    for an HTML element with local name value and no attributes, and false otherwise. New parent
                //    instructions return the result of running createElement(value) on the context object. Then fix
                //    disallowed ancestors of the result.
                // INTEROP: Browsers do not merge the sectioning and grouping elements that they also support with
                //          their siblings.
                let merges_with_siblings = !units_equal_ascii(tag_name.as_units(), "div")
                    && !units_equal_ascii(tag_name.as_units(), "p")
                    && !is_additional_formattable_block_name(tag_name.as_units());
                let result = wrap(
                    main_thread,
                    sublist.as_slice(),
                    |_, sibling| {
                        merges_with_siblings
                            && is_html_element_named_units(sibling, tag_name.as_units())
                            && !has_attributes(sibling)
                    },
                    |main_thread| {
                        Some(hooks::create_element_named(
                            main_thread,
                            document,
                            &tag_name,
                            ElementCreation::HtmlNamespace,
                        ))
                    },
                    false,
                );
                if let Some(result) = result {
                    fix_disallowed_ancestors_of_node(main_thread, result);
                }
            });
        }
    });

    // 11. Return true.
    true
}

/// Whether `ancestor` is an ancestor of `node`.
fn is_ancestor(ancestor: NodeRef, node: NodeRef) -> bool {
    core::iter::successors(node.parent(), |current| current.parent()).any(|current| current == ancestor)
}

/// https://w3c.github.io/editing/docs/execCommand/#the-formatblock-command
fn format_block_indeterminate(main_thread: &mut MainThread<'_>, document: NodeRef) -> bool {
    // 1. If the active range is null, return the empty string.
    // AD-HOC: We're returning false instead. See https://github.com/w3c/editing/issues/474
    // 2. Block-extend the active range, and let new range be the result.
    let Some(new_range) = block_extended_active_range(main_thread, document) else {
        return false;
    };

    // 3. Let node list be all visible editable nodes that are contained in new range and have no children.
    // 4. If node list is empty, return false.
    // 5. Let type be null.
    // NB: The nodes are read as they are found, as reading them changes nothing.
    let mut node_type: Option<Option<ak::Utf16FlyString>> = None;
    let mut is_indeterminate = false;

    // 6. For each node in node list:
    for_each_contained_node(main_thread, new_range, |main_thread, node| {
        if !is_visible_node(main_thread, node) || !is_editable(main_thread, node) || node.first_child().is_some() {
            return ControlFlow::Continue(());
        }

        // 1. While node's parent is editable and in the same editing host as node, and node is not an HTML element
        //    whose local name is a formattable block name, set node to its parent.
        let node = formattable_block_ancestor(main_thread, node);

        // 2. Let current type be the empty string.
        // 3. If node is an editable HTML element whose local name is a formattable block name, and node is not the
        //    ancestor of a prohibited paragraph child, set current type to node's local name.
        let current_type = (is_editable(main_thread, node) && is_formattable_block(node))
            .then(|| {
                node.element_core()
                    .map(|element| element.qualified_name().parts().local_name().to_fly_string())
            })
            .flatten();

        match &node_type {
            // 4. If type is null, set type to current type.
            None => node_type = Some(current_type),
            // 5. Otherwise, if type does not equal current type, return true.
            Some(node_type) if *node_type != current_type => {
                is_indeterminate = true;
                return ControlFlow::Break(());
            }
            Some(_) => {}
        }
        ControlFlow::Continue(())
    });

    // 7. Return false.
    is_indeterminate
}

/// https://w3c.github.io/editing/docs/execCommand/#the-formatblock-command
fn format_block_value(main_thread: &mut MainThread<'_>, document: NodeRef) -> ak::Utf16String {
    // 1. If the active range is null, return the empty string.
    // 2. Block-extend the active range, and let new range be the result.
    let Some(new_range) = block_extended_active_range(main_thread, document) else {
        return ak::Utf16String::from_ascii(b"");
    };

    // 3. Let node be the first visible editable node that is contained in new range and has no children. If there is no
    //    such node, return the empty string.
    let mut found = None;
    for_each_contained_node(main_thread, new_range, |main_thread, node| {
        if is_visible_node(main_thread, node) && is_editable(main_thread, node) && node.first_child().is_none() {
            found = Some(node);
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    });
    let Some(node) = found else {
        return ak::Utf16String::from_ascii(b"");
    };

    // 4. While node's parent is editable and in the same editing host as node, and node is not an HTML element whose
    //    local name is a formattable block name, set node to its parent.
    let node = formattable_block_ancestor(main_thread, node);

    // 5. If node is an editable HTML element whose local name is a formattable block name, and node is not the ancestor
    //    of a prohibited paragraph child, return node's local name, converted to ASCII lowercase.
    if is_editable(main_thread, node) && is_formattable_block(node) && !is_ancestor_of_prohibited_paragraph_child(node)
    {
        return node
            .element_core()
            .map(|element| element.qualified_name().parts().local_name().to_fly_string())
            .map_or_else(
                || ak::Utf16String::from_ascii(b""),
                |name| ak::Utf16String::from_units_concatenation([name.as_units()]).to_ascii_lowercase(),
            );
    }

    // 6. Return the empty string.
    ak::Utf16String::from_ascii(b"")
}

/// https://w3c.github.io/editing/docs/execCommand/#the-selectall-command
fn select_all_action(main_thread: &mut MainThread<'_>, document: NodeRef) -> bool {
    // NOTE: The spec mentions "This is totally broken". So fair warning :^)

    // INTEROP: When the selection is inside an editing host, Chromium selects that host's contents rather than the
    //          whole document (the spec itself notes that this is what should happen). Reuse the Select All user
    //          action, which selects the complete active editing host with rendered caret endpoints.
    if let Some((start, _)) = active_range_points(main_thread, document)
        && is_editable_or_editing_host(main_thread, start.0)
    {
        hooks::change_selection(main_thread, document, SelectionChange::SelectAllOfEditingHost, None);
        return true;
    }

    // 1. Let target be the body element of the context object.
    // 2. If target is null, let target be the context object's documentElement.
    let target = body_element(document).or_else(|| {
        core::iter::successors(document.first_child(), |child| child.next_sibling()).find(|child| child.is_element())
    });

    match target {
        // 3. If target is null, call getSelection() on the context object, and call removeAllRanges() on the result.
        None => hooks::change_selection(main_thread, document, SelectionChange::RemoveAllRanges, None),
        // 4. Otherwise, call getSelection() on the context object, and call selectAllChildren(target) on the result.
        Some(target) => hooks::change_selection(
            main_thread,
            document,
            SelectionChange::SelectAllChildren,
            Some((target, 0)),
        ),
    }

    // 5. Return true.
    true
}

/// https://w3c.github.io/editing/docs/execCommand/#take-the-action
fn take_the_action(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    command: EditingCommand,
    value: &ak::Utf16String,
) -> bool {
    if let Some(command) = command.inline_formatting_command() {
        return take_the_action_for_command(main_thread, document, command, value);
    }
    if let Some(alignment) = command.justify_alignment() {
        return justify_command_action(main_thread, document, alignment);
    }
    match command {
        EditingCommand::DefaultParagraphSeparator => default_paragraph_separator_action(document, value.as_units()),
        EditingCommand::Delete => delete_action(main_thread, document),
        EditingCommand::FormatBlock => format_block_action(main_thread, document, value.as_units()),
        EditingCommand::ForwardDelete => forward_delete_action(main_thread, document),
        EditingCommand::Indent => indent_command_action(main_thread, document),
        EditingCommand::InsertHorizontalRule => insert_horizontal_rule_action(main_thread, document),
        EditingCommand::InsertHTML => insert_html(main_thread, document, InsertedHtml::Markup(value)),
        EditingCommand::InsertImage => insert_image_action(main_thread, document, value),
        EditingCommand::InsertLineBreak => insert_linebreak_action(main_thread, document),
        // https://w3c.github.io/editing/docs/execCommand/#the-insertorderedlist-command
        EditingCommand::InsertOrderedList => {
            // Toggle lists with tag name "ol", then return true.
            toggle_lists(main_thread, document, &fly_string("ol"));
            true
        }
        EditingCommand::InsertParagraph => insert_paragraph_action(main_thread, document),
        EditingCommand::InsertText => insert_text_action(main_thread, document, value.as_units()),
        // https://w3c.github.io/editing/docs/execCommand/#the-insertunorderedlist-command
        EditingCommand::InsertUnorderedList => {
            // Toggle lists with tag name "ul", then return true.
            toggle_lists(main_thread, document, &fly_string("ul"));
            true
        }
        EditingCommand::Outdent => outdent_command_action(main_thread, document),
        // https://w3c.github.io/editing/docs/execCommand/#the-redo-command
        // Action: As defined by the UndoManager specification.
        //
        // INTEROP: The UndoManager specification is defunct and never defined this, so we match Chromium: replay the
        //          most recently undone step, restore its ending selection, and fire a non-cancelable input event with
        //          inputType "historyRedo" at the step's editing host.
        EditingCommand::Redo => apply_history_action(main_thread, document, HistoryAction::Redo),
        EditingCommand::RemoveFormat => remove_format_action(main_thread, document),
        EditingCommand::SelectAll => select_all_action(main_thread, document),
        // https://w3c.github.io/editing/docs/execCommand/#the-stylewithcss-command
        EditingCommand::StyleWithCSS => {
            // If value is an ASCII case-insensitive match for the string "false", set the CSS styling flag to false.
            // Otherwise, set the CSS styling flag to true.
            let is_false = equals_ignoring_ascii_case(value.as_units(), ascii("false"));
            document
                .document_core()
                .set_editing_flag(DOCUMENT_EDITING_CSS_STYLING_FLAG, !is_false);

            // Either way, return true.
            true
        }
        // https://w3c.github.io/editing/docs/execCommand/#the-undo-command
        // Action: As defined by the UndoManager specification.
        //
        // INTEROP: The UndoManager specification is defunct and never defined this, so we match Chromium: unapply the
        //          most recent undo step, restore its starting selection, and fire a non-cancelable input event with
        //          inputType "historyUndo" at the step's editing host.
        EditingCommand::Undo => apply_history_action(main_thread, document, HistoryAction::Undo),
        // https://w3c.github.io/editing/docs/execCommand/#the-usecss-command
        EditingCommand::UseCSS => {
            // If value is an ASCII case-insensitive match for the string "false", set the CSS styling flag to true.
            // Otherwise, set the CSS styling flag to false.
            let is_false = equals_ignoring_ascii_case(value.as_units(), ascii("false"));
            document
                .document_core()
                .set_editing_flag(DOCUMENT_EDITING_CSS_STYLING_FLAG, is_false);

            // Either way, return true.
            true
        }
        _ => unreachable!("the inline formatting and justify commands are handled above"),
    }
}

/// Whether `command` is indeterminate. A command without indeterminacy is not.
/// https://w3c.github.io/editing/docs/execCommand/#querycommandindeterm()
fn is_indeterminate(main_thread: &mut MainThread<'_>, document: NodeRef, command: EditingCommand) -> bool {
    if let Some(command) = command.inline_formatting_command() {
        return query_command_indeterm(main_thread, document, command);
    }
    if let Some(alignment) = command.justify_alignment() {
        return justify_indeterminate(main_thread, document, alignment);
    }
    match command {
        EditingCommand::FormatBlock => format_block_indeterminate(main_thread, document),
        // https://w3c.github.io/editing/docs/execCommand/#the-insertorderedlist-command
        // True if the selection's list state is "mixed" or "mixed ol", false otherwise.
        EditingCommand::InsertOrderedList => matches!(
            selections_list_state(main_thread, document),
            SelectionsListState::Mixed | SelectionsListState::MixedOl
        ),
        // https://w3c.github.io/editing/docs/execCommand/#the-insertunorderedlist-command
        // True if the selection's list state is "mixed" or "mixed ul", false otherwise.
        EditingCommand::InsertUnorderedList => matches!(
            selections_list_state(main_thread, document),
            SelectionsListState::Mixed | SelectionsListState::MixedUl
        ),
        _ => false,
    }
}

/// The state of `command`. A command without a state has none that is true.
/// https://w3c.github.io/editing/docs/execCommand/#querycommandstate()
fn state(main_thread: &mut MainThread<'_>, document: NodeRef, command: EditingCommand) -> bool {
    if let Some(command) = command.inline_formatting_command() {
        return query_command_state(main_thread, document, command);
    }
    if let Some(alignment) = command.justify_alignment() {
        return justify_state(main_thread, document, alignment);
    }
    match command {
        // https://w3c.github.io/editing/docs/execCommand/#the-insertorderedlist-command
        // True if the selection's list state is "ol", false otherwise.
        EditingCommand::InsertOrderedList => selections_list_state(main_thread, document) == SelectionsListState::Ol,
        // https://w3c.github.io/editing/docs/execCommand/#the-insertunorderedlist-command
        // True if the selection's list state is "ul", false otherwise.
        EditingCommand::InsertUnorderedList => selections_list_state(main_thread, document) == SelectionsListState::Ul,
        // https://w3c.github.io/editing/docs/execCommand/#the-stylewithcss-command
        // True if the CSS styling flag is true, otherwise false.
        EditingCommand::StyleWithCSS => css_styling_flag(document),
        _ => false,
    }
}

/// The value of `command`. A command without a value has the empty string.
/// https://w3c.github.io/editing/docs/execCommand/#querycommandvalue()
fn value(main_thread: &mut MainThread<'_>, document: NodeRef, command: EditingCommand) -> ak::Utf16String {
    if command.justify_alignment().is_some() {
        return ak::Utf16String::from_ascii(justify_value(main_thread, document).as_bytes());
    }
    match command {
        EditingCommand::BackColor
        | EditingCommand::FontName
        | EditingCommand::FontSize
        | EditingCommand::ForeColor
        | EditingCommand::HiliteColor => {
            let command = command
                .inline_formatting_command()
                .expect("the command is an inline formatting command");
            query_command_value(main_thread, document, command)
        }
        // https://w3c.github.io/editing/docs/execCommand/#the-defaultparagraphseparator-command
        // Return the context object's default single-line container name.
        EditingCommand::DefaultParagraphSeparator => {
            ak::Utf16String::from_units_concatenation([default_single_line_container_name(document).as_units()])
        }
        EditingCommand::FormatBlock => format_block_value(main_thread, document),
        _ => ak::Utf16String::from_ascii(b""),
    }
}

/// What C++ learns of the command that it finds by name.
#[repr(C)]
pub struct EditingCommandFacts {
    pub command: EditingCommand,
    /// https://w3c.github.io/editing/docs/execCommand/#preserves-overrides
    pub preserves_overrides: bool,
}

/// Finds the command whose name is an ASCII case-insensitive match for the string whose raw word is `raw_name`, and
/// answers whether there is one, which is whether it is supported. Where there is, `out` receives its facts.
///
/// # Safety
///
/// `raw_name` must be the raw word of a live string, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_find_command(raw_name: usize, out: &mut EditingCommandFacts) -> bool {
    // SAFETY: Guaranteed by the caller.
    let name = unsafe { ak::Utf16FlyString::from_raw_borrowed(raw_name) };
    let Some(command) = EditingCommand::named(name.as_units()) else {
        return false;
    };
    *out = EditingCommandFacts {
        command,
        preserves_overrides: command.preserves_overrides(),
    };
    true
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
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    take_the_action(&mut main_thread, document, command, &value)
}

/// Whether `command` is indeterminate, as queryCommandIndeterm() answers.
/// https://w3c.github.io/editing/docs/execCommand/#querycommandindeterm()
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_command_indeterminate(document: &NodeCell, command: EditingCommand) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    is_indeterminate(&mut main_thread, document, command)
}

/// The state of `command`, as queryCommandState() answers.
/// https://w3c.github.io/editing/docs/execCommand/#querycommandstate()
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_command_state(document: &NodeCell, command: EditingCommand) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    state(&mut main_thread, document, command)
}

/// The value of `command`, as queryCommandValue() answers, as the raw word of a new string, which C++ adopts.
/// https://w3c.github.io/editing/docs/execCommand/#querycommandvalue()
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_editing_command_value(document: &NodeCell, command: EditingCommand) -> usize {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    value(&mut main_thread, document, command).into_raw()
}
