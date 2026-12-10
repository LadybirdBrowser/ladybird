/*
 * Copyright (c) 2024-2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <LibGC/RootVector.h>
#include <LibUnicode/CharacterTypes.h>
#include <LibUnicode/Segmenter.h>
#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/PropertyID.h>
#include <LibWeb/CSS/StyleValues/StyleValue.h>
#include <LibWeb/DOM/Comment.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentFragment.h>
#include <LibWeb/DOM/ElementFactory.h>
#include <LibWeb/DOM/Range.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/Editing/CommandNames.h>
#include <LibWeb/Editing/Commands.h>
#include <LibWeb/Editing/EditingHistory.h>
#include <LibWeb/Editing/Internal/Algorithms.h>
#include <LibWeb/Editing/ReplaceSelection.h>
#include <LibWeb/Editing/VisiblePosition.h>
#include <LibWeb/HTML/HTMLAnchorElement.h>
#include <LibWeb/HTML/HTMLBRElement.h>
#include <LibWeb/HTML/HTMLHRElement.h>
#include <LibWeb/HTML/HTMLImageElement.h>
#include <LibWeb/HTML/HTMLLIElement.h>
#include <LibWeb/HTML/HTMLSelectElement.h>
#include <LibWeb/HTML/HTMLTableElement.h>
#include <LibWeb/HTML/Numbers.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/Selection/SelectionModifier.h>

namespace Web::Editing {

static bool is_current_color(Utf16View value)
{
    auto color = parse_css_value(CSS::Parser::ParsingParams {}, value, CSS::PropertyID::Color);
    return color && color->to_keyword() == CSS::Keyword::Currentcolor;
}

// https://w3c.github.io/editing/docs/execCommand/#the-backcolor-command
bool command_back_color_action(DOM::Document& document, Utf16View value)
{
    // 1. If value is not a valid CSS color, prepend "#" to it.
    Utf16View resulting_value = value;
    Optional<Utf16String> prefixed_resulting_value;
    if (!parse_a_css_color(resulting_value).has_value()) {
        prefixed_resulting_value = Utf16String::formatted("#{}", resulting_value);
        resulting_value = prefixed_resulting_value->utf16_view();
    }

    // 2. If value is still not a valid CSS color, or if it is currentColor, return false.
    // AD-HOC: No browser does this. They always return true.
    if (!parse_a_css_color(resulting_value).has_value() || is_current_color(resulting_value))
        return true;

    // 3. Set the selection's value to value.
    DOM::RustFFI::rust_editing_set_the_selections_value(&document, CommandNames::backColor.raw_identity(), Utf16String::from_utf16(resulting_value).raw_identity());

    // 4. Return true.
    return true;
}

// https://w3c.github.io/editing/docs/execCommand/#the-backcolor-command
static bool command_back_color_indeterminate(DOM::Document const& document)
{
    return DOM::RustFFI::rust_editing_standard_inline_indeterminate(active_range(document).ptr(), CommandNames::backColor.raw_identity());
}

// https://w3c.github.io/editing/docs/execCommand/#the-backcolor-command
static Utf16String command_back_color_value(DOM::Document const& document)
{
    return Utf16String::adopt_raw(DOM::RustFFI::rust_editing_standard_inline_value(active_range(document).ptr(), CommandNames::backColor.raw_identity()));
}

// https://w3c.github.io/editing/docs/execCommand/#the-bold-command
bool command_bold_action(DOM::Document& document, Utf16View)
{
    // If queryCommandState("bold") returns true, set the selection's value to "normal".
    if (MUST(document.query_command_state(CommandNames::bold))) {
        DOM::RustFFI::rust_editing_set_the_selections_value(&document, CommandNames::bold.raw_identity(), Utf16String::from_utf16(u"normal"sv).raw_identity());
    }

    // Otherwise set the selection's value to "bold".
    else {
        DOM::RustFFI::rust_editing_set_the_selections_value(&document, CommandNames::bold.raw_identity(), Utf16String::from_utf16(u"bold"sv).raw_identity());
    }

    // Either way, return true.
    return true;
}

// https://w3c.github.io/editing/docs/execCommand/#the-createlink-command
bool command_create_link_action(DOM::Document& document, Utf16View value)
{
    // 1. If value is the empty string, return false.
    if (value.is_empty())
        return false;

    // 2. For each editable a element that has an href attribute and is an ancestor of some node effectively contained
    //    in the active range, set that a element's href attribute to value.
    GC::RootHashTable<DOM::Node*> visited_ancestors;
    auto set_value_for_ancestor_anchors = [&](GC::Ref<DOM::Node> node) {
        node->for_each_ancestor([&](GC::Ref<DOM::Node> ancestor) {
            if (visited_ancestors.contains(ancestor.ptr()))
                return IterationDecision::Break;
            if (auto* anchor = as_if<HTML::HTMLAnchorElement>(*ancestor); anchor && anchor->is_editable()
                && anchor->has_attribute(HTML::AttributeNames::href))
                anchor->set_attribute_value(HTML::AttributeNames::href, value);
            visited_ancestors.set(ancestor.ptr());
            return IterationDecision::Continue;
        });
    };
    for_each_node_effectively_contained_in_range(active_range(document), DOM::RustFFI::EffectivelyContainedFilter::Any, [&](GC::Ref<DOM::Node> descendant) {
        set_value_for_ancestor_anchors(descendant);
        return TraversalDecision::Continue;
    });

    // 3. Set the selection's value to value.
    DOM::RustFFI::rust_editing_set_the_selections_value(&document, CommandNames::createLink.raw_identity(), Utf16String::from_utf16(value).raw_identity());

    // 4. Return true.
    return true;
}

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

// Returns the Text node that follows text in tree order within block, if only inline elements are between them.
static GC::Ptr<DOM::Text> next_text_in_inline_content(DOM::Text& text, DOM::Node& block)
{
    for (auto* node = text.next_in_pre_order(&block); node; node = node->next_in_pre_order(&block)) {
        if (auto* next_text = as_if<DOM::Text>(*node))
            return next_text;
        if (!is<DOM::Element>(*node) || !DOM::RustFFI::rust_editing_is_inline_node(&*node) || DOM::RustFFI::rust_editing_ignores_content(&*node))
            return {};
    }
    return {};
}

// Returns the Text node that precedes text in tree order within block, if only inline elements are between them.
static GC::Ptr<DOM::Text> previous_text_in_inline_content(DOM::Text& text, DOM::Node& block)
{
    for (auto* node = text.previous_in_pre_order(); node && node != &block; node = node->previous_in_pre_order()) {
        if (auto* previous_text = as_if<DOM::Text>(*node))
            return previous_text;
        // NB: Inclusive ancestors of text precede it in tree order but are not between it and the previous Text node.
        if (node->is_inclusive_ancestor_of(text))
            continue;
        if (!is<DOM::Element>(*node) || !DOM::RustFFI::rust_editing_is_inline_node(&*node) || DOM::RustFFI::rust_editing_ignores_content(&*node))
            return {};
    }
    return {};
}

// INTEROP: When the user deletes a character in text, browsers delete the content between the caret and the adjacent
//          visible caret position, which includes collapsed white-space. They then rebalance the white-space after
//          the deletion only in one Text node, instead of canonicalizing the white-space sequence across nodes. See the
//          INTEROP note at rebalance_whitespace_in_text_node(). This handles the deletions in collapsible white-space
//          that do not leave an element empty. It returns false if it did not handle the deletion.
static bool delete_character_in_text(DOM::Document& document, Selection& selection, DOM::RustFFI::SelectionDirection direction)
{
    auto range = selection.range();
    if (!range || !range->collapsed())
        return false;

    // NB: See the INTEROP note at remove_collapsed_spaces_in_text_node().
    if (auto* text = as_if<DOM::Text>(*range->start_container())) {
        auto offset = DOM::RustFFI::rust_editing_remove_collapsed_spaces_in_text_node(&*text, range->start_offset(), nullptr);
        if (offset != range->start_offset())
            MUST(selection.collapse(*text, offset));
        range = selection.range();
    }

    DOM::RustFFI::CaretLocation caret { range->start_container(), range->start_offset(), selection.focus_affinity() == TextAffinity::Downstream };
    DOM::RustFFI::CaretLocation destination {};
    {
        Layout::ForcedReadScope read { document };
        if (!DOM::RustFFI::rust_selection_move_caret(&document, document.layout_node_arena().host(), read, &caret, DOM::RustFFI::SelectionAlteration::Move, direction, DOM::RustFFI::SelectionGranularity::Character, false, 0, 0, &destination))
            return false;
    }

    DOM::BoundaryPoint start { range->start_container(), range->start_offset() };
    DOM::BoundaryPoint end { *destination.node, static_cast<WebIDL::UnsignedLong>(destination.offset) };
    if (direction == DOM::RustFFI::SelectionDirection::Backward)
        swap(start, end);
    if (DOM::position_of_boundary_point_relative_to_other_boundary_point(start, end) != DOM::RelativeBoundaryPointPosition::Before)
        return false;

    auto* start_text = as_if<DOM::Text>(*start.node);
    auto* end_text = as_if<DOM::Text>(*end.node);
    if (!start_text || !end_text)
        return false;
    GC::Ptr<DOM::Node> block = DOM::RustFFI::rust_editing_block_node_of_node(&*start_text);
    if (!block || block.ptr() != DOM::RustFFI::rust_editing_block_node_of_node(&*end_text))
        return false;

    // NB: Start from the upstream equivalent of the start, the end of the preceding Text node.
    if (start.offset == 0) {
        if (auto previous_text = previous_text_in_inline_content(*start_text, *block)) {
            start_text = previous_text.ptr();
            start = { *start_text, static_cast<WebIDL::UnsignedLong>(start_text->length()) };
        }
    }

    // Collect the Text nodes from start to end, which must only have inline elements between them.
    GC::RootVector<GC::Ref<DOM::Text>> texts;
    texts.append(*start_text);
    while (texts.last().ptr() != end_text) {
        auto next_text = next_text_in_inline_content(*texts.last(), *block);
        if (!next_text)
            return false;
        texts.append(*next_text);
    }

    // NB: Leave deletions in links to the steps below, which handle the link boundaries.
    for (auto text : texts) {
        if (!text->is_editable() || !text->parent() || text->first_ancestor_of_type<HTML::HTMLAnchorElement>()
            || DOM::RustFFI::rust_editing_text_preserves_spaces(&*text))
            return false;
    }

    // Only handle blocks that contain nothing but text and inline elements that are not empty, and that keep some
    // visible text.
    bool block_has_only_inline_content = true;
    bool keeps_visible_text = false;
    block->for_each_in_subtree([&](GC::Ref<DOM::Node> descendant) {
        if (auto* text = as_if<DOM::Text>(*descendant)) {
            if (keeps_visible_text)
                return TraversalDecision::Continue;
            auto data = text->data().utf16_view();
            size_t deleted_start = 0;
            size_t deleted_end = 0;
            if (text == start_text || text == end_text) {
                deleted_start = text == start_text ? start.offset : 0;
                deleted_end = text == end_text ? end.offset : data.length_in_code_units();
            } else if (texts.contains_slow(GC::Ref { *text })) {
                deleted_end = data.length_in_code_units();
            }
            for (size_t offset = 0; offset < data.length_in_code_units() && !keeps_visible_text; ++offset) {
                if (offset >= deleted_start && offset < deleted_end)
                    continue;
                auto code_unit = data.code_unit_at(offset);
                if (code_unit != ' ' && code_unit != '\t' && code_unit != '\n' && code_unit != '\r')
                    keeps_visible_text = true;
            }
            return TraversalDecision::Continue;
        }
        if (!is<DOM::Element>(*descendant) || !DOM::RustFFI::rust_editing_is_inline_node(&*descendant) || DOM::RustFFI::rust_editing_ignores_content(&*descendant)
            || !descendant->has_children()) {
            block_has_only_inline_content = false;
            return TraversalDecision::Break;
        }
        return TraversalDecision::Continue;
    });
    if (!block_has_only_inline_content || !keeps_visible_text)
        return false;

    // Do not handle deletions that leave an element without children.
    for (auto text : texts) {
        auto delete_start = text.ptr() == start_text ? start.offset : 0;
        auto delete_end = text.ptr() == end_text ? end.offset : text->length();
        if (delete_start == 0 && delete_end == text->length() && text->parent()->child_count() == 1)
            return false;
    }

    // NB: See the INTEROP note at remove_collapsed_spaces_in_text_node().
    start.offset = DOM::RustFFI::rust_editing_remove_collapsed_spaces_in_text_node(start_text, start.offset, end_text == start_text ? &end.offset : nullptr);
    end.offset = DOM::RustFFI::rust_editing_remove_collapsed_spaces_in_text_node(end_text, end.offset, end_text == start_text ? &start.offset : nullptr);
    if (end.offset == end_text->length()) {
        if (auto next_text = next_text_in_inline_content(*end_text, *block))
            (void)DOM::RustFFI::rust_editing_remove_collapsed_spaces_in_text_node(next_text.ptr(), 0, nullptr);
    }

    for (auto text : texts) {
        auto delete_start = text.ptr() == start_text ? start.offset : 0;
        auto delete_end = text.ptr() == end_text ? end.offset : text->length();
        if (delete_end > delete_start)
            DOM::RustFFI::rust_editing_replace_data(&*text, delete_start, delete_end - delete_start, Utf16String {}.raw_identity());
        if (text.ptr() != start_text && text->length() == 0)
            DOM::RustFFI::rust_editing_remove_node(&*text);
    }

    // Rebalance the white-space at the downstream equivalent of the deletion point.
    GC::Ref<DOM::Text> rebalanced_text = *start_text;
    size_t rebalanced_offset = start.offset;
    if (start.offset == start_text->length()) {
        for (auto next_text = next_text_in_inline_content(*start_text, *block); next_text; next_text = next_text_in_inline_content(*next_text, *block)) {
            if (next_text->length() == 0)
                continue;
            rebalanced_text = *next_text;
            rebalanced_offset = 0;
            break;
        }
    }
    DOM::RustFFI::rust_editing_rebalance_whitespace_in_text_node(&*rebalanced_text, rebalanced_offset);

    if (start_text->length() == 0 && start_text->parent()) {
        auto parent = GC::Ref { *start_text->parent() };
        auto index = start_text->index();
        DOM::RustFFI::rust_editing_remove_node(&*start_text);
        MUST(selection.collapse(parent, index));
    } else {
        MUST(selection.collapse(*start_text, start.offset));
    }
    return true;
}

// https://w3c.github.io/editing/docs/execCommand/#the-delete-command
bool command_delete_action(DOM::Document& document, Utf16View)
{
    // 1. If the active range is not collapsed, delete the selection and return true.
    auto& selection = *document.get_selection();
    auto& active_range = *selection.range();
    if (!active_range.collapsed()) {
        delete_the_selection(selection);
        return true;
    }

    // NB: See the INTEROP note at delete_character_in_text().
    if (delete_character_in_text(document, selection, DOM::RustFFI::SelectionDirection::Backward))
        return true;

    // 2. Canonicalize whitespace at the active range's start.
    canonicalize_whitespace(active_range.start(), DOM::RustFFI::CanonicalizeWhitespaceMode::FixCollapsedSpace);

    // 3. Let node and offset be the active range's start node and offset.
    GC::Ptr<DOM::Node> node = active_range.start_container();
    int offset = active_range.start_offset();

    // 4. Repeat the following steps:
    GC::Ptr<DOM::Node> offset_minus_one_child;
    while (true) {
        offset_minus_one_child = node->child_at_index(offset - 1);

        // 1. If offset is zero and node's previousSibling is an editable invisible node, remove
        //    node's previousSibling from its parent.
        if (auto* previous_sibling = node->previous_sibling()) {
            if (offset == 0 && previous_sibling->is_editable() && DOM::RustFFI::rust_editing_is_invisible_node(&*previous_sibling)) {
                DOM::RustFFI::rust_editing_remove_node(&*previous_sibling);
                continue;
            }
        }

        // 2. Otherwise, if node has a child with index offset − 1 and that child is an editable
        //    invisible node, remove that child from node, then subtract one from offset.
        if (offset_minus_one_child && offset_minus_one_child->is_editable() && DOM::RustFFI::rust_editing_is_invisible_node(&*offset_minus_one_child)) {
            DOM::RustFFI::rust_editing_remove_node(&*offset_minus_one_child);
            --offset;
            continue;
        }

        // 3. Otherwise, if offset is zero and node is an inline node, or if node is an invisible
        //    node, set offset to the index of node, then set node to its parent.
        if ((offset == 0 && DOM::RustFFI::rust_editing_is_inline_node(&*node)) || DOM::RustFFI::rust_editing_is_invisible_node(&*node)) {
            offset = node->index();
            node = *node->parent();
            continue;
        }

        // 4. Otherwise, if node has a child with index offset − 1 and that child is an editable a,
        //    remove that child from node, preserving its descendants. Then return true.
        if (is<HTML::HTMLAnchorElement>(offset_minus_one_child.ptr()) && offset_minus_one_child->is_editable()) {
            DOM::RustFFI::rust_editing_remove_node_preserving_its_descendants(&*offset_minus_one_child);
            return true;
        }

        // 5. Otherwise, if node has a child with index offset − 1 and that child is not a block
        //    node or a br or an img, set node to that child, then set offset to the length of node.
        if (offset_minus_one_child && !DOM::RustFFI::rust_editing_is_block_node(&*offset_minus_one_child)
            && !is<HTML::HTMLBRElement>(*offset_minus_one_child) && !is<HTML::HTMLImageElement>(*offset_minus_one_child)) {
            node = *offset_minus_one_child;
            offset = node->length();
            continue;
        }

        // 6. Otherwise, break from this loop.
        break;
    }

    // 5. If node is a Text node and offset is not zero, or if node is a block node that has a child
    //    with index offset − 1 and that child is a br or hr or img:
    bool child_is_deletable = false;
    // INTEROP: Images can be deleted inside inline wrappers as well as blocks.
    if (auto* child_node = node->child_at_index(offset - 1)) {
        child_is_deletable = is<HTML::HTMLImageElement>(*child_node)
            || (DOM::RustFFI::rust_editing_is_block_node(&*node) && (is<HTML::HTMLBRElement>(*child_node) || is<HTML::HTMLHRElement>(*child_node)));
    }

    if (auto const* text_node = as_if<DOM::Text>(*node); (text_node && offset != 0) || child_is_deletable) {
        auto start_offset = text_node
            ? text_node->grapheme_segmenter().previous_boundary(offset).value_or(offset - 1)
            : offset - 1;

        // 1. Call collapse(node, offset) on the context object's selection.
        MUST(selection.collapse(node, offset));

        // 2. Call extend(node, offset − 1) on the context object's selection.
        MUST(selection.extend(*node, start_offset));

        // 3. Delete the selection.
        delete_the_selection(selection);

        // INTEROP: Backspacing at an inline boundary preserves the following rendered whitespace, including a
        //          trailing space which becomes non-breaking. Insertion keeps the untouched run as authored.
        auto range = selection.range();
        canonicalize_whitespace(equivalent_point(range->start(), DOM::RustFFI::EquivalentPoint::Last), DOM::RustFFI::CanonicalizeWhitespaceMode::KeepCollapsedSpace);

        // 4. Return true.
        return true;
    }

    // 6. If node is an inline node, return true.
    if (DOM::RustFFI::rust_editing_is_inline_node(&*node))
        return true;

    // 7. If node is an li or dt or dd and is the first child of its parent, and offset is zero:
    auto& node_element = static_cast<DOM::Element&>(*node);
    if (offset == 0 && node->index() == 0
        && node_element.local_name().is_one_of(HTML::TagNames::li, HTML::TagNames::dt, HTML::TagNames::dd)) {
        // 1. Let items be a list of all lis that are ancestors of node.
        GC::RootVector<GC::Ref<DOM::Node>> items;
        node->for_each_ancestor([&items](GC::Ref<DOM::Node> ancestor) {
            if (is<HTML::HTMLLIElement>(*ancestor))
                items.append(ancestor);
            return IterationDecision::Continue;
        });

        // 2. Normalize sublists of each item in items.
        for (auto item : items)
            DOM::RustFFI::rust_editing_normalize_sublists_in_node(&*item);

        // 3. Record the values of the one-node list consisting of node, and let values be the
        //    result.
        auto values = record_the_values_of_nodes({ *node });

        // 4. Split the parent of the one-node list consisting of node.
        GC::Ref<DOM::Node> one_node_list[] { *node };
        DOM::RustFFI::rust_editing_split_the_parent_of_nodes(one_node_list, 1);

        // 5. Restore the values from values.
        restore_the_values_of_nodes(values);

        // 6. If node is a dd or dt, and it is not an allowed child of any of its ancestors in the
        //    same editing host, set the tag name of node to the default single-line container name
        //    and let node be the result.
        if (node_element.local_name().is_one_of(HTML::TagNames::dd, HTML::TagNames::dt)) {
            bool allowed_child_of_any_ancestor = false;
            node->for_each_ancestor([&](GC::Ref<DOM::Node> ancestor) {
                if (DOM::RustFFI::rust_editing_is_in_same_editing_host(&*node, &*ancestor) && DOM::RustFFI::rust_editing_is_allowed_child_of_node(&*node, 0, &*ancestor, 0)) {
                    allowed_child_of_any_ancestor = true;
                    return IterationDecision::Break;
                }
                return IterationDecision::Continue;
            });
            if (!allowed_child_of_any_ancestor)
                node = DOM::RustFFI::rust_editing_set_the_tag_name(&node_element, document.default_single_line_container_name().raw_identity());
        }

        // 7. Fix disallowed ancestors of node.
        DOM::RustFFI::rust_editing_fix_disallowed_ancestors_of_node(node.ptr());

        // 8. Return true.
        return true;
    }

    // 8. Let start node equal node and let start offset equal offset.
    auto start_node = node;
    auto start_offset = offset;

    // 9. Repeat the following steps:
    while (true) {
        // AD-HOC: If start node is not a Node or is a Document, return false. This prevents a crash by dereferencing a
        //         null pointer in step 1 below, and by collapsing the selection into a doctype in step 17. Edits
        //         outside of <body> might be prohibited: https://github.com/w3c/editing/issues/405
        if (!start_node || start_node->is_document())
            return false;

        // 1. If start offset is zero, set start offset to the index of start node and then set
        //    start node to its parent.
        if (start_offset == 0) {
            start_offset = start_node->index();
            start_node = start_node->parent();
            continue;
        }

        // 2. Otherwise, if start node has an editable invisible child with index start offset minus
        //    one, remove it from start node and subtract one from start offset.
        offset_minus_one_child = start_node->child_at_index(start_offset - 1);
        if (offset_minus_one_child && offset_minus_one_child->is_editable() && DOM::RustFFI::rust_editing_is_invisible_node(&*offset_minus_one_child)) {
            DOM::RustFFI::rust_editing_remove_node(&*offset_minus_one_child);
            --start_offset;
            continue;
        }

        // 3. Otherwise, break from this loop.
        break;
    }

    // 10. If offset is zero, and node has an editable inclusive ancestor in the same editing host
    //     that's an indentation element:
    if (offset == 0) {
        bool has_matching_inclusive_ancestor = false;
        node->for_each_inclusive_ancestor([&](GC::Ref<DOM::Node> ancestor) {
            if (ancestor->is_editable() && DOM::RustFFI::rust_editing_is_in_same_editing_host(&*ancestor, &*node)
                && DOM::RustFFI::rust_editing_is_indentation_element(ancestor.ptr())) {
                has_matching_inclusive_ancestor = true;
                return IterationDecision::Break;
            }
            return IterationDecision::Continue;
        });
        if (has_matching_inclusive_ancestor) {
            // 1. Block-extend the range whose start and end are both (node, 0), and let new range be
            //    the result.
            GC::Ref<DOM::Range> new_range = as<DOM::Range>(*DOM::RustFFI::rust_editing_block_extend_a_range(&*DOM::Range::create(*node, 0, *node, 0)));

            // 2. Let node list be a list of nodes, initially empty.
            GC::RootVector<GC::Ref<DOM::Node>> node_list;

            // 3. For each node current node contained in new range, append current node to node list if
            //    the last member of node list (if any) is not an ancestor of current node, and current
            //    node is editable but has no editable descendants.
            new_range->for_each_contained([&node_list](GC::Ref<DOM::Node> current_node) {
                if (!node_list.is_empty() && node_list.last()->is_ancestor_of(current_node))
                    return IterationDecision::Continue;

                if (!current_node->is_editable())
                    return IterationDecision::Continue;

                bool has_editable_descendant = false;
                current_node->for_each_in_subtree([&](DOM::Node const& descendant) {
                    if (descendant.is_editable()) {
                        has_editable_descendant = true;
                        return TraversalDecision::Break;
                    }
                    return TraversalDecision::Continue;
                });
                if (!has_editable_descendant)
                    node_list.append(current_node);

                return IterationDecision::Continue;
            });

            // 4. Outdent each node in node list.
            for (auto current_node : node_list)
                DOM::RustFFI::rust_editing_outdent(current_node.ptr());

            // 5. Return true.
            return true;
        }
    }

    // 11. If the child of start node with index start offset is a table, return true.
    if (is<HTML::HTMLTableElement>(start_node->child_at_index(start_offset)))
        return true;

    // 12. If start node has a child with index start offset − 1, and that child is a table:
    offset_minus_one_child = start_node->child_at_index(start_offset - 1);
    if (is<HTML::HTMLTableElement>(offset_minus_one_child.ptr())) {
        // 1. Call collapse(start node, start offset − 1) on the context object's selection.
        MUST(selection.collapse(start_node, start_offset - 1));

        // 2. Call extend(start node, start offset) on the context object's selection.
        MUST(selection.extend(*start_node, start_offset));

        // 3. Return true.
        return true;
    }

    // 13. If offset is zero; and either the child of start node with index start offset minus one
    //     is an hr, or the child is a br whose previousSibling is either a br or not an inline
    //     node:
    if (offset == 0 && is<DOM::Element>(offset_minus_one_child.ptr())) {
        auto& child_element = as<DOM::Element>(*offset_minus_one_child);
        auto* previous_sibling = child_element.previous_sibling();
        if (is<HTML::HTMLHRElement>(child_element)
            || (is<HTML::HTMLBRElement>(child_element) && previous_sibling && (is<HTML::HTMLBRElement>(*previous_sibling) || !DOM::RustFFI::rust_editing_is_inline_node(&*previous_sibling)))) {
            // 1. Call collapse(start node, start offset − 1) on the context object's selection.
            MUST(selection.collapse(start_node, start_offset - 1));

            // 2. Call extend(start node, start offset) on the context object's selection.
            MUST(selection.extend(*start_node, start_offset));

            // 3. Delete the selection.
            delete_the_selection(selection);

            // 4. Call collapse(node, offset) on the selection.
            MUST(selection.collapse(node, offset));

            // 5. Return true.
            return true;
        }
    }

    // 14. If the child of start node with index start offset is an li or dt or dd, and that child's
    //     firstChild is an inline node, and start offset is not zero:
    // NOTE: step 9 above guarantees start_offset cannot be 0 here.
    auto is_li_dt_or_dd = [](DOM::Element const& node) {
        return node.local_name().is_one_of(HTML::TagNames::li, HTML::TagNames::dt, HTML::TagNames::dd);
    };
    auto* start_offset_child = start_node->child_at_index(start_offset);
    if (is<DOM::Element>(start_offset_child) && is_li_dt_or_dd(static_cast<DOM::Element&>(*start_offset_child))
        && start_offset_child->has_children() && DOM::RustFFI::rust_editing_is_inline_node(&*start_offset_child->first_child())) {
        // 1. Let previous item be the child of start node with index start offset minus one.
        GC::Ref<DOM::Node> previous_item = *start_node->child_at_index(start_offset - 1);

        // 2. If previous item's lastChild is an inline node other than a br, call
        //    createElement("br") on the context object and append the result as the last child of
        //    previous item.
        GC::Ptr<DOM::Node> previous_item_last_child = previous_item->last_child();
        if (previous_item_last_child && DOM::RustFFI::rust_editing_is_inline_node(&*previous_item_last_child) && !is<HTML::HTMLBRElement>(*previous_item_last_child)) {
            auto br_element = MUST(DOM::create_element(previous_item->document(), HTML::TagNames::br, Namespace::HTML));
            DOM::RustFFI::rust_editing_append_node(&*br_element, &*previous_item);
        }

        // 3. If previous item's lastChild is an inline node, call createElement("br") on the
        //    context object and append the result as the last child of previous item.
        if (previous_item_last_child && DOM::RustFFI::rust_editing_is_inline_node(&*previous_item_last_child)) {
            auto br_element = MUST(DOM::create_element(previous_item->document(), HTML::TagNames::br, Namespace::HTML));
            DOM::RustFFI::rust_editing_append_node(&*br_element, &*previous_item);
        }
    }

    // 15. If start node's child with index start offset is an li or dt or dd, and that child's
    //     previousSibling is also an li or dt or dd:
    if (is<DOM::Element>(start_offset_child) && is_li_dt_or_dd(static_cast<DOM::Element&>(*start_offset_child))
        && is<DOM::Element>(start_offset_child->previous_sibling())
        && is_li_dt_or_dd(static_cast<DOM::Element&>(*start_offset_child->previous_sibling()))) {
        // 1. Call cloneRange() on the active range, and let original range be the result.
        auto original_range = active_range.clone_range();

        // 2. Set start node to its child with index start offset − 1.
        start_node = start_node->child_at_index(start_offset - 1);

        // 3. Set start offset to start node's length.
        start_offset = start_node->length();

        // 4. Set node to start node's nextSibling.
        node = start_node->next_sibling();

        // 5. Call collapse(start node, start offset) on the context object's selection.
        MUST(selection.collapse(start_node, start_offset));

        // 6. Call extend(node, 0) on the context object's selection.
        MUST(selection.extend(*node, 0));

        // 7. Delete the selection.
        delete_the_selection(selection);

        // 8. Call removeAllRanges() on the context object's selection.
        selection.remove_all_ranges();

        // 9. Call addRange(original range) on the context object's selection.
        selection.add_range(original_range);

        // 10. Return true.
        return true;
    }

    // 16. While start node has a child with index start offset minus one:
    while (start_node->child_at_index(start_offset - 1) != nullptr) {
        // 1. If start node's child with index start offset minus one is editable and invisible,
        //    remove it from start node, then subtract one from start offset.
        offset_minus_one_child = start_node->child_at_index(start_offset - 1);
        if (offset_minus_one_child->is_editable() && DOM::RustFFI::rust_editing_is_invisible_node(&*offset_minus_one_child)) {
            DOM::RustFFI::rust_editing_remove_node(&*offset_minus_one_child);
            --start_offset;
        }

        // 2. Otherwise, set start node to its child with index start offset minus one, then set
        //    start offset to the length of start node.
        else {
            start_node = *offset_minus_one_child;
            start_offset = start_node->length();
        }
    }

    // 17. Call collapse(start node, start offset) on the context object's selection.
    MUST(selection.collapse(start_node, start_offset));

    // 18. Call extend(node, offset) on the context object's selection.
    MUST(selection.extend(*node, offset));

    // 19. Delete the selection, with direction "backward".
    delete_the_selection(selection, true, true, Selection::Direction::Backwards);

    // 20. Return true.
    return true;
}

// https://w3c.github.io/editing/docs/execCommand/#the-fontname-command
bool command_font_name_action(DOM::Document& document, Utf16View value)
{
    // Set the selection's value to value, then return true.
    DOM::RustFFI::rust_editing_set_the_selections_value(&document, CommandNames::fontName.raw_identity(), Utf16String::from_utf16(value).raw_identity());
    return true;
}

// https://w3c.github.io/editing/docs/execCommand/#the-fontname-command
static bool command_font_name_indeterminate(DOM::Document const& document)
{
    return DOM::RustFFI::rust_editing_standard_inline_indeterminate(active_range(document).ptr(), CommandNames::fontName.raw_identity());
}

// https://w3c.github.io/editing/docs/execCommand/#the-fontname-command
static Utf16String command_font_name_value(DOM::Document const& document)
{
    return Utf16String::adopt_raw(DOM::RustFFI::rust_editing_standard_inline_value(active_range(document).ptr(), CommandNames::fontName.raw_identity()));
}

enum class FontSizeMode : u8 {
    Absolute,
    RelativePlus,
    RelativeMinus,
};

// https://w3c.github.io/editing/docs/execCommand/#the-fontsize-command
bool command_font_size_action(DOM::Document& document, Utf16View value)
{
    // 1. Strip leading and trailing whitespace from value.
    auto resulting_value = value.trim_ascii_whitespace();

    // 2. If value is not a valid floating point number, and would not be a valid floating point number if a single
    //    leading "+" character were stripped, return false.
    if (!HTML::is_valid_floating_point_number(resulting_value)) {
        if (!resulting_value.starts_with('+')
            || !HTML::is_valid_floating_point_number(resulting_value.substring_view(1)))
            return false;
    }

    // 3. If the first character of value is "+", delete the character and let mode be "relative-plus".
    auto mode = FontSizeMode::Absolute;
    if (resulting_value.starts_with('+')) {
        resulting_value = resulting_value.substring_view(1);
        mode = FontSizeMode::RelativePlus;
    }

    // 4. Otherwise, if the first character of value is "-", delete the character and let mode be "relative-minus".
    else if (resulting_value.starts_with('-')) {
        resulting_value = resulting_value.substring_view(1);
        mode = FontSizeMode::RelativeMinus;
    }

    // 5. Otherwise, let mode be "absolute".
    // NOTE: This is the default set in step 3.

    // 6. Apply the rules for parsing non-negative integers to value, and let number be the result.
    i64 number = HTML::parse_non_negative_integer(resulting_value).release_value();

    // 7. If mode is "relative-plus", add three to number.
    if (mode == FontSizeMode::RelativePlus)
        number += 3;

    // 8. If mode is "relative-minus", negate number, then add three to it.
    if (mode == FontSizeMode::RelativeMinus)
        number = -number + 3;

    // 9. If number is less than one, let number equal 1.
    number = AK::max(number, 1);

    // 10. If number is greater than seven, let number equal 7.
    number = AK::min(number, 7);

    // 11. Set value to the string here corresponding to number:
    // 1: x-small
    // 2: small
    // 3: medium
    // 4: large
    // 5: x-large
    // 6: xx-large
    // 7: xxx-large
    auto const& font_sizes = named_font_sizes();
    resulting_value = font_sizes[number - 1];

    // 12. Set the selection's value to value.
    DOM::RustFFI::rust_editing_set_the_selections_value(&document, CommandNames::fontSize.raw_identity(), Utf16String::from_utf16(resulting_value).raw_identity());

    // 13. Return true.
    return true;
}

// https://w3c.github.io/editing/docs/execCommand/#the-fontsize-command
Utf16String command_font_size_value(DOM::Document const& document)
{
    // 1. If the active range is null, return the empty string.
    auto range = active_range(document);
    if (!range)
        return {};

    // 2. Let pixel size be the effective command value of the first formattable node that is effectively contained in
    //    the active range, or if there is no such node, the effective command value of the active range's start node,
    //    in either case interpreted as a number of pixels.
    GC::Ptr<DOM::Node> first_formattable_node = DOM::RustFFI::rust_editing_next_node_effectively_contained(range.ptr(), nullptr, nullptr, DOM::RustFFI::EffectivelyContainedFilter::Formattable);
    GC::Ref<DOM::Node> node = first_formattable_node ? *first_formattable_node : *range->start_container();
    auto value = effective_command_value(node, CommandNames::fontSize);

    // 3. Return the legacy font size for pixel size.
    return Utf16String::adopt_raw(DOM::RustFFI::rust_editing_legacy_font_size(value.value_or({}).into_raw(), node.ptr()));
}

// https://w3c.github.io/editing/docs/execCommand/#the-forecolor-command
bool command_fore_color_action(DOM::Document& document, Utf16View value)
{
    // 1. If value is not a valid CSS color, prepend "#" to it.
    Utf16View resulting_value = value;
    Optional<Utf16String> prefixed_resulting_value;
    if (!parse_a_css_color(resulting_value).has_value()) {
        prefixed_resulting_value = Utf16String::formatted("#{}", resulting_value);
        resulting_value = prefixed_resulting_value->utf16_view();
    }

    // 2. If value is still not a valid CSS color, or if it is currentColor, return false.
    // AD-HOC: No browser does this. They always return true.
    if (!parse_a_css_color(resulting_value).has_value() || is_current_color(resulting_value))
        return true;

    // 3. Set the selection's value to value.
    DOM::RustFFI::rust_editing_set_the_selections_value(&document, CommandNames::foreColor.raw_identity(), Utf16String::from_utf16(resulting_value).raw_identity());

    // 4. Return true.
    return true;
}

// https://w3c.github.io/editing/docs/execCommand/#the-forecolor-command
static bool command_fore_color_indeterminate(DOM::Document const& document)
{
    return DOM::RustFFI::rust_editing_standard_inline_indeterminate(active_range(document).ptr(), CommandNames::foreColor.raw_identity());
}

// https://w3c.github.io/editing/docs/execCommand/#the-forecolor-command
static Utf16String command_fore_color_value(DOM::Document const& document)
{
    return Utf16String::adopt_raw(DOM::RustFFI::rust_editing_standard_inline_value(active_range(document).ptr(), CommandNames::foreColor.raw_identity()));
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
    // 1. If the active range is not collapsed, delete the selection and return true.
    auto& selection = *document.get_selection();
    auto& active_range = *selection.range();
    if (!active_range.collapsed()) {
        delete_the_selection(selection);
        return true;
    }

    // NB: See the INTEROP note at delete_character_in_text().
    if (delete_character_in_text(document, selection, DOM::RustFFI::SelectionDirection::Forward))
        return true;

    // 2. Canonicalize whitespace at the active range's start.
    canonicalize_whitespace(active_range.start(), DOM::RustFFI::CanonicalizeWhitespaceMode::FixCollapsedSpace);

    // 3. Let node and offset be the active range's start node and offset.
    auto node = active_range.start().node;
    auto offset = active_range.start().offset;

    // 4. Repeat the following steps:
    while (true) {
        // 1. If offset is the length of node and node's nextSibling is an editable invisible node, remove node's
        //    nextSibling from its parent.
        if (offset == node->length() && node->next_sibling() && node->next_sibling()->is_editable()
            && DOM::RustFFI::rust_editing_is_invisible_node(&*node->next_sibling())) {
            DOM::RustFFI::rust_editing_remove_node(&*node->next_sibling());
            continue;
        }

        // 2. Otherwise, if node has a child with index offset and that child is an editable invisible node, remove that
        //    child from node.
        auto* child_at_offset = node->child_at_index(offset);
        if (child_at_offset && child_at_offset->is_editable() && DOM::RustFFI::rust_editing_is_invisible_node(&*child_at_offset)) {
            DOM::RustFFI::rust_editing_remove_node(&*child_at_offset);
            continue;
        }

        // 3. Otherwise, if offset is the length of node and node is an inline node, or if node is invisible, set offset
        //    to one plus the index of node, then set node to its parent.
        if (node->parent() && ((offset == node->length() && DOM::RustFFI::rust_editing_is_inline_node(&*node)) || DOM::RustFFI::rust_editing_is_invisible_node(&*node))) {
            offset = node->index() + 1;
            node = *node->parent();
            continue;
        }

        // 4. Otherwise, if node has a child with index offset and that child is neither a block node nor a br nor an
        //    img nor a collapsed block prop, set node to that child, then set offset to zero.
        if (child_at_offset && !DOM::RustFFI::rust_editing_is_block_node(&*child_at_offset) && !is<HTML::HTMLBRElement>(*child_at_offset)
            && !is<HTML::HTMLImageElement>(*child_at_offset) && !DOM::RustFFI::rust_editing_is_collapsed_block_prop(&*child_at_offset)) {
            node = *child_at_offset;
            offset = 0;
            continue;
        }

        // 5. Otherwise, break from this loop.
        break;
    }

    // 5. If node is a Text node and offset is not node's length:
    if (auto const* text_node = as_if<DOM::Text>(*node); text_node && offset != node->length()) {
        // 1. Let end offset be offset plus one.
        auto& grapheme_segmenter = text_node->grapheme_segmenter();
        auto end_offset = grapheme_segmenter.next_boundary(offset).value_or(offset + 1);

        // 2. While end offset is not node's length and the end offsetth code unit of node's data has general category M
        //    when interpreted as a Unicode code point, add one to end offset.
        while (end_offset != node->length()
            && Unicode::code_point_has_mark_general_category(text_node->data().code_point_at(end_offset))) {
            end_offset = grapheme_segmenter.next_boundary(end_offset).value_or(end_offset + 1);
        }

        // 3. Call collapse(node, offset) on the context object's selection.
        MUST(selection.collapse(node, offset));

        // 4. Call extend(node, end offset) on the context object's selection.
        MUST(selection.extend(node, end_offset));

        // 5. Delete the selection.
        delete_the_selection(selection);

        // 6. Return true.
        return true;
    }

    // 6. If node is an inline node, return true.
    // INTEROP: An image in an inline wrapper is still deletable from the adjacent caret.
    if (DOM::RustFFI::rust_editing_is_inline_node(&*node) && !is<HTML::HTMLImageElement>(node->child_at_index(offset)))
        return true;

    // 7. If node has a child with index offset and that child is a br or hr or img, but is not a collapsed block prop:
    if (auto child_at_offset = node->child_at_index(offset);
        (is<HTML::HTMLBRElement>(child_at_offset) || is<HTML::HTMLHRElement>(child_at_offset) || is<HTML::HTMLImageElement>(child_at_offset))
        && !DOM::RustFFI::rust_editing_is_collapsed_block_prop(&*child_at_offset)) {
        // 1. Call collapse(node, offset) on the context object's selection.
        MUST(selection.collapse(node, offset));

        // 2. Call extend(node, offset + 1) on the context object's selection.
        MUST(selection.extend(node, offset + 1));

        // 3. Delete the selection.
        delete_the_selection(selection);

        // 4. Return true.
        return true;
    }

    // 8. Let end node equal node and let end offset equal offset.
    auto end_node = node;
    auto end_offset = offset;

    // 9. If end node has a child with index end offset, and that child is a collapsed block prop, add one to end
    //    offset.
    if (auto child_at_offset = end_node->child_at_index(end_offset); child_at_offset && DOM::RustFFI::rust_editing_is_collapsed_block_prop(&*child_at_offset))
        ++end_offset;

    // 10. Repeat the following steps:
    while (true) {
        // 1. If end offset is the length of end node, set end offset to one plus the index of end node and then set end
        //    node to its parent.
        if (end_node->parent() && end_offset == end_node->length()) {
            end_offset = end_node->index() + 1;
            end_node = *end_node->parent();
            continue;
        }

        // 2. Otherwise, if end node has an editable invisible child with index end offset, remove it from end node.
        if (auto child_at_offset = end_node->child_at_index(end_offset); child_at_offset && child_at_offset->is_editable()
            && DOM::RustFFI::rust_editing_is_invisible_node(&*child_at_offset)) {
            DOM::RustFFI::rust_editing_remove_node(&*child_at_offset);
            continue;
        }

        // 3. Otherwise, break from this loop.
        break;
    }

    // 11. If the child of end node with index end offset minus one is a table, return true.
    if (is<HTML::HTMLTableElement>(end_node->child_at_index(end_offset - 1)))
        return true;

    // 12. If the child of end node with index end offset is a table:
    if (is<HTML::HTMLTableElement>(end_node->child_at_index(end_offset))) {
        // 1. Call collapse(end node, end offset) on the context object's selection.
        MUST(selection.collapse(end_node, end_offset));

        // 2. Call extend(end node, end offset + 1) on the context object's selection.
        MUST(selection.extend(end_node, end_offset + 1));

        // 3. Return true.
        return true;
    }

    // 13. If offset is the length of node, and the child of end node with index end offset is an hr or br:
    if (auto child_at_offset = end_node->child_at_index(end_offset); offset == node->length()
        && (is<HTML::HTMLHRElement>(child_at_offset) || is<HTML::HTMLBRElement>(child_at_offset))) {
        // 1. Call collapse(end node, end offset) on the context object's selection.
        MUST(selection.collapse(end_node, end_offset));

        // 2. Call extend(end node, end offset + 1) on the context object's selection.
        MUST(selection.extend(end_node, end_offset + 1));

        // 3. Delete the selection.
        delete_the_selection(selection);

        // 4. Call collapse(node, offset) on the selection.
        MUST(selection.collapse(node, offset));

        // 5. Return true.
        return true;
    }

    // 14. While end node has a child with index end offset:
    while (auto child_at_offset = end_node->child_at_index(end_offset)) {
        // 1. If end node's child with index end offset is editable and invisible, remove it from end node.
        if (child_at_offset->is_editable() && DOM::RustFFI::rust_editing_is_invisible_node(&*child_at_offset)) {
            DOM::RustFFI::rust_editing_remove_node(&*child_at_offset);
        }

        // 2. Otherwise, set end node to its child with index end offset and set end offset to zero.
        else {
            end_node = *child_at_offset;
            end_offset = 0;
        }
    }

    // 15. Call collapse(node, offset) on the context object's selection.
    MUST(selection.collapse(node, offset));

    // 16. Call extend(end node, end offset) on the context object's selection.
    MUST(selection.extend(end_node, end_offset));

    // 17. Delete the selection.
    delete_the_selection(selection);

    // AD-HOC: Return true.
    return true;
}

// https://w3c.github.io/editing/docs/execCommand/#the-indent-command
bool command_indent_action(DOM::Document& document, Utf16View)
{
    // 1. Let items be a list of all lis that are inclusive ancestors of the active range's start and/or end node.
    GC::RootVector<GC::Ref<DOM::Node>> items;
    auto add_all_lis = [&items](GC::Ref<DOM::Node> node) {
        node->for_each_inclusive_ancestor([&items](GC::Ref<DOM::Node> ancestor) {
            if (is<HTML::HTMLLIElement>(*ancestor) && !items.contains_slow(ancestor))
                items.append(ancestor);
            return IterationDecision::Continue;
        });
    };
    auto range = active_range(document);
    add_all_lis(range->start_container());
    add_all_lis(range->end_container());

    // 2. For each item in items, normalize sublists of item.
    for (auto item : items)
        DOM::RustFFI::rust_editing_normalize_sublists_in_node(&*item);

    // 3. Block-extend the active range, and let new range be the result.
    GC::Ref<DOM::Range> new_range = as<DOM::Range>(*DOM::RustFFI::rust_editing_block_extend_a_range(&*active_range(document)));

    // 4. Let node list be a list of nodes, initially empty.
    GC::RootVector<GC::Ref<DOM::Node>> node_list;

    // 5. For each node node contained in new range, if node is editable and is an allowed child of "div" or "ol" and if
    //    the last member of node list (if any) is not an ancestor of node, append node to node list.
    new_range->for_each_contained([&](GC::Ref<DOM::Node> node) {
        if (node->is_editable()
            && (DOM::RustFFI::rust_editing_is_allowed_child_of_node(&*node, 0, nullptr, HTML::TagNames::div.raw_identity()) || DOM::RustFFI::rust_editing_is_allowed_child_of_node(&*node, 0, nullptr, HTML::TagNames::ol.raw_identity()))
            && (node_list.is_empty() || !node_list.last()->is_ancestor_of(node)))
            node_list.append(node);
        return IterationDecision::Continue;
    });

    // 6. If the first visible member of node list is an li whose parent is an ol or ul:
    auto first_visible = node_list.first_matching([](GC::Ref<DOM::Node> node) { return DOM::RustFFI::rust_editing_is_visible_node(&*node); });
    if (first_visible.has_value() && is<HTML::HTMLLIElement>(*first_visible.value()) && first_visible.value()->parent()) {
        GC::Ref<DOM::Node> parent = *first_visible.value()->parent();
        if (is<HTML::HTMLOListElement>(*parent) || is<HTML::HTMLUListElement>(*parent)) {
            // 1. Let sibling be node list's first visible member's previousSibling.
            GC::Ptr<DOM::Node> sibling = first_visible.value()->previous_sibling();

            // 2. While sibling is invisible, set sibling to its previousSibling.
            while (sibling && DOM::RustFFI::rust_editing_is_invisible_node(&*sibling))
                sibling = sibling->previous_sibling();

            // 3. If sibling is an li, normalize sublists of sibling.
            if (sibling && is<HTML::HTMLLIElement>(*sibling))
                DOM::RustFFI::rust_editing_normalize_sublists_in_node(&*sibling);
        }
    }

    // 7. While node list is not empty:
    while (!node_list.is_empty()) {
        // 1. Let sublist be a list of nodes, initially empty.
        GC::RootVector<GC::Ref<DOM::Node>> sublist;

        // 2. Remove the first member of node list and append it to sublist.
        sublist.append(node_list.take_first());

        // 3. While the first member of node list is the nextSibling of the last member of sublist, remove the first
        //    member of node list and append it to sublist.
        while (!node_list.is_empty() && node_list.first().ptr() == sublist.last()->next_sibling())
            sublist.append(node_list.take_first());

        // 4. Indent sublist.
        DOM::RustFFI::rust_editing_indent(sublist.data(), sublist.size());
    }

    // AD-HOC: Return true.
    return true;
}

// https://w3c.github.io/editing/docs/execCommand/#the-inserthorizontalrule-command
bool command_insert_horizontal_rule_action(DOM::Document& document, Utf16View)
{
    // 1. Let start node, start offset, end node, and end offset be the active range's start and end nodes and offsets.
    auto range = active_range(document);
    auto start = range->start();
    auto end = range->end();

    // 2. While start offset is 0 and start node's parent is not null, set start offset to start node's index, then set
    //    start node to its parent.
    while (start.offset == 0 && start.node->parent()) {
        start.offset = start.node->index();
        start.node = *start.node->parent();
    }

    // 3. While end offset is end node's length, and end node's parent is not null, set end offset to one plus end
    //    node's index, then set end node to its parent.
    while (end.offset == end.node->length() && end.node->parent()) {
        end.offset = end.node->index() + 1;
        end.node = *end.node->parent();
    }

    // 4. Call collapse(start node, start offset) on the context object's selection.
    auto& selection = *document.get_selection();
    MUST(selection.collapse(start.node, start.offset));

    // 5. Call extend(end node, end offset) on the context object's selection.
    MUST(selection.extend(end.node, end.offset));

    // 6. Delete the selection, with block merging false.
    delete_the_selection(selection, false);

    // 7. If the active range's start node is neither editable nor an editing host, return true.
    range = active_range(document);
    start = range->start();
    if (!start.node->is_editable_or_editing_host())
        return true;

    // 8. If the active range's start node is a Text node and its start offset is zero, call collapse() on the context
    //    object's selection, with first argument the active range's start node's parent and second argument the active
    //    range's start node's index.
    if (is<DOM::Text>(*start.node) && start.offset == 0)
        MUST(selection.collapse(start.node->parent(), start.node->index()));

    // 9. If the active range's start node is a Text node and its start offset is the length of its start node, call
    //    collapse() on the context object's selection, with first argument the active range's start node's parent, and
    //    the second argument one plus the active range's start node's index.
    range = active_range(document);
    start = range->start();
    if (is<DOM::Text>(*start.node) && start.offset == start.node->length())
        MUST(selection.collapse(start.node->parent(), start.node->index() + 1));

    // 10. Let hr be the result of calling createElement("hr") on the context object.
    auto hr = MUST(DOM::create_element(document, HTML::TagNames::hr, Namespace::HTML));

    // 11. Run insertNode(hr) on the active range.
    DOM::RustFFI::rust_editing_insert_node_into_range(&*active_range(document), &*hr);

    // 12. Fix disallowed ancestors of hr.
    DOM::RustFFI::rust_editing_fix_disallowed_ancestors_of_node(hr.ptr());

    // 13. Run collapse() on the context object's selection, with first argument hr's parent and the second argument
    //     equal to one plus hr's index.
    MUST(selection.collapse(hr->parent(), hr->index() + 1));

    // 14. Return true.
    return true;
}

enum class InsertTextContext {
    Typing,
    TextReplacement,
    OtherReplacement,
};

static bool insert_text(DOM::Document&, Utf16View, InsertTextContext);

// INTEROP: In a plaintext-only editing host, browsers insert the text that HTML renders as instead of its nodes. This
//          returns that text for a parsed fragment. Content that is not rendered by default, such as scripts and the
//          head, is left out. Block-level elements and br elements separate lines, and white-space collapses outside
//          of preformatted elements.
static Utf16String plain_text_of_fragment(DOM::DocumentFragment& fragment)
{
    Utf16StringBuilder builder;
    bool at_line_start = true;
    bool pending_space = false;
    bool pending_line_break = false;

    auto flush_line_break = [&] {
        if (pending_line_break && !builder.is_empty()) {
            builder.append_code_unit(u'\n');
            at_line_start = true;
            pending_space = false;
        }
        pending_line_break = false;
    };

    // NB: This walks the tree with a stack instead of recursion, since script can insert deeply nested HTML.
    struct PendingNode {
        GC::Ref<DOM::Node> node;
        bool preserves_white_space;
        bool is_block_end;

        void visit_edges(GC::Cell::Visitor& visitor) { visitor.visit(node); }
    };
    GC::RootVector<PendingNode> pending_nodes;
    pending_nodes.append({ fragment, false, false });
    while (!pending_nodes.is_empty()) {
        auto [node, preserves_white_space, is_block_end] = pending_nodes.take_last();
        if (is_block_end) {
            pending_line_break = true;
            continue;
        }

        if (auto* text = as_if<DOM::Text>(*node)) {
            for (auto code_unit : text->data().utf16_view()) {
                bool is_white_space = code_unit == ' ' || code_unit == '\t' || code_unit == '\n' || code_unit == '\r' || code_unit == '\f';
                if (!preserves_white_space && is_white_space) {
                    pending_space = !at_line_start;
                    continue;
                }
                flush_line_break();
                if (pending_space) {
                    builder.append_code_unit(u' ');
                    pending_space = false;
                }
                builder.append_code_unit(code_unit);
                at_line_start = code_unit == u'\n';
            }
            continue;
        }

        auto* element = as_if<DOM::Element>(*node);
        if (element) {
            if (element->local_name().is_one_of(HTML::TagNames::head, HTML::TagNames::title, HTML::TagNames::script,
                    HTML::TagNames::style, HTML::TagNames::noscript, HTML::TagNames::noframes, HTML::TagNames::template_,
                    HTML::TagNames::meta, HTML::TagNames::link, HTML::TagNames::base))
                continue;
            if (is<HTML::HTMLBRElement>(*element)) {
                flush_line_break();
                builder.append_code_unit(u'\n');
                at_line_start = true;
                pending_space = false;
                continue;
            }
            preserves_white_space = preserves_white_space
                || element->local_name().is_one_of(HTML::TagNames::pre, HTML::TagNames::listing, HTML::TagNames::xmp,
                    HTML::TagNames::plaintext, HTML::TagNames::textarea);
        }

        bool is_block = element && DOM::RustFFI::rust_editing_local_name_is(element->local_name().raw_identity(), DOM::RustFFI::LocalNameQuestion::IsProhibitedParagraphChildName);
        if (is_block) {
            pending_line_break = true;
            pending_nodes.append({ node, preserves_white_space, true });
        }
        for (auto* child = node->last_child(); child; child = child->previous_sibling())
            pending_nodes.append({ *child, preserves_white_space, false });
    }
    return builder.to_string();
}

// https://w3c.github.io/editing/docs/execCommand/#the-inserthtml-command
static bool insert_html(DOM::Document& document, Variant<Utf16View, GC::Ref<DOM::DocumentFragment>> value)
{
    // 1. Set value to the result of invoking get trusted types compliant string with TrustedHTML, this's relevant
    //    global object, value, "Document execCommand", and "script".
    // NB: Document::exec_command() does this for a script's value; see the AD-HOC note there. So, the fragments below
    //     are parsed without the injection-sink check createContextualFragment() makes.

    // 2. Delete the selection.
    auto& selection = *document.get_selection();
    delete_the_selection(selection);

    // 3. If the active range's start node is neither editable nor an editing host, return true.
    auto range = active_range(document);
    if (!range->start_container()->is_editable_or_editing_host())
        return true;

    // 4. Let frag be the result of calling createContextualFragment(value) on the active range.
    // NB: A user paste passes the fragment its sanitizer inspected, which is inserted as is.
    auto create_fragment = [&](DOM::Range& range) -> GC::Ptr<DOM::DocumentFragment> {
        return value.visit(
            [&](Utf16View html) -> GC::Ptr<DOM::DocumentFragment> {
                ProxyMutationScope mutation_scope { *range.start_container() };
                auto result = range.create_contextual_fragment(html.to_utf8_but_should_be_ported_to_utf16());
                if (result.is_exception())
                    return nullptr;
                return result.release_value();
            },
            [](GC::Ref<DOM::DocumentFragment> fragment) -> GC::Ptr<DOM::DocumentFragment> { return fragment; });
    };

    // NB: See the INTEROP note at plain_text_of_fragment(). Insert the lines as text, separated by line breaks.
    if (auto editing_host = range->start_container()->editing_host(); is<HTML::HTMLElement>(editing_host.ptr())
        && as<HTML::HTMLElement>(*editing_host).content_editable_state() == HTML::ContentEditableState::PlaintextOnly) {
        auto fragment = create_fragment(*range);
        if (!fragment)
            return false;
        auto text = plain_text_of_fragment(*fragment);
        auto lines = text.utf16_view().split_view(u'\n', SplitBehavior::KeepEmpty);
        for (size_t i = 0; i < lines.size(); ++i) {
            if (i > 0)
                command_insert_linebreak_action(document, {});
            if (!lines[i].is_empty())
                insert_text(document, lines[i], InsertTextContext::Typing);
        }
        return true;
    }

    // INTEROP: Blink and WebKit route both inline and block rich paste through their selection-replacement command.
    //          Keeping fragment parsing, inserted-range tracking, and completion in that command prevents the two
    //          structural cases from acquiring different whitespace and caret behavior.
    // INTEROP: Chromium preserves a collapsible space immediately before pasted inline content by converting it to a
    //          non-breaking space, just as it does when inserting text at the same boundary.
    canonicalize_whitespace(range->start(), DOM::RustFFI::CanonicalizeWhitespaceMode::FixCollapsedSpace);
    range = active_range(document);
    auto fragment = create_fragment(*range);
    if (!fragment)
        return false;
    replace_selection_with_fragment(document, *fragment);
    return true;
}

bool command_insert_html_action(DOM::Document& document, Utf16View value)
{
    return insert_html(document, value);
}

bool insert_pasted_fragment(DOM::Document& document, DOM::DocumentFragment& fragment)
{
    return insert_html(document, GC::Ref { fragment });
}

// https://w3c.github.io/editing/docs/execCommand/#the-insertimage-command
bool command_insert_image_action(DOM::Document& document, Utf16View value)
{
    // 1. If value is the empty string, return false.
    if (value.is_empty())
        return false;

    // 2. Delete the selection, with strip wrappers false.
    // AD-HOC: Delete the selection, with strip wrappers *true*. Gecko/WebKit/Blink all remove inline elements that the
    //         deletion leaves empty around the insertion point — instead of keeping them as wrappers. WPT expectations
    //         follow the Gecko/WebKit/Blink behavior. The spec hasn't yet been updated to match.
    //         https://github.com/web-platform-tests/wpt/commit/38a8c54e7095713f7c290318480c68bb6f2322ef
    //         https://github.com/w3c/editing/issues/543
    auto& selection = *document.get_selection();
    delete_the_selection(selection, true, true);

    // 3. Let range be the active range.
    auto range = active_range(document);

    // 4. If the active range's start node is neither editable nor an editing host, return true.
    if (!range->start_container()->is_editable_or_editing_host())
        return true;

    // 5. If range's start node is a block node whose sole child is a br, and its start offset is 0, remove its start
    //    node's child from it.
    auto start_node = range->start_container();
    if (DOM::RustFFI::rust_editing_is_block_node(&*start_node) && start_node->child_count() == 1 && is<HTML::HTMLBRElement>(*start_node->first_child())
        && range->start_offset() == 0)
        DOM::RustFFI::rust_editing_remove_node(&*start_node->first_child());

    // 6. Let img be the result of calling createElement("img") on the context object.
    auto img = MUST(DOM::create_element(document, HTML::TagNames::img, Namespace::HTML));

    // 7. Run setAttribute("src", value) on img.
    DOM::RustFFI::rust_editing_set_attribute_value(&*img, HTML::AttributeNames::src.raw_identity(), Utf16String::from_utf16(value).raw_identity());

    // AD-HOC: Gecko/WebKit/Blink all split ancestor inline elements around the insertion point, instead of inserting
    //         the image into them as the spec's step 8 specifies. WPT expectations follow the Gecko/WebKit/Blink
    //         behavior. The spec hasn't yet been updated to match.
    //         https://github.com/web-platform-tests/wpt/commit/38a8c54e7095713f7c290318480c68bb6f2322ef
    //         https://github.com/w3c/editing/issues/543
    GC::Ptr<DOM::Node> topmost_inline_element;
    for (GC::Ptr<DOM::Node> candidate = range->start_container(); candidate; candidate = candidate->parent()) {
        if (candidate->is_editing_host() || DOM::RustFFI::rust_editing_is_block_node(&*candidate))
            break;
        if (is<DOM::Element>(*candidate))
            topmost_inline_element = candidate;
    }
    if (topmost_inline_element) {
        GC::Ref<DOM::Node> current = range->start_container();
        size_t offset = range->start_offset();
        while (true) {
            GC::Ref<DOM::Node> parent = *current->parent();
            size_t gap_offset = 0;
            if (auto* text = as_if<DOM::Text>(*current)) {
                if (offset > 0 && offset < text->length())
                    DOM::RustFFI::rust_editing_split_text(&*text, offset);
                gap_offset = current->index() + (offset > 0 ? 1 : 0);
            } else if (!is<DOM::Element>(*current)) {
                // Nodes that can't be split and can't contain children to redistribute — such as comments — are kept
                // intact, and the gap is placed before them.
                gap_offset = current->index();
            } else if (offset > 0 && offset < current->child_count()) {
                auto left_part = GC::Ref<DOM::Node> { *DOM::RustFFI::rust_editing_clone_node(&*current) };
                DOM::RustFFI::rust_editing_insert_node_before(&*left_part, &*parent, current.ptr());
                for (size_t i = 0; i < offset; ++i)
                    DOM::RustFFI::rust_editing_move_node_preserving_ranges(&*current->first_child(), &*left_part, i);
                gap_offset = current->index();
            } else {
                gap_offset = current->index() + (offset > 0 ? 1 : 0);
            }
            if (current == topmost_inline_element) {
                DOM::RustFFI::rust_editing_insert_node_before(&*img, &*parent, (parent->child_at_index(gap_offset)));
                break;
            }
            current = parent;
            offset = gap_offset;
        }
    } else {
        // 8. Run insertNode(img) on range.
        DOM::RustFFI::rust_editing_insert_node_into_range(&*range, &*img);
    }

    // 9. Let selection be the result of calling getSelection() on the context object.
    // NOTE: Already done so in step 2.

    // 10. Run collapse() on selection, with first argument equal to the parent of img and the second argument equal to
    //     one plus the index of img.
    MUST(selection.collapse(img->parent(), img->index() + 1));

    // 11. Return true.
    return true;
}

// https://w3c.github.io/editing/docs/execCommand/#the-insertlinebreak-command
bool command_insert_linebreak_action(DOM::Document& document, Utf16View)
{
    // 1. Delete the selection, with strip wrappers false.
    auto& selection = *document.get_selection();
    delete_the_selection(selection, true, false);

    // 2. If the active range's start node is neither editable nor an editing host, return true.
    // NB: We keep a reference to the range here to preserve the original boundary points even after collapse operations
    //     in steps 5 and 6. This is intentional behavior that affects where the <br> is inserted in step 8.
    auto& range = *selection.range();
    auto start_node = range.start_container();
    auto start_offset = range.start_offset();
    if (!start_node->is_editable_or_editing_host())
        return true;

    // 3. If the active range's start node is an Element, and "br" is not an allowed child of it, return true.
    if (is<DOM::Element>(*start_node) && !DOM::RustFFI::rust_editing_is_allowed_child_of_node(nullptr, HTML::TagNames::br.raw_identity(), &*start_node, 0))
        return true;

    // 4. If the active range's start node is not an Element, and "br" is not an allowed child of the active range's
    //    start node's parent, return true.
    if (!is<DOM::Element>(*start_node) && start_node->parent() && !DOM::RustFFI::rust_editing_is_allowed_child_of_node(nullptr, HTML::TagNames::br.raw_identity(), &*start_node->parent(), 0))
        return true;

    // 5. If the active range's start node is a Text node and its start offset is zero, call collapse() on the context
    //    object's selection, with first argument equal to the active range's start node's parent and second argument
    //    equal to the active range's start node's index.
    if (is<DOM::Text>(*start_node) && start_offset == 0)
        MUST(selection.collapse(start_node->parent(), start_node->index()));

    // 6. If the active range's start node is a Text node and its start offset is the length of its start node, call
    //    collapse() on the context object's selection, with first argument equal to the active range's start node's
    //    parent and second argument equal to one plus the active range's start node's index.
    if (is<DOM::Text>(*start_node) && start_offset == start_node->length())
        MUST(selection.collapse(start_node->parent(), start_node->index() + 1));

    // AD-HOC: In preformatted white-space contexts, use newlines instead of <br> for line breaks. This matches
    //         Chrome behavior and WPT expectations. The white-space: pre, pre-wrap, pre-line, and break-spaces styles
    //         all preserve newlines, so inserting a literal newline character is more appropriate than a <br> element.
    //         However, padding line breaks (needed for empty last lines) should still be <br> because they won't
    //         appear in .textContent, making the content easier to work with programmatically.
    // INTEROP: Browsers do insert a <br> if the white-space style comes from the default style of an element such as
    //          pre.
    auto resolved_white_space_collapse = resolved_keyword(*start_node, CSS::PropertyID::WhiteSpaceCollapse);
    if (resolved_white_space_collapse.has_value() && first_is_one_of(resolved_white_space_collapse.value(), CSS::Keyword::Preserve, CSS::Keyword::PreserveBreaks, CSS::Keyword::BreakSpaces)
        && !white_space_is_from_default_style(*start_node)) {
        if (auto* text_node = as_if<DOM::Text>(*start_node)) {
            DOM::RustFFI::rust_editing_replace_data(&*text_node, start_offset, 0, "\n"_utf16.raw_identity());
            MUST(selection.collapse(start_node, start_offset + 1));
            if (active_range(document)->start_offset() == text_node->length()) {
                MUST(selection.collapse(start_node->parent(), start_node->index() + 1));
                auto br = MUST(DOM::create_element(document, HTML::TagNames::br, Namespace::HTML));
                DOM::RustFFI::rust_editing_insert_node_into_range(&*active_range(document), &*br);

                // NB: Inserting the br made the selection span it. Collapse it again after the newline.
                MUST(selection.collapse(start_node, text_node->length()));
            }
            return true;
        }
        if (auto editing_host = start_node->editing_host(); is<HTML::HTMLElement>(editing_host.ptr())
            && as<HTML::HTMLElement>(*editing_host).content_editable_state() == HTML::ContentEditableState::PlaintextOnly) {
            auto text = document.create_text_node("\n"_utf16);
            DOM::RustFFI::rust_editing_insert_node_into_range(&*active_range(document), &*text);
            MUST(selection.collapse(text, 1));
            return true;
        }

        // INTEROP: At an element boundary, insert the newline in a new Text node. If nothing follows it in its parent,
        //          also insert a <br> after it, so that the new line is visible.
        if (is<DOM::Element>(*start_node)) {
            auto text = document.create_text_node("\n"_utf16);
            DOM::RustFFI::rust_editing_insert_node_into_range(&range, &*text);
            MUST(selection.collapse(text->parent(), text->index() + 1));
            if (!text->next_sibling()) {
                auto br = MUST(DOM::create_element(document, HTML::TagNames::br, Namespace::HTML));
                DOM::RustFFI::rust_editing_insert_node_into_range(&*active_range(document), &*br);
            }
            MUST(selection.collapse(text, 1));
            return true;
        }
    }

    // 7. Let br be the result of calling createElement("br") on the context object.
    auto br = MUST(DOM::create_element(document, HTML::TagNames::br, Namespace::HTML));

    // 8. Call insertNode(br) on the active range.
    // NB: We use range from step 2 here; see the comment there for why.
    DOM::RustFFI::rust_editing_insert_node_into_range(&range, &*br);

    // 9. Call collapse() on the context object's selection, with br's parent as the first argument and one plus br's
    //    index as the second argument.
    MUST(selection.collapse(br->parent(), br->index() + 1));

    // 10. If br is a collapsed line break, call createElement("br") on the context object and let extra br be the
    //     result, then call insertNode(extra br) on the active range.
    if (DOM::RustFFI::rust_editing_is_collapsed_line_break(&*br)) {
        auto extra_br = MUST(DOM::create_element(document, HTML::TagNames::br, Namespace::HTML));
        DOM::RustFFI::rust_editing_insert_node_into_range(&*active_range(document), &*extra_br);

        // INTEROP: The range insertion leaves the range spanning extra br; Chromium keeps the caret collapsed
        //          between the two line breaks.
        MUST(selection.collapse(extra_br->parent(), extra_br->index()));
    }

    // 11. Return true.
    return true;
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
    // 1. Delete the selection.
    auto& selection = *document.get_selection();
    auto selection_was_collapsed = selection.is_collapsed();
    delete_the_selection(selection);

    // INTEROP: Deleting the selection can set overrides to keep the formatting of the deleted content. Browsers keep
    //          that formatting in the new paragraph, so keep the overrides that add formatting when the caret moves to
    //          it, unless the new paragraph is of another kind, such as a div after a heading.
    auto overrides = record_current_overrides(document);
    auto keeps_overrides = true;
    ScopeGuard restore_overrides = [&] {
        if (keeps_overrides && selection.is_collapsed())
            restore_overrides_that_add_formatting(document, overrides);
    };

    GC::Ref<DOM::Range> active_range = *selection.range();
    GC::Ptr<DOM::Node> node = active_range->start_container();

    // INTEROP: Browsers do not split the structure of a table outside of its cells. If the caret is in it, they
    //          insert the new paragraph before the table, as if the caret were before it.
    {
        GC::Ptr<DOM::Node> element_to_insert_before;
        for (GC::Ptr<DOM::Node> ancestor = node; selection_was_collapsed && ancestor && !ancestor->is_editing_host(); ancestor = ancestor->parent()) {
            auto* element = as_if<HTML::HTMLElement>(*ancestor);
            if (!element)
                continue;
            if (element->local_name().is_one_of(HTML::TagNames::td, HTML::TagNames::th, HTML::TagNames::caption))
                break;
            if (element->local_name().is_one_of(HTML::TagNames::table, HTML::TagNames::tbody, HTML::TagNames::thead,
                    HTML::TagNames::tfoot, HTML::TagNames::tr, HTML::TagNames::colgroup, HTML::TagNames::col))
                element_to_insert_before = element;
        }
        if (element_to_insert_before) {
            if (auto parent = element_to_insert_before->parent(); parent && parent->is_editable_or_editing_host()) {
                MUST(selection.collapse(parent, element_to_insert_before->index()));
                active_range = *selection.range();
                node = parent;
            }
        }
    }

    // 2. If the active range's start node is neither editable nor an editing host, return true.
    if (!node->is_editable_or_editing_host())
        return true;

    // 3. Let node and offset be the active range's start node and offset.
    // NOTE: node is set in step 2
    auto offset = active_range->start_offset();

    // NB: See the INTEROP note at remove_collapsed_spaces_in_text_node(). Browsers remove the spaces that are not
    //     rendered before they split the line.
    if (auto* text = as_if<DOM::Text>(*node))
        offset = static_cast<WebIDL::UnsignedLong>(DOM::RustFFI::rust_editing_remove_collapsed_spaces_in_text_node(&*text, offset, nullptr));

    // 4. If node is a Text node, and offset is neither 0 nor the length of node, call splitText(offset) on node.
    if (is<DOM::Text>(*node) && offset != 0 && offset != node->length())
        DOM::RustFFI::rust_editing_split_text(node.ptr(), offset);

    // 5. If node is a Text node and offset is its length, set offset to one plus the index of node, then set node to
    //    its parent.
    if (is<DOM::Text>(*node) && offset == node->length()) {
        offset = node->index() + 1;
        node = node->parent();
    }

    // 6. If node is a Text or Comment node, set offset to the index of node, then set node to its parent.
    if (is<DOM::Text>(*node) || is<DOM::Comment>(*node)) {
        offset = node->index();
        node = node->parent();
    }

    // 7. Call collapse(node, offset) on the context object's selection.
    MUST(selection.collapse(node, offset));
    active_range = *selection.range();

    // 8. Let container equal node.
    auto container = node;

    // INTEROP: Browsers split a flex or grid item that is not a single-line container, such as a span, instead of the
    //          flex or grid container.
    auto is_flex_or_grid_item = [](DOM::Node& node) {
        if (!is<HTML::HTMLElement>(node) || !node.is_editable() || !node.parent())
            return false;
        auto parent_display = resolved_display(*node.parent());
        return parent_display.has_value() && (parent_display->is_flex_inside() || parent_display->is_grid_inside());
    };

    // 9. While container is not a single-line container, and container's parent is editable and in the same editing
    //    host as node, set container to its parent.
    while (!DOM::RustFFI::rust_editing_is_single_line_container(&*container) && !is_flex_or_grid_item(*container)) {
        auto container_parent = container->parent();
        if (!container_parent->is_editable() || !DOM::RustFFI::rust_editing_is_in_same_editing_host(&*node, &*container_parent))
            break;
        container = container_parent;
    }

    // 10. If container is an editable single-line container in the same editing host as node, and its local name is "p"
    //     or "div":
    if (container->is_editable() && DOM::RustFFI::rust_editing_is_single_line_container(&*container) && DOM::RustFFI::rust_editing_is_in_same_editing_host(&*container, &*node)
        && is<DOM::Element>(*container)
        && as<DOM::Element>(*container).local_name().is_one_of(HTML::TagNames::p, HTML::TagNames::div)) {
        // 1. Let outer container equal container.
        auto outer_container = container;

        // 2. While outer container is not a dd or dt or li, and outer container's parent is editable, set outer
        //    container to its parent.
        auto is_li_dt_or_dd = [](DOM::Node const& node) {
            auto* element = as_if<DOM::Element>(node);
            return element && element->local_name().is_one_of(HTML::TagNames::li, HTML::TagNames::dt, HTML::TagNames::dd);
        };
        while (!is_li_dt_or_dd(*outer_container)) {
            auto outer_container_parent = outer_container->parent();
            if (!outer_container_parent->is_editable())
                break;
            outer_container = outer_container_parent;
        }

        // 3. If outer container is a dd or dt or li, set container to outer container.
        if (is_li_dt_or_dd(*outer_container))
            container = outer_container;
    }

    auto container_is_editable_in_same_editing_host = container->is_editable() && DOM::RustFFI::rust_editing_is_in_same_editing_host(&*container, &*node);
    auto container_display = resolved_display(*container);

    // INTEROP: Browsers treat a single-line container that is inline-level like a span when its parent cannot contain
    //          the default single-line container. They insert a line break in it instead of splitting it.
    if (container_is_editable_in_same_editing_host && DOM::RustFFI::rust_editing_is_single_line_container(&*container)
        && container_display.has_value() && container_display->is_inline_outside() && container->parent()
        && !DOM::RustFFI::rust_editing_is_allowed_child_of_node(nullptr, document.default_single_line_container_name().raw_identity(), &*container->parent(), 0))
        return command_insert_linebreak_action(document, {});

    // INTEROP: Browsers do not create a new paragraph in an editing host that is inline-level, or that cannot contain
    //          the default single-line container, such as a span. They insert a line break instead. But they split a
    //          block-level element that is not a single-line container, such as a span with display: block.
    auto should_split_block_level_container = container_is_editable_in_same_editing_host && is_flex_or_grid_item(*container);
    if (!should_split_block_level_container && (!container_is_editable_in_same_editing_host || !DOM::RustFFI::rust_editing_is_single_line_container(&*container))) {
        if (auto editing_host = node->editing_host()) {
            auto display = resolved_display(*editing_host);
            if ((display.has_value() && display->is_inline_outside())
                || !DOM::RustFFI::rust_editing_is_allowed_child_of_node(nullptr, document.default_single_line_container_name().raw_identity(), &*editing_host, 0)) {
                should_split_block_level_container = container_is_editable_in_same_editing_host && is<HTML::HTMLElement>(*container)
                    && container_display.has_value() && container_display->is_block_outside();
                if (!should_split_block_level_container)
                    return command_insert_linebreak_action(document, {});
            }
        }
    }

    // 11. If container is not editable or not in the same editing host as node or is not a single-line container:
    if (!should_split_block_level_container && (!container_is_editable_in_same_editing_host || !DOM::RustFFI::rust_editing_is_single_line_container(&*container))) {
        // 1. Let tag be the default single-line container name.
        auto tag = document.default_single_line_container_name();

        // 2. Block-extend the active range, and let new range be the result.
        GC::Ref<DOM::Range> new_range = as<DOM::Range>(*DOM::RustFFI::rust_editing_block_extend_a_range(&*active_range));

        // 3. Let node list be a list of nodes, initially empty.
        GC::RootVector<GC::Ref<DOM::Node>> node_list;

        // 4. Append to node list the first node in tree order that is contained in new range and is an allowed child of
        //    "p", if any.
        new_range->for_each_contained([&node_list](GC::Ref<DOM::Node> node) {
            if (DOM::RustFFI::rust_editing_is_allowed_child_of_node(&*node, 0, nullptr, HTML::TagNames::p.raw_identity())) {
                node_list.append(node);
                return IterationDecision::Break;
            }
            return IterationDecision::Continue;
        });

        // 5. If node list is empty:
        if (node_list.is_empty()) {
            // 1. If tag is not an allowed child of the active range's start node, return true.
            if (!DOM::RustFFI::rust_editing_is_allowed_child_of_node(nullptr, tag.raw_identity(), &*active_range->start_container(), 0))
                return true;

            // 2. Set container to the result of calling createElement(tag) on the context object.
            container = MUST(DOM::create_element(document, tag, Namespace::HTML));

            // 3. Call insertNode(container) on the active range.
            DOM::RustFFI::rust_editing_insert_node_into_range(&*active_range, &*container);

            // 4. Call createElement("br") on the context object, and append the result as the last child of container.
            DOM::RustFFI::rust_editing_append_node(MUST(DOM::create_element(document, HTML::TagNames::br, Namespace::HTML)).ptr(), &*container);

            // 5. Call collapse(container, 0) on the context object's selection.
            MUST(selection.collapse(container, 0));

            // 6. Return true.
            return true;
        }

        // 6. While the nextSibling of the last member of node list is not null and is an allowed child of "p", append
        //    it to node list.
        auto next_sibling = node_list.last()->next_sibling();
        while (next_sibling && DOM::RustFFI::rust_editing_is_allowed_child_of_node(&*next_sibling, 0, nullptr, HTML::TagNames::p.raw_identity())) {
            node_list.append(*next_sibling);
            next_sibling = next_sibling->next_sibling();
        }

        // 7. Wrap node list, with sibling criteria returning false and new parent instructions returning the result of
        //    calling createElement(tag) on the context object. Set container to the result.
        // AD-HOC: wrap() does not always return something, but the rest of this algorithm expects it to be a valid
        //         node. Therefore, we only change the container if we successfully wrapped the node list.
        GC::Ptr<DOM::Node> new_container = DOM::RustFFI::rust_editing_wrap(node_list.data(), node_list.size(), DOM::RustFFI::WrapSiblingCriteria::None, tag.raw_identity(), true);
        if (new_container)
            container = new_container;
    }

    // 12. If container's local name is "address", "listing", or "pre":
    if (is<DOM::Element>(*container)
        && static_cast<DOM::Element&>(*container)
            .local_name()
            .is_one_of(HTML::TagNames::address, HTML::TagNames::listing, HTML::TagNames::pre)) {
        // 1. Let br be the result of calling createElement("br") on the context object.
        auto br = MUST(DOM::create_element(document, HTML::TagNames::br, Namespace::HTML));

        // 2. Call insertNode(br) on the active range.
        DOM::RustFFI::rust_editing_insert_node_into_range(&*active_range, &*br);

        // 3. Call collapse(node, offset + 1) on the context object's selection.
        MUST(selection.collapse(node, offset + 1));
        active_range = *selection.range();

        // 4. If br is the last descendant of container, let br be the result of calling createElement("br") on the
        //    context object, then call insertNode(br) on the active range.
        GC::Ptr<DOM::Node> last_descendant = container->last_child();
        while (last_descendant->has_children())
            last_descendant = last_descendant->last_child();
        if (br == last_descendant) {
            br = MUST(DOM::create_element(document, HTML::TagNames::br, Namespace::HTML));
            DOM::RustFFI::rust_editing_insert_node_into_range(&*active_range, &*br);
        }

        // 5. Return true.
        return true;
    }

    // 13. If container's local name is "li", "dt", or "dd"; and either it has no children or it has a single child and
    //     that child is a br:
    if (is<DOM::Element>(*container)
        && static_cast<DOM::Element&>(*container).local_name().is_one_of(HTML::TagNames::li, HTML::TagNames::dt, HTML::TagNames::dd)
        && (!container->has_children() || (container->child_count() == 1 && is<HTML::HTMLBRElement>(container->first_child())))) {
        // 1. Split the parent of the one-node list consisting of container.
        GC::Ref<DOM::Node> one_node_list[] { *container };
        DOM::RustFFI::rust_editing_split_the_parent_of_nodes(one_node_list, 1);

        // 2. If container has no children, call createElement("br") on the context object and append the result as the
        //    last child of container.
        if (!container->has_children())
            DOM::RustFFI::rust_editing_append_node(MUST(DOM::create_element(document, HTML::TagNames::br, Namespace::HTML)).ptr(), &*container);

        // 3. If container is a dd or dt, and it is not an allowed child of any of its ancestors in the same editing
        //    host, set the tag name of container to the default single-line container name and let container be the
        //    result.
        if (static_cast<DOM::Element&>(*container).local_name().is_one_of(HTML::TagNames::dd, HTML::TagNames::dt)) {
            bool allowed_child_of_any_ancestor = false;
            container->for_each_ancestor([&](GC::Ref<DOM::Node> ancestor) {
                if (DOM::RustFFI::rust_editing_is_allowed_child_of_node(&*container, 0, &*ancestor, 0)
                    && DOM::RustFFI::rust_editing_is_in_same_editing_host(&*container, &*ancestor)) {
                    allowed_child_of_any_ancestor = true;
                    return IterationDecision::Break;
                }
                return IterationDecision::Continue;
            });
            if (!allowed_child_of_any_ancestor)
                container = DOM::RustFFI::rust_editing_set_the_tag_name(container.ptr(), document.default_single_line_container_name().raw_identity());
        }

        // 4. Fix disallowed ancestors of container.
        DOM::RustFFI::rust_editing_fix_disallowed_ancestors_of_node(container.ptr());

        // 5. Return true.
        return true;
    }

    // 14. Let new line range be a new range whose start is the same as the active range's, and whose end is (container,
    //     length of container).
    auto new_line_range = DOM::Range::create(active_range->start_container(), active_range->start_offset(), *container, container->length());

    // INTEROP: Browsers keep the inline formatting of the caret in a line that the split leaves empty. They give it
    //          clones of the inline ancestors of the caret that change its formatting, with its line break inside
    //          them. They do not do this if the caret is in a link. Collect these ancestors here, before the split
    //          moves the caret.
    GC::RootVector<GC::Ref<DOM::Element>> inline_ancestors_to_clone;
    for (GC::Ptr<DOM::Node> ancestor = active_range->start_container(); ancestor && ancestor != container; ancestor = ancestor->parent()) {
        if (is<HTML::HTMLAnchorElement>(*ancestor)) {
            inline_ancestors_to_clone.clear();
            break;
        }
        auto* element = as_if<HTML::HTMLElement>(*ancestor);
        if (element && DOM::RustFFI::rust_editing_is_inline_node(&*element) && DOM::RustFFI::rust_editing_element_changes_formatting(element))
            inline_ancestors_to_clone.prepend(*element);
    }
    auto append_line_break = [&](DOM::Node& parent, GC::Ptr<DOM::Node> line_break) -> GC::Ref<DOM::Node> {
        GC::Ref<DOM::Node> innermost = parent;
        for (auto ancestor : inline_ancestors_to_clone) {
            auto clone = GC::Ref<DOM::Node> { *DOM::RustFFI::rust_editing_clone_node(&*ancestor) };
            if (auto* clone_element = as_if<DOM::Element>(*clone)) {
                ProxyMutationScope mutation_scope { *clone };
                clone_element->remove_attribute(HTML::AttributeNames::id);
            }
            DOM::RustFFI::rust_editing_append_node(&*clone, &*innermost);
            innermost = clone;
        }
        if (!line_break)
            line_break = MUST(DOM::create_element(document, HTML::TagNames::br, Namespace::HTML));
        DOM::RustFFI::rust_editing_append_node(&*line_break, &*innermost);
        return innermost;
    };

    // 15. While new line range's start offset is zero and its start node is not a prohibited paragraph child, set its
    //     start to (parent of start node, index of start node).
    GC::Ptr<DOM::Node> start_container = new_line_range->start_container();
    // INTEROP: Keep the split boundary inside the paragraph container, so that the caret at the end of e.g. a flex or
    //          grid item does not move the new paragraph outside of it.
    while (start_container != container && start_container->parent() && new_line_range->start_offset() == 0 && !DOM::RustFFI::rust_editing_is_prohibited_paragraph_child(&*start_container)) {
        MUST(new_line_range->set_start(*start_container->parent(), start_container->index()));
        start_container = start_container->parent();
    }

    // 16. While new line range's start offset is the length of its start node and its start node is not a prohibited
    //     paragraph child, set its start to (parent of start node, 1 + index of start node).
    start_container = new_line_range->start_container();
    while (start_container != container && start_container->parent() && new_line_range->start_offset() == start_container->length()
        && !DOM::RustFFI::rust_editing_is_prohibited_paragraph_child(&*start_container)) {
        MUST(new_line_range->set_start(*start_container->parent(), start_container->index() + 1));
        start_container = start_container->parent();
    }

    // 17. Let end of line be true if new line range contains either nothing or a single br, and false otherwise.
    auto end_of_line = new_line_range->collapsed()
        || ((new_line_range->start_container() == new_line_range->end_container() && new_line_range->start_offset() == new_line_range->end_offset() - 1)
            && is<HTML::HTMLBRElement>(new_line_range->start_container()->child_at_index(new_line_range->start_offset())));

    auto& container_element = as<DOM::Element>(*container);
    auto new_container_name = [&] -> Utf16FlyString {
        // 18. If the local name of container is "h1", "h2", "h3", "h4", "h5", or "h6", and end of line is true, let new
        //     container name be the default single-line container name.
        if (end_of_line && DOM::RustFFI::rust_editing_local_name_is(container_element.local_name().raw_identity(), DOM::RustFFI::LocalNameQuestion::IsHeading))
            return document.default_single_line_container_name();

        // 19. Otherwise, if the local name of container is "dt" and end of line is true, let new container name be "dd".
        if (container_element.local_name() == HTML::TagNames::dt && end_of_line)
            return HTML::TagNames::dd;

        // 20. Otherwise, if the local name of container is "dd" and end of line is true, let new container name be "dt".
        if (container_element.local_name() == HTML::TagNames::dd && end_of_line)
            return HTML::TagNames::dt;

        // 21. Otherwise, let new container name be the local name of container.
        return container_element.local_name();
    }();
    if (new_container_name != container_element.local_name())
        keeps_overrides = false;

    // 22. Let new container be the result of calling createElement(new container name) on the context object.
    auto new_container = MUST(DOM::create_element(document, new_container_name, Namespace::HTML));

    // 23. Copy all attributes of container to new container.
    container_element.for_each_attribute([&new_container](Utf16FlyString const& name, Utf16View value) {
        DOM::RustFFI::rust_editing_set_attribute_value(&*new_container, name.raw_identity(), Utf16String::from_utf16(value).raw_identity());
    });

    // 24. If new container has an id attribute, unset it.
    if (new_container->has_attribute(HTML::AttributeNames::id))
        DOM::RustFFI::rust_editing_remove_attribute(&*new_container, HTML::AttributeNames::id.raw_identity());

    // 25. Insert new container into the parent of container immediately after container.
    DOM::RustFFI::rust_editing_insert_node_before(&*new_container, &*container->parent(), container->next_sibling());

    // 26. Let contained nodes be all nodes contained in new line range.
    // 27. Let frag be the result of calling extractContents() on new line range.
    // 28. Unset the id attribute (if any) of each Element descendant of frag that is not in contained nodes.
    // 29. Call appendChild(frag) on new container.
    //
    // AD-HOC: extractContents() would clone the partially contained ancestors on the range's start path and mutate the
    //         tree behind the editing history's back. Instead, split the start boundary in place (which is exactly what
    //         the cloning in extractContents() amounts to here, since the range's end is the end of container) and then
    //         move the nodes after the boundary directly into new container, performing every mutation through a
    //         reversible edit command. The resulting DOM is identical, and this mirrors how WebKit and Blink split
    //         paragraphs. The elements created by the boundary split take the place of the clones from step 27, so
    //         step 28's id-stripping applies to them.
    GC::Ptr<DOM::Node> start_node = new_line_range->start_container();
    auto start_offset = new_line_range->start_offset();

    // AD-HOC: When step 11 wraps only the first node of the line, range gravity can leave the selection start outside
    //         of (just before) container, at one of its ancestors; the spec would then call extractContents() on a
    //         backwards range. INTEROP: Match Chromium for this case instead: the new paragraph becomes an empty block
    //         before the line, and the caret stays at the start of the existing content.
    if (start_node != container && !container->is_inclusive_ancestor_of(*start_node)) {
        DOM::RustFFI::rust_editing_insert_node_before(&*new_container, &*container->parent(), container.ptr());
        DOM::RustFFI::rust_editing_append_node(MUST(DOM::create_element(document, HTML::TagNames::br, Namespace::HTML)).ptr(), &*new_container);
        MUST(selection.collapse(container, 0));
        return true;
    }

    while (start_node != container) {
        auto parent = GC::Ref { *start_node->parent() };
        auto index = start_node->index();
        if (auto* text = as_if<DOM::Text>(*start_node)) {
            // NB: Steps 15 and 16 lifted boundaries at the edges of the start node to its parent, so a remaining Text
            //     node boundary is strictly inside the node.
            DOM::RustFFI::rust_editing_split_text(&*text, start_offset);
        } else {
            auto clone = GC::Ref<DOM::Node> { *DOM::RustFFI::rust_editing_clone_node(&*start_node) };
            // NB: The clone is not in the tree yet, so its final detached state is staging content. The recorded
            //     insertion below carries that complete state as one reversible mutation.
            if (auto* clone_element = as_if<DOM::Element>(*clone)) {
                ProxyMutationScope mutation_scope { *clone };
                clone_element->remove_attribute(HTML::AttributeNames::id);
            }
            DOM::RustFFI::rust_editing_insert_node_before(&*clone, &*parent, start_node->next_sibling());
            GC::RootVector<GC::Ref<DOM::Node>> children_to_move;
            for (auto* child = start_node->child_at_index(start_offset); child; child = child->next_sibling())
                children_to_move.append(*child);
            for (auto child_to_move : children_to_move)
                DOM::RustFFI::rust_editing_append_node(&*child_to_move, &*clone);
        }
        start_offset = index + 1;
        start_node = parent;
    }
    GC::RootVector<GC::Ref<DOM::Node>> nodes_to_move;
    for (auto* child = container->child_at_index(start_offset); child; child = child->next_sibling())
        nodes_to_move.append(*child);
    for (auto node_to_move : nodes_to_move)
        DOM::RustFFI::rust_editing_append_node(&*node_to_move, &*new_container);

    // INTEROP: Splitting an inline-level container does not start a new line. Browsers wrap the new container, and
    //          sometimes also container, in a new div in this case. Do this for both of them.
    if (auto display = resolved_display(*container); display.has_value() && display->is_inline_outside()) {
        for (GC::Ref<DOM::Node> node : { GC::Ref<DOM::Node> { *container }, GC::Ref<DOM::Node> { *new_container } }) {
            auto wrapper = MUST(DOM::create_element(document, HTML::TagNames::div, Namespace::HTML));
            DOM::RustFFI::rust_editing_insert_node_before(&*wrapper, &*node->parent(), node.ptr());
            DOM::RustFFI::rust_editing_append_node(&*node, &*wrapper);
        }
    }

    // INTEROP: Browsers keep the white-space at the edges of the two lines visible. They remove white-space that would
    //          collapse in a line which has nothing else that is visible, and rebalance the white-space at the end of
    //          container and at the start of new container. See the INTEROP note at
    //          rebalance_whitespace_in_text_node().
    for (GC::Ref<DOM::Node> line : { GC::Ref<DOM::Node> { *container }, GC::Ref<DOM::Node> { *new_container } }) {
        if (DOM::RustFFI::rust_editing_has_visible_children(&*line))
            continue;
        GC::RootVector<GC::Ref<DOM::Node>> collapsed_white_space;
        line->for_each_child([&](GC::Ref<DOM::Node> child) {
            if (DOM::RustFFI::rust_editing_is_whitespace_node(&*child) && child->is_editable())
                collapsed_white_space.append(child);
            return IterationDecision::Continue;
        });
        for (auto child : collapsed_white_space)
            DOM::RustFFI::rust_editing_remove_node(&*child);
    }
    GC::Ptr<DOM::Node> last_descendant = container->last_child();
    while (last_descendant && last_descendant->last_child())
        last_descendant = last_descendant->last_child();
    if (auto* text = as_if<DOM::Text>(last_descendant.ptr()))
        DOM::RustFFI::rust_editing_rebalance_whitespace_in_text_node(&*text, text->length());
    GC::Ptr<DOM::Node> first_descendant = new_container->first_child();
    while (first_descendant && first_descendant->first_child())
        first_descendant = first_descendant->first_child();
    if (auto* text = as_if<DOM::Text>(first_descendant.ptr()))
        DOM::RustFFI::rust_editing_rebalance_whitespace_in_text_node(&*text, 0);

    // 30. While container's lastChild is a prohibited paragraph child, set container to its lastChild.
    while (container->last_child() && DOM::RustFFI::rust_editing_is_prohibited_paragraph_child(&*container->last_child()))
        container = container->last_child();

    // 31. While new container's lastChild is a prohibited paragraph child, set new container to its lastChild.
    while (new_container->last_child() && DOM::RustFFI::rust_editing_is_prohibited_paragraph_child(&*new_container->last_child())) {
        // NOTE: DOM::RustFFI::rust_editing_is_prohibited_paragraph_child(&*) ensures that last_child() is an HTML::HTMLElement
        new_container = static_cast<HTML::HTMLElement&>(*new_container->last_child());
    }

    // 32. If container has no visible children, call createElement("br") on the context object, and append the result
    //     as the last child of container.
    // NB: See the INTEROP note at step 14 for the inline ancestors that the br is placed in.
    if (!DOM::RustFFI::rust_editing_has_visible_children(&*container))
        append_line_break(*container, {});

    // 33. If new container has no visible children, call createElement("br") on the context object, and append the
    //     result as the last child of new container.
    // NB: See the INTEROP note at step 14 for the inline ancestors that the br is placed in. If new container only
    //     contains the br that ended the line, that br is moved into them.
    GC::Ref<DOM::Node> caret_container = *new_container;
    auto only_child_is_line_break = !inline_ancestors_to_clone.is_empty() && new_container->child_count() == 1
        && is<HTML::HTMLBRElement>(new_container->first_child());
    if (!DOM::RustFFI::rust_editing_has_visible_children(&*new_container) || (end_of_line && only_child_is_line_break))
        caret_container = append_line_break(*new_container, only_child_is_line_break ? new_container->first_child() : nullptr);

    // 34. Call collapse(new container, 0) on the context object's selection.
    MUST(document.get_selection()->collapse(caret_container, 0));

    // 35. Return true
    return true;
}

// https://w3c.github.io/editing/docs/execCommand/#the-inserttext-command
static bool insert_text(DOM::Document& document, Utf16View value, InsertTextContext context)
{
    auto& selection = *document.get_selection();
    auto range = active_range(document);
    if (auto* select = as_if<HTML::HTMLSelectElement>(*range->start_container()); select && select->is_editable()
        && !select->is_inclusive_ancestor_of(range->end_container())) {
        // AD-HOC: The spec deletes the selection first. But a replacement starting at a select's edge starts
        //         outside the control, and an interior position can't accept text, so reject it before deleting.
        auto offset = range->start_offset();
        if (offset != 0 && offset != select->child_count())
            return true;
        MUST(range->set_start(*select->parent(), select->index() + (offset != 0 ? 1 : 0)));
    }

    // 1. Delete the selection, with strip wrappers false.
    auto replaces_selection = !selection.is_collapsed();
    delete_the_selection(selection, true, false);
    canonicalize_collapsed_selection_for_editing(selection);

    // 2. If the active range's start node is neither editable nor an editing host, return true.
    // NB: A control can itself be removed from an editor, but its content isn't an insertion target.
    range = active_range(document);
    if (!range->start_container()->is_editable_or_editing_host() || !range->start_container()->in_editable_subtree())
        return true;

    // 3. If value's length is greater than one:
    if (value.length_in_code_units() > 1) {
        // 1. For each code unit el in value, take the action for the insertText command, with value equal to el.
        for (size_t i = 0; i < value.length_in_code_units(); ++i) {
            auto code_unit = value.code_unit_at(i);
            insert_text(document, Utf16View { &code_unit, 1 }, context);
        }

        if (replaces_selection) {
            canonicalize_whitespace(active_range(document)->start(), DOM::RustFFI::CanonicalizeWhitespaceMode::AfterSelectionReplacement);
            canonicalize_whitespace(active_range(document)->end(), DOM::RustFFI::CanonicalizeWhitespaceMode::AfterSelectionReplacement);
        }

        // 2. Return true.
        return true;
    }

    // 4. If value is the empty string, return true.
    if (value.is_empty())
        return true;

    // 5. If value is a newline (U+000A), take the action for the insertParagraph command and return true.
    if (value == "\n"sv) {
        take_the_action_for_command(document, CommandNames::insertParagraph, {});
        return true;
    }

    // 6. Let node and offset be the active range's start node and offset.
    auto node = range->start_container();
    auto offset = range->start_offset();

    // AD-HOC: If node is a void element, move the position before it and find the best equivalent
    //         insertion point. For inline void elements, this traverses into previous inline siblings
    //         to find existing text nodes. For block void elements like <hr>, we stay in the parent.
    //         See: https://github.com/w3c/editing/issues/522
    if (auto* element = as_if<DOM::Element>(*node); element && element->is_void_element()) {
        offset = node->index();
        node = *node->parent();
        if (DOM::RustFFI::rust_editing_is_inline_node(&*element)) {
            auto equivalent = equivalent_point({ node, offset }, DOM::RustFFI::EquivalentPoint::First);
            node = equivalent.node;
            offset = equivalent.offset;
        }
    }

    // 7. If node has a child whose index is offset − 1, and that child is a Text node, set node to that child, then set
    //    offset to node's length.
    if (is<DOM::Text>(node->child_at_index(offset - 1))) {
        node = *node->child_at_index(offset - 1);
        offset = node->length();
    }

    // 8. If node has a child whose index is offset, and that child is a Text node, set node to that child, then set
    //    offset to zero.
    if (is<DOM::Text>(node->child_at_index(offset))) {
        node = *node->child_at_index(offset);
        offset = 0;
    }

    // 9. Record current overrides, and let overrides be the result.
    auto overrides = record_current_overrides(document);

    // 10. Call collapse(node, offset) on the context object's selection.
    MUST(selection.collapse(node, offset));

    // 11. Canonicalize whitespace at (node, offset).
    // INTEROP: Inserting a non-space character does not normalize an untouched whitespace run after the caret.
    // NB: See the INTEROP note at rebalance_whitespace_in_text_node(). When typing, browsers only rebalance the
    //     whitespace around the inserted text after inserting it. Keep using the steps below next to links, which
    //     handle the link boundaries.
    auto is_next_to_link = [&] {
        if (is<HTML::HTMLAnchorElement>(*node) || node->first_ancestor_of_type<HTML::HTMLAnchorElement>())
            return true;
        DOM::Node* previous = nullptr;
        DOM::Node* next = nullptr;
        if (is<DOM::Text>(*node)) {
            previous = node->previous_sibling();
            next = node->next_sibling();
        } else {
            previous = offset > 0 ? node->child_at_index(offset - 1) : nullptr;
            next = node->child_at_index(offset);
        }
        return is<HTML::HTMLAnchorElement>(previous) || is<HTML::HTMLAnchorElement>(next);
    };
    auto rebalances_whitespace = !replaces_selection && context == InsertTextContext::Typing && !is_next_to_link();
    auto follows_or_inserts_space = !is<DOM::Text>(*node) || value == " "sv
        || (offset == 0 ? as<DOM::Text>(*node).data().starts_with(' ')
                        : as<DOM::Text>(*node).data().code_unit_at(offset - 1) == u' '
                    || as<DOM::Text>(*node).data().code_unit_at(offset - 1) == u'\u00a0');
    if (!rebalances_whitespace && follows_or_inserts_space)
        canonicalize_whitespace({ node, offset }, DOM::RustFFI::CanonicalizeWhitespaceMode::FixCollapsedSpace);

    // NB: See the INTEROP note at remove_collapsed_spaces_in_text_node(). Browsers remove the collapsed spaces when
    //     typing a space.
    if (auto* text = as_if<DOM::Text>(*node); rebalances_whitespace && text && (value.code_unit_at(0) == ' ' || value.code_unit_at(0) == u'\u00A0'))
        MUST(selection.collapse(*text, DOM::RustFFI::rust_editing_remove_collapsed_spaces_in_text_node(&*text, offset, nullptr)));

    // 12. Let (node, offset) be the active range's start.
    range = *active_range(document);
    node = range->start_container();
    offset = range->start_offset();

    // INTEROP: Blink and WebKit insert outside an inline link at its visible boundaries. Replacing a suffix
    //          selected inside a link keeps that link, while typing after backspacing its suffix does not.
    for (auto* ancestor = node.ptr(); ancestor && ancestor->is_editable(); ancestor = ancestor->parent()) {
        auto* anchor = as_if<HTML::HTMLAnchorElement>(*ancestor);
        if (!anchor || !anchor->has_attribute(HTML::AttributeNames::href) || DOM::RustFFI::rust_editing_is_block_node(&*anchor))
            continue;
        auto position = VisiblePosition::create(document, { node, offset }).deep_equivalent();
        auto first = VisiblePosition::create(document, { *anchor, 0 }).deep_equivalent();
        auto last = VisiblePosition::create(document, { *anchor, static_cast<WebIDL::UnsignedLong>(anchor->length()) }).deep_equivalent();
        auto at_start = position.node == first.node && position.offset == first.offset;
        auto at_end = position.node == last.node && position.offset == last.offset;
        // INTEROP: Stay inside a link when moving outside would cross its trailing line break or a block.
        GC::Ptr<DOM::Node> block = DOM::RustFFI::rust_editing_block_node_of_node(&*node);
        if (block && anchor->is_ancestor_of(*block))
            break;
        auto end = equivalent_point({ node, offset }, DOM::RustFFI::EquivalentPoint::Last);
        if (auto* next = end.node->child_at_index(end.offset); at_end && is<HTML::HTMLBRElement>(next)
            && anchor->is_ancestor_of(*next))
            break;
        if ((at_start && context != InsertTextContext::TextReplacement) || (at_end && context == InsertTextContext::Typing)) {
            node = *anchor->parent();
            offset = anchor->index() + (at_start ? 0 : 1);
            auto inherits_link_style = document.command_value_override(CommandNames::createLink).has_value();
            document.clear_command_value_override(CommandNames::createLink);
            if (inherits_link_style) {
                document.clear_command_state_override(CommandNames::underline);
                document.clear_command_value_override(CommandNames::foreColor);
            }
            overrides.remove_all_matching([&](auto const& override) {
                return override.command == CommandNames::createLink
                    || (inherits_link_style && override.command.is_one_of(CommandNames::underline, CommandNames::foreColor));
            });
            if (auto* text = as_if<DOM::Text>(node->child_at_index(offset))) {
                node = *text;
                offset = 0;
            } else if (offset > 0) {
                if (auto* text = as_if<DOM::Text>(node->child_at_index(offset - 1))) {
                    node = *text;
                    offset = text->length();
                }
            }
            MUST(selection.collapse(node, offset));
        }
        break;
    }

    // 13. If node is a Text node:
    if (is<DOM::Text>(*node)) {
        // 1. Call insertData(offset, value) on node.
        DOM::RustFFI::rust_editing_replace_data(node.ptr(), offset, 0, Utf16String::from_utf16(value).raw_identity());

        // 2. Call collapse(node, offset) on the context object's selection.
        MUST(selection.collapse(node, offset));

        // 3. Call extend(node, offset + 1) on the context object's selection.
        MUST(selection.extend(node, offset + 1));
    }

    // 14. Otherwise:
    else {
        // 1. If node has only one child, which is a collapsed line break, remove its child from it.
        if (node->child_count() == 1 && DOM::RustFFI::rust_editing_is_collapsed_line_break(&*node->first_child()))
            DOM::RustFFI::rust_editing_remove_node(&*node->first_child());

        // 2. Let text be the result of calling createTextNode(value) on the context object.
        auto text = document.create_text_node(Utf16String::from_utf16(value));

        // 3. Call insertNode(text) on the active range.
        DOM::RustFFI::rust_editing_insert_node_into_range(&*active_range(document), &*text);

        // 4. Call collapse(text, 0) on the context object's selection.
        MUST(selection.collapse(text, 0));

        // 5. Call extend(text, 1) on the context object's selection.
        MUST(selection.extend(text, 1));
    }

    // 15. Restore states and values from overrides.
    restore_states_and_values(document, overrides);

    // NB: See the INTEROP note at rebalance_whitespace_in_text_node().
    if (rebalances_whitespace) {
        auto inserted_range = active_range(document);
        if (auto* text = as_if<DOM::Text>(*inserted_range->start_container()); text && inserted_range->end_container().ptr() == text) {
            auto start_offset = inserted_range->start_offset();
            auto end_offset = inserted_range->end_offset();
            DOM::RustFFI::rust_editing_rebalance_whitespace_in_text_node(&*text, end_offset);
            if (auto code_unit = value.code_unit_at(0); code_unit != ' ' && code_unit != u'\u00A0')
                DOM::RustFFI::rust_editing_rebalance_whitespace_in_text_node(&*text, start_offset);
        }
    }

    // 16. Canonicalize whitespace at the active range's start, with fix collapsed space false.
    else if (replaces_selection)
        canonicalize_whitespace(active_range(document)->start(), DOM::RustFFI::CanonicalizeWhitespaceMode::AfterSelectionReplacement);
    else
        canonicalize_whitespace(active_range(document)->start(), DOM::RustFFI::CanonicalizeWhitespaceMode::KeepCollapsedSpace);

    // 17. Canonicalize whitespace at the active range's end, with fix collapsed space false.
    if (replaces_selection)
        canonicalize_whitespace(active_range(document)->end(), DOM::RustFFI::CanonicalizeWhitespaceMode::AfterSelectionReplacement);
    else if (!rebalances_whitespace && value == " "sv)
        canonicalize_whitespace(active_range(document)->end(), DOM::RustFFI::CanonicalizeWhitespaceMode::KeepCollapsedSpace);

    // 18. If value is a space character, autolink the active range's start.
    if (value == " "sv)
        autolink(active_range(document)->start());

    // 19. Call collapseToEnd() on the context object's selection.
    MUST(selection.collapse_to_end());

    // 20. Return true.
    return true;
}

bool command_insert_text_action(DOM::Document& document, Utf16View value)
{
    // INTEROP: Deleting the selection collapses it before a multi-code-unit value is inserted. Every recursive
    //          insertion must retain the original replacement context so the value stays inside the same link.
    auto context = InsertTextContext::Typing;
    if (!document.get_selection()->is_collapsed())
        context = is<DOM::Text>(*active_range(document)->start_container()) ? InsertTextContext::TextReplacement : InsertTextContext::OtherReplacement;
    return insert_text(document, value, context);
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

// https://w3c.github.io/editing/docs/execCommand/#the-italic-command
bool command_italic_action(DOM::Document& document, Utf16View)
{
    // If queryCommandState("italic") returns true, set the selection's value to "normal".
    if (MUST(document.query_command_state(CommandNames::italic))) {
        DOM::RustFFI::rust_editing_set_the_selections_value(&document, CommandNames::italic.raw_identity(), Utf16String::from_utf16(u"normal"sv).raw_identity());
    }

    // Otherwise set the selection's value to "italic".
    else {
        DOM::RustFFI::rust_editing_set_the_selections_value(&document, CommandNames::italic.raw_identity(), Utf16String::from_utf16(u"italic"sv).raw_identity());
    }

    // Either way, return true.
    return true;
}

// https://w3c.github.io/editing/docs/execCommand/#the-justifycenter-command
static bool justify_indeterminate(DOM::Document const& document, DOM::RustFFI::JustifyAlignment alignment)
{
    // NOTE: This definition is taken from the "justifyCenter" spec and was made generic.

    // Return false if the active range is null. Otherwise, block-extend the active range.
    auto range = active_range(document);
    if (!range)
        return false;
    range = as<DOM::Range>(*DOM::RustFFI::rust_editing_block_extend_a_range(&*range));

    // Return true if among visible editable nodes that are contained in the result and have no children, at least one
    // has alignment value "[alignment]" and at least one does not. Otherwise return false.
    GC::RootVector<GC::Ref<DOM::Node>> matching_nodes;
    range->for_each_contained([&matching_nodes](GC::Ref<DOM::Node> node) {
        if (DOM::RustFFI::rust_editing_is_visible_node(&*node) && node->is_editable() && !node->has_children())
            matching_nodes.append(node);
        return IterationDecision::Continue;
    });
    return any_of(matching_nodes, [&](GC::Ref<DOM::Node> node) {
        return DOM::RustFFI::rust_editing_alignment_value_of_node(node.ptr()) == alignment;
    }) && any_of(matching_nodes, [&](GC::Ref<DOM::Node> node) {
        return DOM::RustFFI::rust_editing_alignment_value_of_node(node.ptr()) != alignment;
    });
}

// https://w3c.github.io/editing/docs/execCommand/#the-justifycenter-command
static bool justify_state(DOM::Document const& document, DOM::RustFFI::JustifyAlignment alignment)
{
    // NOTE: This definition is taken from the "justifyCenter" spec and was made generic.

    // Return false if the active range is null. Otherwise, block-extend the active range.
    auto range = active_range(document);
    if (!range)
        return false;
    range = as<DOM::Range>(*DOM::RustFFI::rust_editing_block_extend_a_range(&*range));

    // Return true if there is at least one visible editable node that is contained in the result and has no children,
    // and all such nodes have alignment value "[alignment]". Otherwise return false.
    GC::RootVector<GC::Ref<DOM::Node>> matching_nodes;
    range->for_each_contained([&matching_nodes](GC::Ref<DOM::Node> node) {
        if (DOM::RustFFI::rust_editing_is_visible_node(&*node) && node->is_editable() && !node->has_children())
            matching_nodes.append(node);
        return IterationDecision::Continue;
    });
    return !matching_nodes.is_empty() && all_of(matching_nodes, [&](GC::Ref<DOM::Node> node) {
        return DOM::RustFFI::rust_editing_alignment_value_of_node(node.ptr()) == alignment;
    });
}

// https://w3c.github.io/editing/docs/execCommand/#the-justifycenter-command
static Utf16String justify_value(DOM::Document const& document)
{
    // NOTE: This definition is taken from the "justifyCenter" spec and was made generic.

    // Return the empty string if the active range is null. Otherwise, block-extend the active range,
    auto range = active_range(document);
    if (!range)
        return {};
    range = as<DOM::Range>(*DOM::RustFFI::rust_editing_block_extend_a_range(&*range));

    // and return the alignment value of the first visible editable node that is contained in the result and has no
    // children.
    GC::Ptr<DOM::Node> first_match;
    range->for_each_contained([&first_match](GC::Ref<DOM::Node> node) {
        if (DOM::RustFFI::rust_editing_is_visible_node(&*node) && node->is_editable() && !node->has_children()) {
            first_match = node;
            return IterationDecision::Break;
        }
        return IterationDecision::Continue;
    });
    if (first_match)
        return Utf16String::adopt_raw(DOM::RustFFI::rust_editing_justify_alignment_to_string(DOM::RustFFI::rust_editing_alignment_value_of_node(first_match.ptr())));

    // If there is no such node, return "left".
    return Utf16String::adopt_raw(DOM::RustFFI::rust_editing_justify_alignment_to_string(DOM::RustFFI::JustifyAlignment::Left));
}

// https://w3c.github.io/editing/docs/execCommand/#the-justifycenter-command
bool command_justify_center_action(DOM::Document& document, Utf16View)
{
    // Justify the selection with alignment "center", then return true.
    DOM::RustFFI::rust_editing_justify_the_selection(&document, DOM::RustFFI::JustifyAlignment::Center);
    return true;
}

// https://w3c.github.io/editing/docs/execCommand/#the-justifycenter-command
bool command_justify_center_indeterminate(DOM::Document const& document)
{
    return justify_indeterminate(document, DOM::RustFFI::JustifyAlignment::Center);
}

// https://w3c.github.io/editing/docs/execCommand/#the-justifycenter-command
bool command_justify_center_state(DOM::Document const& document)
{
    return justify_state(document, DOM::RustFFI::JustifyAlignment::Center);
}

// https://w3c.github.io/editing/docs/execCommand/#the-justifycenter-command
Utf16String command_justify_center_value(DOM::Document const& document)
{
    return justify_value(document);
}

// https://w3c.github.io/editing/docs/execCommand/#the-justifyfull-command
bool command_justify_full_action(DOM::Document& document, Utf16View)
{
    // Justify the selection with alignment "justify", then return true.
    DOM::RustFFI::rust_editing_justify_the_selection(&document, DOM::RustFFI::JustifyAlignment::Justify);
    return true;
}

// https://w3c.github.io/editing/docs/execCommand/#the-justifyfull-command
bool command_justify_full_indeterminate(DOM::Document const& document)
{
    return justify_indeterminate(document, DOM::RustFFI::JustifyAlignment::Justify);
}

// https://w3c.github.io/editing/docs/execCommand/#the-justifyfull-command
bool command_justify_full_state(DOM::Document const& document)
{
    return justify_state(document, DOM::RustFFI::JustifyAlignment::Justify);
}

// https://w3c.github.io/editing/docs/execCommand/#the-justifyfull-command
Utf16String command_justify_full_value(DOM::Document const& document)
{
    return justify_value(document);
}

// https://w3c.github.io/editing/docs/execCommand/#the-justifyleft-command
bool command_justify_left_action(DOM::Document& document, Utf16View)
{
    // Justify the selection with alignment "left", then return true.
    DOM::RustFFI::rust_editing_justify_the_selection(&document, DOM::RustFFI::JustifyAlignment::Left);
    return true;
}

// https://w3c.github.io/editing/docs/execCommand/#the-justifyleft-command
bool command_justify_left_indeterminate(DOM::Document const& document)
{
    return justify_indeterminate(document, DOM::RustFFI::JustifyAlignment::Left);
}

// https://w3c.github.io/editing/docs/execCommand/#the-justifyleft-command
bool command_justify_left_state(DOM::Document const& document)
{
    return justify_state(document, DOM::RustFFI::JustifyAlignment::Left);
}

// https://w3c.github.io/editing/docs/execCommand/#the-justifyleft-command
Utf16String command_justify_left_value(DOM::Document const& document)
{
    return justify_value(document);
}

// https://w3c.github.io/editing/docs/execCommand/#the-justifyright-command
bool command_justify_right_action(DOM::Document& document, Utf16View)
{
    // Justify the selection with alignment "right", then return true.
    DOM::RustFFI::rust_editing_justify_the_selection(&document, DOM::RustFFI::JustifyAlignment::Right);
    return true;
}

// https://w3c.github.io/editing/docs/execCommand/#the-justifyright-command
bool command_justify_right_indeterminate(DOM::Document const& document)
{
    return justify_indeterminate(document, DOM::RustFFI::JustifyAlignment::Right);
}

// https://w3c.github.io/editing/docs/execCommand/#the-justifyright-command
bool command_justify_right_state(DOM::Document const& document)
{
    return justify_state(document, DOM::RustFFI::JustifyAlignment::Right);
}

// https://w3c.github.io/editing/docs/execCommand/#the-justifyright-command
Utf16String command_justify_right_value(DOM::Document const& document)
{
    return justify_value(document);
}

// https://w3c.github.io/editing/docs/execCommand/#the-outdent-command
bool command_outdent_action(DOM::Document& document, Utf16View)
{
    // 1. Let items be a list of all lis that are inclusive ancestors of the active range's start and/or end node.
    GC::RootVector<GC::Ref<DOM::Node>> items;
    auto add_all_lis = [&items](GC::Ref<DOM::Node> node) {
        node->for_each_inclusive_ancestor([&items](GC::Ref<DOM::Node> ancestor) {
            if (is<HTML::HTMLLIElement>(*ancestor) && !items.contains_slow(ancestor))
                items.append(ancestor);
            return IterationDecision::Continue;
        });
    };
    auto range = active_range(document);
    add_all_lis(range->start_container());
    add_all_lis(range->end_container());

    // 2. For each item in items, normalize sublists of item.
    for (auto item : items)
        DOM::RustFFI::rust_editing_normalize_sublists_in_node(&*item);

    // 3. Block-extend the active range, and let new range be the result.
    GC::Ref<DOM::Range> new_range = as<DOM::Range>(*DOM::RustFFI::rust_editing_block_extend_a_range(&*active_range(document)));

    // 4. Let node list be a list of nodes, initially empty.
    GC::RootVector<GC::Ref<DOM::Node>> node_list;

    // 5. For each node node contained in new range, append node to node list if the last member of node list (if any)
    //    is not an ancestor of node; node is editable; and either node has no editable descendants, or is an ol or ul,
    //    or is an li whose parent is an ol or ul.
    auto is_ol_or_ul = [](GC::Ptr<DOM::Node> node) {
        return is<HTML::HTMLOListElement>(node.ptr()) || is<HTML::HTMLUListElement>(node.ptr());
    };
    new_range->for_each_contained([&](GC::Ref<DOM::Node> node) {
        bool has_editable_descendants = false;
        node->for_each_in_subtree([&has_editable_descendants](GC::Ref<DOM::Node> descendant) {
            if (descendant->is_editable()) {
                has_editable_descendants = true;
                return TraversalDecision::Break;
            }
            return TraversalDecision::Continue;
        });

        if ((node_list.is_empty() || !node_list.last()->is_ancestor_of(node))
            && node->is_editable()
            && (!has_editable_descendants || is_ol_or_ul(node)
                || (is<HTML::HTMLLIElement>(*node) && is_ol_or_ul(node->parent()))))
            node_list.append(node);

        return IterationDecision::Continue;
    });

    // 6. While node list is not empty:
    while (!node_list.is_empty()) {
        // 1. While the first member of node list is an ol or ul or is not the child of an ol or ul, outdent it and
        //    remove it from node list.
        while (!node_list.is_empty() && (is_ol_or_ul(node_list.first()) || !is_ol_or_ul(node_list.first()->parent())))
            DOM::RustFFI::rust_editing_outdent(node_list.take_first().ptr());

        // 2. If node list is empty, break from these substeps.
        if (node_list.is_empty())
            break;

        // 3. Let sublist be a list of nodes, initially empty.
        GC::RootVector<GC::Ref<DOM::Node>> sublist;

        // 4. Remove the first member of node list and append it to sublist.
        sublist.append(node_list.take_first());

        // 5. While the first member of node list is the nextSibling of the last member of sublist, and the first member
        //    of node list is not an ol or ul, remove the first member of node list and append it to sublist.
        while (!node_list.is_empty() && node_list.first().ptr() == sublist.last()->next_sibling() && !is_ol_or_ul(node_list.first()))
            sublist.append(node_list.take_first());

        // 6. Record the values of sublist, and let values be the result.
        auto values = record_the_values_of_nodes(sublist);

        // 7. Split the parent of sublist.
        DOM::RustFFI::rust_editing_split_the_parent_of_nodes(sublist.data(), sublist.size());

        // 8. Fix disallowed ancestors of each member of sublist.
        for (auto member : sublist)
            DOM::RustFFI::rust_editing_fix_disallowed_ancestors_of_node(member.ptr());

        // 9. Restore the values from values.
        restore_the_values_of_nodes(values);
    }

    // 7. Return true.
    return true;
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

// https://w3c.github.io/editing/docs/execCommand/#the-removeformat-command
bool command_remove_format_action(DOM::Document& document, Utf16View)
{
    // 1. Let elements to remove be a list of every removeFormat candidate effectively contained in the active range.
    GC::RootVector<GC::Ref<DOM::Element>> elements_to_remove;
    for_each_node_effectively_contained_in_range(active_range(document), DOM::RustFFI::EffectivelyContainedFilter::RemoveFormatCandidate, [&](GC::Ref<DOM::Node> descendant) {
        elements_to_remove.append(static_cast<DOM::Element&>(*descendant));
        return TraversalDecision::Continue;
    });

    // 2. For each element in elements to remove:
    for (auto element : elements_to_remove) {
        // 1. While element has children, insert the first child of element into the parent of element immediately
        //    before element, preserving ranges.
        auto element_index = element->index();
        while (element->has_children())
            DOM::RustFFI::rust_editing_move_node_preserving_ranges(&*element->first_child(), &*element->parent(), element_index++);

        // 2. Remove element from its parent.
        DOM::RustFFI::rust_editing_remove_node(&*element);
    }

    // 3. If the active range's start node is an editable Text node, and its start offset is neither zero nor its start
    //    node's length, call splitText() on the active range's start node, with argument equal to the active range's
    //    start offset. Then set the active range's start node to the result, and its start offset to zero.
    auto range = active_range(document);
    auto start = range->start();
    if (start.node->is_editable() && is<DOM::Text>(*start.node) && start.offset != 0 && start.offset != start.node->length()) {
        auto new_node = GC::Ref { static_cast<DOM::Text&>(*DOM::RustFFI::rust_editing_split_text(start.node.ptr(), start.offset)) };
        MUST(range->set_start(new_node, 0));
    }

    // 4. If the active range's end node is an editable Text node, and its end offset is neither zero nor its end node's
    //    length, call splitText() on the active range's end node, with argument equal to the active range's end offset.
    auto end = range->end();
    if (end.node->is_editable() && is<DOM::Text>(*end.node) && end.offset != 0 && end.offset != end.node->length())
        DOM::RustFFI::rust_editing_split_text(end.node.ptr(), end.offset);

    // 5. Let node list consist of all editable nodes effectively contained in the active range.
    GC::RootVector<GC::Ref<DOM::Node>> node_list;
    for_each_node_effectively_contained_in_range(active_range(document), DOM::RustFFI::EffectivelyContainedFilter::Editable, [&](GC::Ref<DOM::Node> descendant) {
        node_list.append(descendant);
        return TraversalDecision::Continue;
    });

    // 6. For each node in node list, while node's parent is a removeFormat candidate in the same editing host as node,
    //    split the parent of the one-node list consisting of node.
    for (auto node : node_list) {
        while (node->parent() && DOM::RustFFI::rust_editing_is_remove_format_candidate(&*node->parent()) && DOM::RustFFI::rust_editing_is_in_same_editing_host(&*node->parent(), &*node)) {
            GC::Ref<DOM::Node> one_node_list[] { node };
            DOM::RustFFI::rust_editing_split_the_parent_of_nodes(one_node_list, 1);
        }
    }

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
    for (auto command_name : { CommandNames::subscript, CommandNames::bold, CommandNames::fontName,
             CommandNames::fontSize, CommandNames::foreColor, CommandNames::hiliteColor, CommandNames::italic,
             CommandNames::strikethrough, CommandNames::underline }) {
        DOM::RustFFI::rust_editing_set_the_selections_value(&document, command_name.raw_identity(), 0);
    }

    // 8. Return true.
    return true;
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

// https://w3c.github.io/editing/docs/execCommand/#the-strikethrough-command
bool command_strikethrough_action(DOM::Document& document, Utf16View)
{
    // If queryCommandState("strikethrough") returns true, set the selection's value to null.
    if (MUST(document.query_command_state(CommandNames::strikethrough))) {
        DOM::RustFFI::rust_editing_set_the_selections_value(&document, CommandNames::strikethrough.raw_identity(), 0);
    }

    // Otherwise set the selection's value to "line-through".
    else {
        DOM::RustFFI::rust_editing_set_the_selections_value(&document, CommandNames::strikethrough.raw_identity(), Utf16String::from_utf16(u"line-through"sv).raw_identity());
    }

    // Either way, return true.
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

// https://w3c.github.io/editing/docs/execCommand/#the-subscript-command
bool command_subscript_action(DOM::Document& document, Utf16View)
{
    // 1. Call queryCommandState("subscript"), and let state be the result.
    auto state = MUST(document.query_command_state(CommandNames::subscript));

    // 2. Set the selection's value to null.
    DOM::RustFFI::rust_editing_set_the_selections_value(&document, CommandNames::subscript.raw_identity(), 0);

    // 3. If state is false, set the selection's value to "subscript".
    if (!state)
        DOM::RustFFI::rust_editing_set_the_selections_value(&document, CommandNames::subscript.raw_identity(), Utf16String::from_utf16(u"subscript"sv).raw_identity());

    // 4. Return true.
    return true;
}

// https://w3c.github.io/editing/docs/execCommand/#the-subscript-command
bool command_subscript_indeterminate(DOM::Document const& document)
{
    return DOM::RustFFI::rust_editing_subscript_or_superscript_indeterminate(active_range(document).ptr(), CommandNames::subscript.raw_identity());
}

// https://w3c.github.io/editing/docs/execCommand/#the-superscript-command
bool command_superscript_action(DOM::Document& document, Utf16View)
{
    // 1. Call queryCommandState("superscript"), and let state be the result.
    auto state = MUST(document.query_command_state(CommandNames::superscript));

    // 2. Set the selection's value to null.
    DOM::RustFFI::rust_editing_set_the_selections_value(&document, CommandNames::superscript.raw_identity(), 0);

    // 3. If state is false, set the selection's value to "superscript".
    if (!state)
        DOM::RustFFI::rust_editing_set_the_selections_value(&document, CommandNames::superscript.raw_identity(), Utf16String::from_utf16(u"superscript"sv).raw_identity());

    // 4. Return true.
    return true;
}

// https://w3c.github.io/editing/docs/execCommand/#the-superscript-command
bool command_superscript_indeterminate(DOM::Document const& document)
{
    return DOM::RustFFI::rust_editing_subscript_or_superscript_indeterminate(active_range(document).ptr(), CommandNames::superscript.raw_identity());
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

// https://w3c.github.io/editing/docs/execCommand/#the-underline-command
bool command_underline_action(DOM::Document& document, Utf16View)
{
    // If queryCommandState("underline") returns true, set the selection's value to null.
    if (MUST(document.query_command_state(CommandNames::underline))) {
        DOM::RustFFI::rust_editing_set_the_selections_value(&document, CommandNames::underline.raw_identity(), 0);
    }

    // Otherwise set the selection's value to "underline".
    else {
        DOM::RustFFI::rust_editing_set_the_selections_value(&document, CommandNames::underline.raw_identity(), Utf16String::from_utf16(u"underline"sv).raw_identity());
    }

    // Either way, return true.
    return true;
}

// https://w3c.github.io/editing/docs/execCommand/#the-unlink-command
bool command_unlink_action(DOM::Document& document, Utf16View)
{
    // 1. Let hyperlinks be a list of every a element that has an href attribute and is contained in the active range or
    //    is an ancestor of one of its boundary points.
    GC::RootVector<GC::Ref<DOM::Element>> hyperlinks;
    if (auto range = active_range(document)) {
        auto node_matches = [](GC::Ref<DOM::Node> node) {
            return is<HTML::HTMLAnchorElement>(*node)
                && static_cast<HTML::HTMLAnchorElement&>(*node).has_attribute(HTML::AttributeNames::href);
        };
        range->for_each_contained([&](GC::Ref<DOM::Node> node) {
            if (node_matches(node))
                hyperlinks.append(static_cast<DOM::Element&>(*node));
            return IterationDecision::Continue;
        });
        auto add_matching_ancestors = [&](GC::Ref<DOM::Node> node) {
            node->for_each_ancestor([&](GC::Ref<DOM::Node> ancestor) {
                if (node_matches(ancestor))
                    hyperlinks.append(static_cast<DOM::Element&>(*ancestor));
                return IterationDecision::Continue;
            });
        };
        add_matching_ancestors(range->start_container());
        add_matching_ancestors(range->end_container());
    }

    // 2. Clear the value of each member of hyperlinks.
    for (auto member : hyperlinks)
        DOM::RustFFI::rust_editing_clear_the_value(member.ptr(), CommandNames::unlink.raw_identity());

    // 3. Return true.
    return true;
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
            .action = command_back_color_action,
            .indeterminate = command_back_color_indeterminate,
            .value = command_back_color_value,
            .relevant_css_property = CSS::PropertyID::BackgroundColor,
            .mapped_value = "formatBackColor"_utf16_fly_string,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-bold-command
        CommandDefinition {
            .command = CommandNames::bold,
            .action = command_bold_action,
            .relevant_css_property = CSS::PropertyID::FontWeight,
            .inline_activated_values = { "bold"sv, "600"sv, "700"sv, "800"sv, "900"sv },
            .mapped_value = "formatBold"_utf16_fly_string,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-createlink-command
        CommandDefinition {
            .command = CommandNames::createLink,
            .action = command_create_link_action,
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
            .action = command_font_name_action,
            .indeterminate = command_font_name_indeterminate,
            .value = command_font_name_value,
            .relevant_css_property = CSS::PropertyID::FontFamily,
            .mapped_value = "formatFontName"_utf16_fly_string,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-fontsize-command
        CommandDefinition {
            .command = CommandNames::fontSize,
            .action = command_font_size_action,
            .value = command_font_size_value,
            .relevant_css_property = CSS::PropertyID::FontSize,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-forecolor-command
        CommandDefinition {
            .command = CommandNames::foreColor,
            .action = command_fore_color_action,
            .indeterminate = command_fore_color_indeterminate,
            .value = command_fore_color_value,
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
            .action = command_back_color_action, // For historical reasons, backColor and hiliteColor behave identically.
            .indeterminate = command_back_color_indeterminate,
            .value = command_back_color_value,
            .relevant_css_property = CSS::PropertyID::BackgroundColor,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-indent-command
        CommandDefinition {
            .command = CommandNames::indent,
            .action = command_indent_action,
            .preserves_overrides = true,
            .mapped_value = "formatIndent"_utf16_fly_string,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-inserthorizontalrule-command
        CommandDefinition {
            .command = CommandNames::insertHorizontalRule,
            .action = command_insert_horizontal_rule_action,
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
            .action = command_insert_image_action,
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
            .action = command_italic_action,
            .relevant_css_property = CSS::PropertyID::FontStyle,
            .inline_activated_values = { "italic"sv, "oblique"sv },
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-justifycenter-command
        CommandDefinition {
            .command = CommandNames::justifyCenter,
            .action = command_justify_center_action,
            .indeterminate = command_justify_center_indeterminate,
            .state = command_justify_center_state,
            .value = command_justify_center_value,
            .preserves_overrides = true,
            .mapped_value = "formatJustifyCenter"_utf16_fly_string,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-justifyfull-command
        CommandDefinition {
            .command = CommandNames::justifyFull,
            .action = command_justify_full_action,
            .indeterminate = command_justify_full_indeterminate,
            .state = command_justify_full_state,
            .value = command_justify_full_value,
            .preserves_overrides = true,
            .mapped_value = "formatJustifyFull"_utf16_fly_string,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-justifyleft-command
        CommandDefinition {
            .command = CommandNames::justifyLeft,
            .action = command_justify_left_action,
            .indeterminate = command_justify_left_indeterminate,
            .state = command_justify_left_state,
            .value = command_justify_left_value,
            .preserves_overrides = true,
            .mapped_value = "formatJustifyLeft"_utf16_fly_string,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-justifyright-command
        CommandDefinition {
            .command = CommandNames::justifyRight,
            .action = command_justify_right_action,
            .indeterminate = command_justify_right_indeterminate,
            .state = command_justify_right_state,
            .value = command_justify_right_value,
            .preserves_overrides = true,
            .mapped_value = "formatJustifyRight"_utf16_fly_string,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-outdent-command
        CommandDefinition {
            .command = CommandNames::outdent,
            .action = command_outdent_action,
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
            .action = command_remove_format_action,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-selectall-command
        CommandDefinition {
            .command = CommandNames::selectAll,
            .action = command_select_all_action,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-strikethrough-command
        CommandDefinition {
            .command = CommandNames::strikethrough,
            .action = command_strikethrough_action,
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
            .action = command_subscript_action,
            .indeterminate = command_subscript_indeterminate,
            .inline_activated_values = { "subscript"sv },
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-superscript-command
        CommandDefinition {
            .command = CommandNames::superscript,
            .action = command_superscript_action,
            .indeterminate = command_superscript_indeterminate,
            .inline_activated_values = { "superscript"sv },
            .mapped_value = "formatSuperscript"_utf16_fly_string,
        },
        // https://w3c.github.io/editing/docs/execCommand/#the-underline-command
        CommandDefinition {
            .command = CommandNames::underline,
            .action = command_underline_action,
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
            .action = command_unlink_action,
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
