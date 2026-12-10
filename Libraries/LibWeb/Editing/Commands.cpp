/*
 * Copyright (c) 2024-2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/RootVector.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Range.h>
#include <LibWeb/Editing/CommandNames.h>
#include <LibWeb/Editing/Commands.h>
#include <LibWeb/Editing/EditingHistory.h>
#include <LibWeb/Editing/Internal/Algorithms.h>
#include <LibWeb/HTML/HTMLBRElement.h>
#include <LibWeb/Selection/SelectionModifier.h>

namespace Web::Editing {

// https://w3c.github.io/editing/docs/execCommand/#the-defaultparagraphseparator-command
bool command_default_paragraph_separator_action(DOM::Document& document, Utf16View input_value)
{
    // Let value be converted to ASCII lowercase.
    auto value = input_value.to_ascii_lowercase();

    // If value is then equal to "p" or "div", set the context object's default single-line
    // container name to value, then return true.
    if (value == HTML::TagNames::p) {
        document.set_default_single_line_container_name(HTML::TagNames::p);
        return true;
    }
    if (value == HTML::TagNames::div) {
        document.set_default_single_line_container_name(HTML::TagNames::div);
        return true;
    }

    // Otherwise, return false.
    return false;
}

// https://w3c.github.io/editing/docs/execCommand/#the-defaultparagraphseparator-command
Utf16String command_default_paragraph_separator_value(DOM::Document const& document)
{
    // Return the context object's default single-line container name.
    return document.default_single_line_container_name().to_utf16_string();
}

// https://w3c.github.io/editing/docs/execCommand/#the-delete-command
bool command_delete_action(DOM::Document& document, Utf16View)
{
    return DOM::RustFFI::rust_editing_delete_command_action(&document, DOM::RustFFI::DeletionCommand::Delete);
}

// https://w3c.github.io/editing/docs/execCommand/#the-formatblock-command
bool command_format_block_action(DOM::Document& document, Utf16View value)
{
    // 1. If value begins with a "<" character and ends with a ">" character, remove the first and last characters from
    //    it.
    Utf16View resulting_value = value;
    if (value.starts_with('<') && value.ends_with('>'))
        resulting_value = value.substring_view(1, value.length_in_code_units() - 2);

    // 2. Let value be converted to ASCII lowercase.
    auto lowercased_resulting_value = resulting_value.to_ascii_lowercase();
    resulting_value = lowercased_resulting_value.utf16_view();

    // 3. If value is not a formattable block name, return false.
    auto local_name = formattable_block_name_from_utf16(resulting_value);
    if (!local_name.has_value())
        return false;

    // 4. Block-extend the active range, and let new range be the result.
    GC::Ref<DOM::Range> new_range = as<DOM::Range>(*DOM::RustFFI::rust_editing_block_extend_a_range(&*active_range(document)));

    // 5. Let node list be an empty list of nodes.
    GC::RootVector<GC::Ref<DOM::Node>> node_list;

    // 6. For each node node contained in new range, append node to node list if it is editable, the last member of
    //    original node list (if any) is not an ancestor of node, node is either a non-list single-line container or an
    //    allowed child of "p" or a dd or dt, and node is not the ancestor of a prohibited paragraph child.
    auto is_ancestor_of_prohibited_paragraph_child = [](GC::Ref<DOM::Node> node) {
        bool result = false;
        node->for_each_in_subtree([&result](GC::Ref<DOM::Node> descendant) {
            if (DOM::RustFFI::rust_editing_is_prohibited_paragraph_child(&*descendant)) {
                result = true;
                return TraversalDecision::Break;
            }
            return TraversalDecision::Continue;
        });
        return result;
    };
    new_range->for_each_contained([&](GC::Ref<DOM::Node> node) {
        if (auto const* element = as_if<DOM::Element>(*node); node->is_editable()
            && (node_list.is_empty() || !node_list.last()->is_ancestor_of(node))
            && (DOM::RustFFI::rust_editing_is_non_list_single_line_container(&*node) || DOM::RustFFI::rust_editing_is_allowed_child_of_node(&*node, 0, nullptr, HTML::TagNames::p.raw_identity())
                || (element && element->local_name().is_one_of(HTML::TagNames::dd, HTML::TagNames::dt)))
            && !is_ancestor_of_prohibited_paragraph_child(node)) {
            node_list.append(node);
        }
        return IterationDecision::Continue;
    });

    // 7. Record the values of node list, and let values be the result.
    auto values = record_the_values_of_nodes(node_list);

    // 8. For each node in node list, while node is the descendant of an editable HTML element in the same editing host,
    //    whose local name is a formattable block name, and which is not the ancestor of a prohibited paragraph child,
    //    split the parent of the one-node list consisting of node.
    for (auto node : node_list) {
        while (true) {
            bool is_matching_descendant = false;
            node->for_each_ancestor([&](GC::Ref<DOM::Node> ancestor) {
                if (ancestor->is_editable() && is<HTML::HTMLElement>(*ancestor) && DOM::RustFFI::rust_editing_is_in_same_editing_host(&*node, &*ancestor)
                    && DOM::RustFFI::rust_editing_local_name_is(static_cast<DOM::Element&>(*ancestor).local_name().raw_identity(), DOM::RustFFI::LocalNameQuestion::IsFormattableBlockName)
                    && !is_ancestor_of_prohibited_paragraph_child(ancestor)) {
                    is_matching_descendant = true;
                    return IterationDecision::Break;
                }
                return IterationDecision::Continue;
            });
            if (!is_matching_descendant)
                break;

            GC::Ref<DOM::Node> one_node_list[] { node };
            DOM::RustFFI::rust_editing_split_the_parent_of_nodes(one_node_list, 1);
        }
    }

    // 9. Restore the values from values.
    restore_the_values_of_nodes(values);

    // 10. While node list is not empty:
    while (!node_list.is_empty()) {
        GC::RootVector<GC::Ref<DOM::Node>> sublist;

        // 1. If the first member of node list is a single-line container:
        if (DOM::RustFFI::rust_editing_is_single_line_container(&*node_list.first())) {
            // AD-HOC: The spec makes note of single-line containers without children, and how they should probably
            //         disappear given that Firefox and Opera did this at the time. We're going to follow their lead and
            //         remove the node if it has no children.
            if (!node_list.first()->has_children()) {
                DOM::RustFFI::rust_editing_remove_node(&*node_list.take_first());
                continue;
            }

            // 1. Let sublist be the children of the first member of node list.
            node_list.first()->for_each_child([&sublist](GC::Ref<DOM::Node> child) {
                sublist.append(child);
                return IterationDecision::Continue;
            });

            // 2. Record the values of sublist, and let values be the result.
            auto values = record_the_values_of_nodes(sublist);

            // 3. Remove the first member of node list from its parent, preserving its descendants.
            DOM::RustFFI::rust_editing_remove_node_preserving_its_descendants(&*(node_list.first()));

            // 4. Restore the values from values.
            restore_the_values_of_nodes(values);

            // 5. Remove the first member from node list.
            node_list.take_first();
        }

        // 2. Otherwise:
        else {
            // 1. Let sublist be an empty list of nodes.
            // 2. Remove the first member of node list and append it to sublist.
            sublist.append(node_list.take_first());

            // 3. While node list is not empty, and the first member of node list is the nextSibling of the last member
            //    of sublist, and the first member of node list is not a single-line container, and the last member of
            //    sublist is not a br, remove the first member of node list and append it to sublist.
            while (!node_list.is_empty() && node_list.first().ptr() == sublist.last()->next_sibling()
                && !DOM::RustFFI::rust_editing_is_single_line_container(&*node_list.first()) && !is<HTML::HTMLBRElement>(*sublist.last()))
                sublist.append(node_list.take_first());
        }

        // 3. Wrap sublist. If value is "div" or "p", sibling criteria returns false; otherwise it returns true for an
        //    HTML element with local name value and no attributes, and false otherwise. New parent instructions return
        //    the result of running createElement(value) on the context object. Then fix disallowed ancestors of the
        //    result.
        // INTEROP: Browsers do not merge the sectioning and grouping elements that they also support with their
        //          siblings.
        auto sibling_criteria = resulting_value.is_one_of("div"sv, "p"sv) || DOM::RustFFI::rust_editing_local_name_is(local_name->raw_identity(), DOM::RustFFI::LocalNameQuestion::IsAdditionalFormattableBlockName)
            ? DOM::RustFFI::WrapSiblingCriteria::None
            : DOM::RustFFI::WrapSiblingCriteria::HtmlElementWithoutAttributes;
        GC::Ptr<DOM::Node> result = DOM::RustFFI::rust_editing_wrap(sublist.data(), sublist.size(), sibling_criteria, local_name->raw_identity(), false);
        if (result)
            DOM::RustFFI::rust_editing_fix_disallowed_ancestors_of_node(result.ptr());
    }

    // 11. Return true.
    return true;
}

// https://w3c.github.io/editing/docs/execCommand/#the-formatblock-command
bool command_format_block_indeterminate(DOM::Document const& document)
{
    // 1. If the active range is null, return the empty string.
    // AD-HOC: We're returning false instead. See https://github.com/w3c/editing/issues/474
    auto range = active_range(document);
    if (!range)
        return false;

    // 2. Block-extend the active range, and let new range be the result.
    GC::Ref<DOM::Range> new_range = as<DOM::Range>(*DOM::RustFFI::rust_editing_block_extend_a_range(&*range));

    // 3. Let node list be all visible editable nodes that are contained in new range and have no children.
    GC::RootVector<GC::Ref<DOM::Node>> node_list;
    new_range->for_each_contained([&](GC::Ref<DOM::Node> node) {
        if (DOM::RustFFI::rust_editing_is_visible_node(&*node) && node->is_editable() && !node->has_children())
            node_list.append(node);
        return IterationDecision::Continue;
    });

    // 4. If node list is empty, return false.
    if (node_list.is_empty())
        return false;

    // 5. Let type be null.
    Optional<Utf16FlyString> type;

    // 6. For each node in node list:
    for (auto node : node_list) {
        // 1. While node's parent is editable and in the same editing host as node, and node is not an HTML element
        //    whose local name is a formattable block name, set node to its parent.
        while (node->parent() && node->parent()->is_editable() && DOM::RustFFI::rust_editing_is_in_same_editing_host(&*node, &*node->parent())
            && !(is<HTML::HTMLElement>(*node) && DOM::RustFFI::rust_editing_local_name_is(static_cast<DOM::Element&>(*node).local_name().raw_identity(), DOM::RustFFI::LocalNameQuestion::IsFormattableBlockName)))
            node = *node->parent();

        // 2. Let current type be the empty string.
        Utf16FlyString current_type;

        // 3. If node is an editable HTML element whose local name is a formattable block name, and node is not the
        //    ancestor of a prohibited paragraph child, set current type to node's local name.
        if (auto const* html_element = as_if<HTML::HTMLElement>(*node); node->is_editable() && html_element
            && DOM::RustFFI::rust_editing_local_name_is(html_element->local_name().raw_identity(), DOM::RustFFI::LocalNameQuestion::IsFormattableBlockName))
            current_type = html_element->local_name();

        // 4. If type is null, set type to current type.
        if (!type.has_value()) {
            type = current_type;
        }

        // 5. Otherwise, if type does not equal current type, return true.
        else if (type.value() != current_type) {
            return true;
        }
    }

    // 7. Return false.
    return false;
}

// https://w3c.github.io/editing/docs/execCommand/#the-formatblock-command
Utf16String command_format_block_value(DOM::Document const& document)
{
    // 1. If the active range is null, return the empty string.
    auto range = active_range(document);
    if (!range)
        return {};

    // 2. Block-extend the active range, and let new range be the result.
    GC::Ref<DOM::Range> new_range = as<DOM::Range>(*DOM::RustFFI::rust_editing_block_extend_a_range(&*range));

    // 3. Let node be the first visible editable node that is contained in new range and has no children. If there is no
    //    such node, return the empty string.
    GC::Ptr<DOM::Node> node;
    new_range->for_each_contained([&](GC::Ref<DOM::Node> contained_node) {
        if (DOM::RustFFI::rust_editing_is_visible_node(&*contained_node) && contained_node->is_editable() && !contained_node->has_children()) {
            node = contained_node;
            return IterationDecision::Break;
        }
        return IterationDecision::Continue;
    });
    if (!node)
        return {};

    // 4. While node's parent is editable and in the same editing host as node, and node is not an HTML element whose
    //    local name is a formattable block name, set node to its parent.
    while (node->parent() && node->parent()->is_editable() && DOM::RustFFI::rust_editing_is_in_same_editing_host(&*node, &*node->parent())
        && !(is<HTML::HTMLElement>(*node) && DOM::RustFFI::rust_editing_local_name_is(static_cast<DOM::Element&>(*node).local_name().raw_identity(), DOM::RustFFI::LocalNameQuestion::IsFormattableBlockName)))
        node = node->parent();

    // 5. If node is an editable HTML element whose local name is a formattable block name, and node is not the ancestor
    //    of a prohibited paragraph child, return node's local name, converted to ASCII lowercase.
    if (auto const* html_element = as_if<HTML::HTMLElement>(*node); node->is_editable() && html_element
        && DOM::RustFFI::rust_editing_local_name_is(html_element->local_name().raw_identity(), DOM::RustFFI::LocalNameQuestion::IsFormattableBlockName)) {
        bool is_ancestor_of_prohibited_paragraph_child = false;
        node->for_each_in_subtree([&is_ancestor_of_prohibited_paragraph_child](GC::Ref<DOM::Node> descendant) {
            if (DOM::RustFFI::rust_editing_is_prohibited_paragraph_child(&*descendant)) {
                is_ancestor_of_prohibited_paragraph_child = true;
                return TraversalDecision::Break;
            }
            return TraversalDecision::Continue;
        });
        if (!is_ancestor_of_prohibited_paragraph_child)
            return html_element->local_name().to_ascii_lowercase().to_utf16_string();
    }

    // 6. Return the empty string.
    return {};
}

// https://w3c.github.io/editing/docs/execCommand/#the-forwarddelete-command
bool command_forward_delete_action(DOM::Document& document, Utf16View)
{
    return DOM::RustFFI::rust_editing_delete_command_action(&document, DOM::RustFFI::DeletionCommand::ForwardDelete);
}

bool command_insert_html_action(DOM::Document& document, Utf16View value)
{
    return DOM::RustFFI::rust_editing_command_action(&document, DOM::RustFFI::EditingCommand::InsertHTML, Utf16String::from_utf16(value).raw_identity());
}

bool insert_pasted_fragment(DOM::Document& document, DOM::DocumentFragment& fragment)
{
    return DOM::RustFFI::rust_editing_insert_pasted_fragment(&document, &fragment);
}

// https://w3c.github.io/editing/docs/execCommand/#the-insertlinebreak-command
bool command_insert_linebreak_action(DOM::Document& document, Utf16View)
{
    return DOM::RustFFI::rust_editing_command_action(&document, DOM::RustFFI::EditingCommand::InsertLineBreak, Utf16String {}.raw_identity());
}

// https://w3c.github.io/editing/docs/execCommand/#the-insertorderedlist-command
bool command_insert_ordered_list_action(DOM::Document& document, Utf16View)
{
    // Toggle lists with tag name "ol", then return true.
    DOM::RustFFI::rust_editing_toggle_lists(&document, HTML::TagNames::ol.raw_identity());
    return true;
}

// https://w3c.github.io/editing/docs/execCommand/#the-insertorderedlist-command
bool command_insert_ordered_list_indeterminate(DOM::Document const& document)
{
    // True if the selection's list state is "mixed" or "mixed ol", false otherwise.
    return first_is_one_of(DOM::RustFFI::rust_editing_selections_list_state(&document), DOM::RustFFI::SelectionsListState::Mixed, DOM::RustFFI::SelectionsListState::MixedOl);
}

// https://w3c.github.io/editing/docs/execCommand/#the-insertorderedlist-command
bool command_insert_ordered_list_state(DOM::Document const& document)
{
    // True if the selection's list state is "ol", false otherwise.
    return DOM::RustFFI::rust_editing_selections_list_state(&document) == DOM::RustFFI::SelectionsListState::Ol;
}

// https://w3c.github.io/editing/docs/execCommand/#the-insertparagraph-command
bool command_insert_paragraph_action(DOM::Document& document, Utf16View)
{
    return DOM::RustFFI::rust_editing_command_action(&document, DOM::RustFFI::EditingCommand::InsertParagraph, Utf16String {}.raw_identity());
}

// https://w3c.github.io/editing/docs/execCommand/#the-inserttext-command
bool command_insert_text_action(DOM::Document& document, Utf16View value)
{
    return DOM::RustFFI::rust_editing_command_action(&document, DOM::RustFFI::EditingCommand::InsertText, Utf16String::from_utf16(value).raw_identity());
}

// https://w3c.github.io/editing/docs/execCommand/#the-insertunorderedlist-command
bool command_insert_unordered_list_action(DOM::Document& document, Utf16View)
{
    // Toggle lists with tag name "ul", then return true.
    DOM::RustFFI::rust_editing_toggle_lists(&document, HTML::TagNames::ul.raw_identity());
    return true;
}

// https://w3c.github.io/editing/docs/execCommand/#the-insertunorderedlist-command
bool command_insert_unordered_list_indeterminate(DOM::Document const& document)
{
    // True if the selection's list state is "mixed" or "mixed ul", false otherwise.
    return first_is_one_of(DOM::RustFFI::rust_editing_selections_list_state(&document), DOM::RustFFI::SelectionsListState::Mixed, DOM::RustFFI::SelectionsListState::MixedUl);
}

// https://w3c.github.io/editing/docs/execCommand/#the-insertunorderedlist-command
bool command_insert_unordered_list_state(DOM::Document const& document)
{
    // True if the selection's list state is "ul", false otherwise.
    return DOM::RustFFI::rust_editing_selections_list_state(&document) == DOM::RustFFI::SelectionsListState::Ul;
}

// https://w3c.github.io/editing/docs/execCommand/#the-redo-command
bool command_redo_action(DOM::Document& document, Utf16View)
{
    // Action: As defined by the UndoManager specification.
    //
    // INTEROP: The UndoManager specification is defunct and never defined this, so we match Chromium: replay the most
    //          recently undone step, restore its ending selection, and fire a non-cancelable input event with inputType
    //          "historyRedo" at the step's editing host.
    return DOM::RustFFI::rust_editing_history_apply(&document, DOM::RustFFI::HistoryAction::Redo);
}

// https://w3c.github.io/editing/docs/execCommand/#the-selectall-command
bool command_select_all_action(DOM::Document& document, Utf16View)
{
    // NOTE: The spec mentions "This is totally broken". So fair warning :^)

    // INTEROP: When the selection is inside an editing host, Chromium selects that host's contents rather than the
    //          whole document (the spec itself notes that this is what should happen). Reuse the Select All user
    //          action, which selects the complete active editing host with rendered caret endpoints.
    if (auto range = active_range(document); range && range->start_container()->is_editable_or_editing_host()) {
        ::Web::Selection::SelectionModifier(*document.get_selection()).select_all();
        return true;
    }

    // 1. Let target be the body element of the context object.
    GC::Ptr<DOM::Node> target = document.body();

    // 2. If target is null, let target be the context object's documentElement.
    if (!target)
        target = document.document_element();

    // 3. If target is null, call getSelection() on the context object, and call removeAllRanges() on the result.
    auto& selection = *document.get_selection();
    if (!target) {
        selection.remove_all_ranges();
    }

    // 4. Otherwise, call getSelection() on the context object, and call selectAllChildren(target) on the result.
    else {
        MUST(selection.select_all_children(*target));
    }

    // 5. Return true.
    return true;
}

// https://w3c.github.io/editing/docs/execCommand/#the-stylewithcss-command
bool command_style_with_css_action(DOM::Document& document, Utf16View value)
{
    // If value is an ASCII case-insensitive match for the string "false", set the CSS styling flag to false.
    // Otherwise, set the CSS styling flag to true.
    document.set_css_styling_flag(!value.equals_ignoring_ascii_case("false"sv));

    // Either way, return true.
    return true;
}

// https://w3c.github.io/editing/docs/execCommand/#the-stylewithcss-command
bool command_style_with_css_state(DOM::Document const& document)
{
    // True if the CSS styling flag is true, otherwise false.
    return document.css_styling_flag();
}

// https://w3c.github.io/editing/docs/execCommand/#the-undo-command
bool command_undo_action(DOM::Document& document, Utf16View)
{
    // Action: As defined by the UndoManager specification.
    //
    // INTEROP: The UndoManager specification is defunct and never defined this, so we match Chromium: unapply the most
    //          recent undo step, restore its starting selection, and fire a non-cancelable input event with inputType
    //          "historyUndo" at the step's editing host.
    return DOM::RustFFI::rust_editing_history_apply(&document, DOM::RustFFI::HistoryAction::Undo);
}

// https://w3c.github.io/editing/docs/execCommand/#the-usecss-command
bool command_use_css_action(DOM::Document& document, Utf16View value)
{
    // If value is an ASCII case-insensitive match for the string "false", set the CSS styling flag to true.
    // Otherwise, set the CSS styling flag to false.
    document.set_css_styling_flag(value.equals_ignoring_ascii_case("false"sv));

    // Either way, return true.
    return true;
}

static auto const& command_definitions()
{
    static auto const& definitions = *new Array {
        // https://w3c.github.io/editing/docs/execCommand/#the-backcolor-command
        CommandDefinition {
            .command = CommandNames::backColor,
            .action = [](DOM::Document& document, Utf16View value) { return DOM::RustFFI::rust_editing_inline_command_action(&document, CommandNames::backColor.raw_identity(), Utf16String::from_utf16(value).raw_identity()); },
            .value = [](DOM::Document const& document) { return Utf16String::adopt_raw(DOM::RustFFI::rust_editing_inline_command_value(&document, CommandNames::backColor.raw_identity())); },
            .relevant_css_property = CSS::PropertyID::BackgroundColor,
            .mapped_value = "formatBackColor"_utf16_fly_string,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-bold-command
        CommandDefinition {
            .command = CommandNames::bold,
            .action = [](DOM::Document& document, Utf16View value) { return DOM::RustFFI::rust_editing_inline_command_action(&document, CommandNames::bold.raw_identity(), Utf16String::from_utf16(value).raw_identity()); },
            .relevant_css_property = CSS::PropertyID::FontWeight,
            .inline_activated_values = { "bold"sv, "600"sv, "700"sv, "800"sv, "900"sv },
            .mapped_value = "formatBold"_utf16_fly_string,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-createlink-command
        CommandDefinition {
            .command = CommandNames::createLink,
            .action = [](DOM::Document& document, Utf16View value) { return DOM::RustFFI::rust_editing_inline_command_action(&document, CommandNames::createLink.raw_identity(), Utf16String::from_utf16(value).raw_identity()); },
            .mapped_value = "insertLink"_utf16_fly_string,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-delete-command
        CommandDefinition {
            .command = CommandNames::delete_,
            .action = command_delete_action,
            .preserves_overrides = true,
            .mapped_value = "deleteContentBackward"_utf16_fly_string,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-defaultparagraphseparator-command
        CommandDefinition {
            .command = CommandNames::defaultParagraphSeparator,
            .action = command_default_paragraph_separator_action,
            .value = command_default_paragraph_separator_value,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-fontname-command
        CommandDefinition {
            .command = CommandNames::fontName,
            .action = [](DOM::Document& document, Utf16View value) { return DOM::RustFFI::rust_editing_inline_command_action(&document, CommandNames::fontName.raw_identity(), Utf16String::from_utf16(value).raw_identity()); },
            .value = [](DOM::Document const& document) { return Utf16String::adopt_raw(DOM::RustFFI::rust_editing_inline_command_value(&document, CommandNames::fontName.raw_identity())); },
            .relevant_css_property = CSS::PropertyID::FontFamily,
            .mapped_value = "formatFontName"_utf16_fly_string,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-fontsize-command
        CommandDefinition {
            .command = CommandNames::fontSize,
            .action = [](DOM::Document& document, Utf16View value) { return DOM::RustFFI::rust_editing_inline_command_action(&document, CommandNames::fontSize.raw_identity(), Utf16String::from_utf16(value).raw_identity()); },
            .value = [](DOM::Document const& document) { return Utf16String::adopt_raw(DOM::RustFFI::rust_editing_inline_command_value(&document, CommandNames::fontSize.raw_identity())); },
            .relevant_css_property = CSS::PropertyID::FontSize,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-forecolor-command
        CommandDefinition {
            .command = CommandNames::foreColor,
            .action = [](DOM::Document& document, Utf16View value) { return DOM::RustFFI::rust_editing_inline_command_action(&document, CommandNames::foreColor.raw_identity(), Utf16String::from_utf16(value).raw_identity()); },
            .value = [](DOM::Document const& document) { return Utf16String::adopt_raw(DOM::RustFFI::rust_editing_inline_command_value(&document, CommandNames::foreColor.raw_identity())); },
            .relevant_css_property = CSS::PropertyID::Color,
            .mapped_value = "formatFontColor"_utf16_fly_string,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-formatblock-command
        CommandDefinition {
            .command = CommandNames::formatBlock,
            .action = command_format_block_action,
            .indeterminate = command_format_block_indeterminate,
            .value = command_format_block_value,
            .preserves_overrides = true,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-forwarddelete-command
        CommandDefinition {
            .command = CommandNames::forwardDelete,
            .action = command_forward_delete_action,
            .preserves_overrides = true,
            .mapped_value = "deleteContentForward"_utf16_fly_string,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-hilitecolor-command
        CommandDefinition {
            .command = CommandNames::hiliteColor,
            .action = [](DOM::Document& document, Utf16View value) { return DOM::RustFFI::rust_editing_inline_command_action(&document, CommandNames::hiliteColor.raw_identity(), Utf16String::from_utf16(value).raw_identity()); },
            .value = [](DOM::Document const& document) { return Utf16String::adopt_raw(DOM::RustFFI::rust_editing_inline_command_value(&document, CommandNames::hiliteColor.raw_identity())); },
            .relevant_css_property = CSS::PropertyID::BackgroundColor,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-indent-command
        CommandDefinition {
            .command = CommandNames::indent,
            .action = [](DOM::Document& document, Utf16View) { return DOM::RustFFI::rust_editing_indent_command_action(&document); },
            .preserves_overrides = true,
            .mapped_value = "formatIndent"_utf16_fly_string,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-inserthorizontalrule-command
        CommandDefinition {
            .command = CommandNames::insertHorizontalRule,
            .action = [](DOM::Document& document, Utf16View) { return DOM::RustFFI::rust_editing_command_action(&document, DOM::RustFFI::EditingCommand::InsertHorizontalRule, Utf16String {}.raw_identity()); },
            .preserves_overrides = true,
            .mapped_value = "insertHorizontalRule"_utf16_fly_string,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-inserthtml-command
        CommandDefinition {
            .command = CommandNames::insertHTML,
            .action = command_insert_html_action,
            .preserves_overrides = true,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-insertimage-command
        CommandDefinition {
            .command = CommandNames::insertImage,
            .action = [](DOM::Document& document, Utf16View value) { return DOM::RustFFI::rust_editing_command_action(&document, DOM::RustFFI::EditingCommand::InsertImage, Utf16String::from_utf16(value).raw_identity()); },
            .preserves_overrides = true,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-insertlinebreak-command
        CommandDefinition {
            .command = CommandNames::insertLineBreak,
            .action = command_insert_linebreak_action,
            .preserves_overrides = true,
            .mapped_value = "insertLineBreak"_utf16_fly_string,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-insertorderedlist-command
        CommandDefinition {
            .command = CommandNames::insertOrderedList,
            .action = command_insert_ordered_list_action,
            .indeterminate = command_insert_ordered_list_indeterminate,
            .state = command_insert_ordered_list_state,
            .preserves_overrides = true,
            .mapped_value = "insertOrderedList"_utf16_fly_string,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-insertparagraph-command
        CommandDefinition {
            .command = CommandNames::insertParagraph,
            .action = command_insert_paragraph_action,
            .preserves_overrides = true,
            .mapped_value = "insertParagraph"_utf16_fly_string,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-inserttext-command
        CommandDefinition {
            .command = CommandNames::insertText,
            .action = command_insert_text_action,
            .mapped_value = "insertText"_utf16_fly_string,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-insertunorderedlist-command
        CommandDefinition {
            .command = CommandNames::insertUnorderedList,
            .action = command_insert_unordered_list_action,
            .indeterminate = command_insert_unordered_list_indeterminate,
            .state = command_insert_unordered_list_state,
            .preserves_overrides = true,
            .mapped_value = "insertUnorderedList"_utf16_fly_string,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-italic-command
        CommandDefinition {
            .command = CommandNames::italic,
            .action = [](DOM::Document& document, Utf16View value) { return DOM::RustFFI::rust_editing_inline_command_action(&document, CommandNames::italic.raw_identity(), Utf16String::from_utf16(value).raw_identity()); },
            .relevant_css_property = CSS::PropertyID::FontStyle,
            .inline_activated_values = { "italic"sv, "oblique"sv },
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-justifycenter-command
        CommandDefinition {
            .command = CommandNames::justifyCenter,
            .action = [](DOM::Document& document, Utf16View) { return DOM::RustFFI::rust_editing_justify_command_action(&document, DOM::RustFFI::JustifyAlignment::Center); },
            .indeterminate = [](DOM::Document const& document) { return DOM::RustFFI::rust_editing_justify_indeterminate(&document, DOM::RustFFI::JustifyAlignment::Center); },
            .state = [](DOM::Document const& document) { return DOM::RustFFI::rust_editing_justify_state(&document, DOM::RustFFI::JustifyAlignment::Center); },
            .value = [](DOM::Document const& document) { return Utf16String::adopt_raw(DOM::RustFFI::rust_editing_justify_value(&document)); },
            .preserves_overrides = true,
            .mapped_value = "formatJustifyCenter"_utf16_fly_string,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-justifyfull-command
        CommandDefinition {
            .command = CommandNames::justifyFull,
            .action = [](DOM::Document& document, Utf16View) { return DOM::RustFFI::rust_editing_justify_command_action(&document, DOM::RustFFI::JustifyAlignment::Justify); },
            .indeterminate = [](DOM::Document const& document) { return DOM::RustFFI::rust_editing_justify_indeterminate(&document, DOM::RustFFI::JustifyAlignment::Justify); },
            .state = [](DOM::Document const& document) { return DOM::RustFFI::rust_editing_justify_state(&document, DOM::RustFFI::JustifyAlignment::Justify); },
            .value = [](DOM::Document const& document) { return Utf16String::adopt_raw(DOM::RustFFI::rust_editing_justify_value(&document)); },
            .preserves_overrides = true,
            .mapped_value = "formatJustifyFull"_utf16_fly_string,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-justifyleft-command
        CommandDefinition {
            .command = CommandNames::justifyLeft,
            .action = [](DOM::Document& document, Utf16View) { return DOM::RustFFI::rust_editing_justify_command_action(&document, DOM::RustFFI::JustifyAlignment::Left); },
            .indeterminate = [](DOM::Document const& document) { return DOM::RustFFI::rust_editing_justify_indeterminate(&document, DOM::RustFFI::JustifyAlignment::Left); },
            .state = [](DOM::Document const& document) { return DOM::RustFFI::rust_editing_justify_state(&document, DOM::RustFFI::JustifyAlignment::Left); },
            .value = [](DOM::Document const& document) { return Utf16String::adopt_raw(DOM::RustFFI::rust_editing_justify_value(&document)); },
            .preserves_overrides = true,
            .mapped_value = "formatJustifyLeft"_utf16_fly_string,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-justifyright-command
        CommandDefinition {
            .command = CommandNames::justifyRight,
            .action = [](DOM::Document& document, Utf16View) { return DOM::RustFFI::rust_editing_justify_command_action(&document, DOM::RustFFI::JustifyAlignment::Right); },
            .indeterminate = [](DOM::Document const& document) { return DOM::RustFFI::rust_editing_justify_indeterminate(&document, DOM::RustFFI::JustifyAlignment::Right); },
            .state = [](DOM::Document const& document) { return DOM::RustFFI::rust_editing_justify_state(&document, DOM::RustFFI::JustifyAlignment::Right); },
            .value = [](DOM::Document const& document) { return Utf16String::adopt_raw(DOM::RustFFI::rust_editing_justify_value(&document)); },
            .preserves_overrides = true,
            .mapped_value = "formatJustifyRight"_utf16_fly_string,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-outdent-command
        CommandDefinition {
            .command = CommandNames::outdent,
            .action = [](DOM::Document& document, Utf16View) { return DOM::RustFFI::rust_editing_outdent_command_action(&document); },
            .preserves_overrides = true,
            .mapped_value = "formatOutdent"_utf16_fly_string,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-redo-command
        CommandDefinition {
            .command = CommandNames::redo,
            .action = command_redo_action,
            .mapped_value = "historyRedo"_utf16_fly_string,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-removeformat-command
        CommandDefinition {
            .command = CommandNames::removeFormat,
            .action = [](DOM::Document& document, Utf16View) { return DOM::RustFFI::rust_editing_command_action(&document, DOM::RustFFI::EditingCommand::RemoveFormat, Utf16String {}.raw_identity()); },
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-selectall-command
        CommandDefinition {
            .command = CommandNames::selectAll,
            .action = command_select_all_action,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-strikethrough-command
        CommandDefinition {
            .command = CommandNames::strikethrough,
            .action = [](DOM::Document& document, Utf16View value) { return DOM::RustFFI::rust_editing_inline_command_action(&document, CommandNames::strikethrough.raw_identity(), Utf16String::from_utf16(value).raw_identity()); },
            .inline_activated_values = { "line-through"sv },
            .mapped_value = "formatStrikeThrough"_utf16_fly_string,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-stylewithcss-command
        CommandDefinition {
            .command = CommandNames::styleWithCSS,
            .action = command_style_with_css_action,
            .state = command_style_with_css_state,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-subscript-command
        CommandDefinition {
            .command = CommandNames::subscript,
            .action = [](DOM::Document& document, Utf16View value) { return DOM::RustFFI::rust_editing_inline_command_action(&document, CommandNames::subscript.raw_identity(), Utf16String::from_utf16(value).raw_identity()); },
            .inline_activated_values = { "subscript"sv },
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-superscript-command
        CommandDefinition {
            .command = CommandNames::superscript,
            .action = [](DOM::Document& document, Utf16View value) { return DOM::RustFFI::rust_editing_inline_command_action(&document, CommandNames::superscript.raw_identity(), Utf16String::from_utf16(value).raw_identity()); },
            .inline_activated_values = { "superscript"sv },
            .mapped_value = "formatSuperscript"_utf16_fly_string,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-underline-command
        CommandDefinition {
            .command = CommandNames::underline,
            .action = [](DOM::Document& document, Utf16View value) { return DOM::RustFFI::rust_editing_inline_command_action(&document, CommandNames::underline.raw_identity(), Utf16String::from_utf16(value).raw_identity()); },
            .inline_activated_values = { "underline"sv },
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-undo-command
        CommandDefinition {
            .command = CommandNames::undo,
            .action = command_undo_action,
            .mapped_value = "historyUndo"_utf16_fly_string,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-unlink-command
        CommandDefinition {
            .command = CommandNames::unlink,
            .action = [](DOM::Document& document, Utf16View value) { return DOM::RustFFI::rust_editing_inline_command_action(&document, CommandNames::unlink.raw_identity(), Utf16String::from_utf16(value).raw_identity()); },
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-usecss-command
        CommandDefinition {
            .command = CommandNames::useCSS,
            .action = command_use_css_action,
        },
    };
    return definitions;
}

Optional<CommandDefinition const&> find_command_definition(Utf16FlyString const& command)
{
    static auto const& definitions_by_command = *[] {
        auto* definitions_by_command = new HashMap<Utf16FlyString, CommandDefinition const*, AK::ASCIICaseInsensitiveUtf16FlyStringTraits>;
        for (auto& definition : command_definitions())
            definitions_by_command->set(definition.command, &definition);
        return definitions_by_command;
    }();

    if (auto definition = definitions_by_command.get(command); definition.has_value())
        return **definition;
    return {};
}

}
