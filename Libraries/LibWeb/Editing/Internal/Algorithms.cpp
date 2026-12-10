/*
 * Copyright (c) 2024-2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <LibGC/RootVector.h>
#include <LibWeb/Bindings/Document.h>
#include <LibWeb/CSS/CSSGroupingRule.h>
#include <LibWeb/CSS/CSSRuleList.h>
#include <LibWeb/CSS/CSSStyleProperties.h>
#include <LibWeb/CSS/CSSStyleRule.h>
#include <LibWeb/CSS/CSSStyleSheet.h>
#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleSheetList.h>
#include <LibWeb/CSS/StyleValues/DisplayStyleValue.h>
#include <LibWeb/CSS/StyleValues/KeywordStyleValue.h>
#include <LibWeb/DOM/Attr.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/ElementFactory.h>
#include <LibWeb/DOM/Range.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/Editing/CommandNames.h>
#include <LibWeb/Editing/Commands.h>
#include <LibWeb/Editing/Internal/Algorithms.h>
#include <LibWeb/HTML/FormAssociatedElement.h>
#include <LibWeb/HTML/HTMLAnchorElement.h>
#include <LibWeb/HTML/HTMLBRElement.h>
#include <LibWeb/HTML/HTMLBodyElement.h>
#include <LibWeb/HTML/HTMLElement.h>
#include <LibWeb/HTML/HTMLFontElement.h>
#include <LibWeb/HTML/HTMLHeadElement.h>
#include <LibWeb/HTML/HTMLOListElement.h>
#include <LibWeb/HTML/HTMLTableCellElement.h>
#include <LibWeb/HTML/HTMLTableRowElement.h>
#include <LibWeb/HTML/HTMLTableSectionElement.h>
#include <LibWeb/HTML/HTMLUListElement.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Namespace.h>

namespace Web::Editing {

// https://w3c.github.io/editing/docs/execCommand/#active-range
GC::Ptr<DOM::Range> active_range(DOM::Document const& document)
{
    // The active range is the range of the selection given by calling getSelection() on the context object. (Thus the
    // active range may be null.)
    auto selection = document.get_selection();
    if (!selection)
        return {};
    return selection->range();
}

// https://w3c.github.io/editing/docs/execCommand/#autolink
void autolink(DOM::BoundaryPoint point)
{
    // 1. While (node, end offset)'s previous equivalent point is not null, set it to its previous equivalent point.
    point = equivalent_point(point, DOM::RustFFI::EquivalentPoint::First);

    // 2. If node is not a Text node, or has an a ancestor, do nothing and abort these steps.
    if (!is<DOM::Text>(*point.node) || point.node->first_ancestor_of_type<HTML::HTMLAnchorElement>())
        return;

    // FIXME: 3. Let search be the largest substring of node's data whose end is end offset and that contains no space
    //    characters.

    // FIXME: 4. If some substring of search is an autolinkable URL:
    Utf16String href;
    if (false) {
        // FIXME: 1. While there is no substring of node's data ending at end offset that is an autolinkable URL, decrement end
        //    offset.

        // FIXME: 2. Let start offset be the start index of the longest substring of node's data that is an autolinkable URL
        //    ending at end offset.

        // FIXME: 3. Let href be the substring of node's data starting at start offset and ending at end offset.
    }

    // FIXME: 5. Otherwise, if some substring of search is a valid e-mail address:
    else if (false) {
        // FIXME: 1. While there is no substring of node's data ending at end offset that is a valid e-mail address, decrement
        //    end offset.

        // FIXME: 2. Let start offset be the start index of the longest substring of node's data that is a valid e-mail address
        //    ending at end offset.

        // FIXME: 3. Let href be "mailto:" concatenated with the substring of node's data starting at start offset and ending
        //    at end offset.
    }

    // 6. Otherwise, do nothing and abort these steps.
    else {
        return;
    }

    // 7. Let original range be the active range.
    auto& document = point.node->document();
    auto original_range = active_range(document);

    // FIXME: 8. Create a new range with start (node, start offset) and end (node, end offset), and set the context object's
    //    selection's range to it.

    // 9. Take the action for "createLink", with value equal to href.
    take_the_action_for_command(document, CommandNames::createLink, href);

    // 10. Set the context object's selection's range to original range.
    if (original_range)
        document.get_selection()->add_range(*original_range);
}

// INTEROP: Chromium canonicalizes caret positions for editing into the nearest equivalent text position. An
//          element-level caret descends into adjacent editable leaf content, preferring the end of what comes before
//          it and then the start of what comes after it. Commands use the canonical point both between editing phases
//          and when recording their final selection in the editing history.
void canonicalize_collapsed_selection_for_editing(Selection& selection)
{
    auto range = selection.range();
    if (!range || !selection.is_collapsed())
        return;

    auto& document = *selection.document();
    DOM::RustFFI::CaretLocation canonical_location {};
    {
        Layout::ForcedReadScope read { document };
        DOM::RustFFI::CaretLocation const location { range->start_container(), range->start_offset(), selection.focus_affinity() == TextAffinity::Downstream };
        DOM::RustFFI::rust_selection_canonical_location_for_editing(&document, document.layout_node_arena().host(), read, &location, &canonical_location);
    }
    if (canonical_location.node == range->start_container() && canonical_location.offset == range->start_offset())
        return;

    // NB: Moving the caret unsets the overrides, but the canonical point is equivalent to the old one. Keep the
    //     overrides that add formatting, such as the ones that deleting the selection set to keep the formatting of
    //     deleted content.
    auto overrides = record_current_overrides(document);
    MUST(selection.collapse(canonical_location.node, canonical_location.offset));
    restore_overrides_that_add_formatting(document, overrides);
}

void restore_overrides_that_add_formatting(DOM::Document& document, Vector<RecordedOverride> const& overrides)
{
    for (auto const& override : overrides) {
        override.value.visit(
            [&](bool value) {
                if (value)
                    document.set_command_state_override(override.command, value);
            },
            [&](Utf16String const& value) { document.set_command_value_override(override.command, value); });
    }
}

namespace {

struct ResolvedWhiteSpace {
    Optional<CSS::Keyword> collapse;
    Optional<CSS::Keyword> wrap_mode;

    bool operator==(ResolvedWhiteSpace const&) const = default;

    bool preserves_line_breaks() const
    {
        return collapse.has_value()
            && first_is_one_of(*collapse, CSS::Keyword::Preserve, CSS::Keyword::PreserveBreaks, CSS::Keyword::BreakSpaces);
    }

    Optional<Utf16View> white_space_value() const
    {
        if (!collapse.has_value() || !wrap_mode.has_value())
            return {};
        auto nowrap = *wrap_mode == CSS::Keyword::Nowrap;
        switch (*collapse) {
        case CSS::Keyword::Collapse:
            return nowrap ? u"nowrap"sv : u"normal"sv;
        case CSS::Keyword::Preserve:
            return nowrap ? u"pre"sv : u"pre-wrap"sv;
        case CSS::Keyword::PreserveBreaks:
            return nowrap ? OptionalNone {} : Optional<Utf16View> { u"pre-line"sv };
        case CSS::Keyword::BreakSpaces:
            return nowrap ? OptionalNone {} : Optional<Utf16View> { u"break-spaces"sv };
        default:
            return {};
        }
    }
};

struct RecordedWhiteSpace {
    GC::Ref<DOM::Node> node;
    ResolvedWhiteSpace white_space;

    void visit_edges(GC::Cell::Visitor& visitor) { visitor.visit(node); }
};

}

static ResolvedWhiteSpace resolved_white_space(GC::Ref<DOM::Node> node)
{
    return {
        resolved_keyword(node, CSS::PropertyID::WhiteSpaceCollapse),
        resolved_keyword(node, CSS::PropertyID::TextWrapMode),
    };
}

// INTEROP: When joining a paragraph into a preceding one, browsers only move its first line: the content up to the
//          first line break, which is a br, a preserved newline or the start of a block. The line break itself is
//          removed. This splits the inline run that starts at first, a child of container, so that the line ends at a
//          child boundary of container, removes the line break and returns the children of container in the line.
static GC::RootVector<GC::Ref<DOM::Node>> isolate_first_line_of_inline_run(GC::Ref<DOM::Node> container, GC::Ref<DOM::Node> first)
{
    Optional<DOM::BoundaryPoint> line_end;
    GC::Ptr<DOM::Node> child = first;
    for (; child && !line_end.has_value(); child = child->next_sibling()) {
        if (!DOM::RustFFI::rust_editing_is_inline_node(&*child))
            break;

        for (GC::Ptr<DOM::Node> node = child; node; node = node->next_in_pre_order(child.ptr())) {
            if (is<HTML::HTMLBRElement>(*node) && node->is_editable()) {
                line_end = DOM::BoundaryPoint { *node->parent(), static_cast<WebIDL::UnsignedLong>(node->index()) };
                DOM::RustFFI::rust_editing_remove_node(&*node);
                break;
            }

            auto* text = as_if<DOM::Text>(*node);
            if (!text || !text->is_editable() || !resolved_white_space(*text).preserves_line_breaks())
                continue;
            auto newline_offset = text->data().utf16_view().find_code_unit_offset(u'\n');
            if (!newline_offset.has_value())
                continue;

            DOM::RustFFI::rust_editing_replace_data(&*text, *newline_offset, 1, Utf16String {}.raw_identity());
            if (text->length() == 0) {
                line_end = DOM::BoundaryPoint { *text->parent(), static_cast<WebIDL::UnsignedLong>(text->index()) };
                DOM::RustFFI::rust_editing_remove_node(&*text);
            } else {
                line_end = DOM::BoundaryPoint { *text, static_cast<WebIDL::UnsignedLong>(*newline_offset) };
            }
            break;
        }
    }

    // Split the inline ancestors of the line end, so that the line ends at a child boundary of container.
    if (line_end.has_value()) {
        while (line_end->node != container) {
            auto node = line_end->node;
            auto parent = GC::Ref { *node->parent() };
            auto index = static_cast<WebIDL::UnsignedLong>(node->index());
            if (line_end->offset == 0) {
                line_end = DOM::BoundaryPoint { parent, index };
            } else if (line_end->offset >= node->length()) {
                line_end = DOM::BoundaryPoint { parent, index + 1 };
            } else if (auto* text = as_if<DOM::Text>(*node)) {
                DOM::RustFFI::rust_editing_split_text(&*text, line_end->offset);
                line_end = DOM::BoundaryPoint { parent, index + 1 };
            } else {
                auto clone = GC::Ref<DOM::Node> { *DOM::RustFFI::rust_editing_clone_node(&*node) };
                DOM::RustFFI::rust_editing_insert_node_before(&*clone, &*parent, node->next_sibling());
                while (node->child_count() > line_end->offset)
                    DOM::RustFFI::rust_editing_move_node_preserving_ranges(&*node->child_at_index(line_end->offset), &*clone, clone->child_count());
                line_end = DOM::BoundaryPoint { parent, index + 1 };
            }
        }
    }

    GC::RootVector<GC::Ref<DOM::Node>> line;
    for (GC::Ptr<DOM::Node> node = first->is_connected() ? first.ptr() : nullptr; node; node = node->next_sibling()) {
        if (line_end.has_value() ? node->index() >= line_end->offset : !DOM::RustFFI::rust_editing_is_inline_node(&*node))
            break;
        line.append(*node);
    }
    return line;
}

static bool sets_white_space_in_style_attribute(DOM::Node& node)
{
    auto* element = as_if<DOM::Element>(node);
    return element && DOM::RustFFI::rust_editing_style_attribute_sets(element, to_underlying(CSS::PropertyID::WhiteSpaceCollapse));
}

// Find the element that establishes the white-space style of node: its furthest inclusive ancestor element with the
// same white-space style, without crossing an element whose style attribute sets white-space.
static GC::Ptr<DOM::Element> element_establishing_white_space(GC::Ref<DOM::Node> node)
{
    auto white_space = resolved_white_space(node);
    GC::Ptr<DOM::Node> establishing_node = is<DOM::Element>(*node) ? node.ptr() : node->parent();
    while (establishing_node && !sets_white_space_in_style_attribute(*establishing_node)
        && is<DOM::Element>(establishing_node->parent()) && resolved_white_space(*establishing_node->parent()) == white_space)
        establishing_node = establishing_node->parent();
    return as_if<DOM::Element>(establishing_node.ptr());
}

// Whether a style rule in one of the author style sheets of element's document sets its white-space style.
// NB: This looks at the rules that match element, and not at the cascade, so it also finds rules that are overridden.
static bool author_style_sheet_sets_white_space(DOM::Element& element)
{
    auto rule_list_sets_white_space = [&](auto& self, CSS::CSSRuleList& rules) -> bool {
        for (size_t index = 0; index < rules.length(); ++index) {
            auto* rule = rules.item(index);
            if (auto* style_rule = as_if<CSS::CSSStyleRule>(rule); style_rule
                && style_rule->style()->has_property(CSS::PropertyID::WhiteSpaceCollapse)) {
                auto matches = element.matches(style_rule->selector_text());
                if (!matches.is_error() && matches.value())
                    return true;
            }
            if (auto* grouping_rule = as_if<CSS::CSSGroupingRule>(rule); grouping_rule && self(self, grouping_rule->css_rules()))
                return true;
        }
        return false;
    };

    for (auto const& style_sheet : element.document().style_scope().style_sheets()) {
        if (style_sheet->disabled() || !style_sheet->is_origin_clean())
            continue;
        if (rule_list_sets_white_space(rule_list_sets_white_space, style_sheet->rules()))
            return true;
    }
    return false;
}

// INTEROP: Browsers do not keep white-space styles that come from the default style of elements such as pre, and do not
//          add white-space styles to content that is joined into such an element. They do keep white-space styles that
//          the style attribute or author style sheets set on such elements.
bool white_space_is_from_default_style(GC::Ref<DOM::Node> node)
{
    auto element = element_establishing_white_space(node);
    return element
        && element->local_name().is_one_of(HTML::TagNames::pre, HTML::TagNames::listing, HTML::TagNames::xmp, HTML::TagNames::plaintext)
        && !sets_white_space_in_style_attribute(*element) && !author_style_sheet_sets_white_space(*element);
}

// Record the white-space style of nodes, which are about to be joined into another block.
static GC::RootVector<RecordedWhiteSpace> record_white_space_of_nodes(GC::RootVector<GC::Ref<DOM::Node>>& nodes)
{
    GC::RootVector<RecordedWhiteSpace> recorded;
    GC::RootVector<GC::Ref<DOM::Node>> new_nodes;
    for (auto node : nodes) {
        auto white_space = resolved_white_space(node);

        if (white_space_is_from_default_style(node)) {
            new_nodes.append(node);
            continue;
        }

        // INTEROP: A span that gets its white-space style from a style sheet is not moved itself. Browsers move its
        //          children, and keep their white-space style in a style attribute. A span that also changes other
        //          formatting, such as the color, is moved instead, so that its children keep that formatting.
        auto* span = as_if<HTML::HTMLElement>(*node);
        if (span && element_establishing_white_space(*span).ptr() == span && span->local_name() == HTML::TagNames::span && span->is_editable()
            && span->has_children() && !DOM::RustFFI::rust_editing_style_attribute_sets(span, to_underlying(CSS::PropertyID::WhiteSpaceCollapse))) {
            bool has_only_style_attributes = true;
            span->for_each_attribute([&](DOM::Attr const& attribute) {
                if (attribute.namespace_uri().has_value() || !attribute.local_name().is_one_of(HTML::AttributeNames::class_, HTML::AttributeNames::style))
                    has_only_style_attributes = false;
            });
            if (has_only_style_attributes && !DOM::RustFFI::rust_editing_element_changes_formatting(span)) {
                for (auto* child = span->first_child(); child; child = child->next_sibling()) {
                    recorded.append({ *child, resolved_white_space(*child) });
                    new_nodes.append(*child);
                }
                DOM::RustFFI::rust_editing_unwrap_node_preserving_ranges(&*span);
                continue;
            }
        }

        recorded.append({ node, white_space });
        new_nodes.append(node);
    }
    nodes = move(new_nodes);
    return recorded;
}

// INTEROP: Browsers keep the white-space style of content that is joined into a block with another white-space style,
//          by setting it on the moved inline element, or on a new span that wraps the moved nodes.
static void restore_white_space_of_nodes(Vector<RecordedWhiteSpace> const& recorded)
{
    auto& document = recorded.first().node->document();
    for (size_t index = 0; index < recorded.size();) {
        auto const& first = recorded[index];
        auto value = first.white_space.white_space_value();
        if (!first.node->parent() || !value.has_value() || !first.node->is_editable() || resolved_white_space(first.node) == first.white_space
            || white_space_is_from_default_style(*first.node->parent())) {
            ++index;
            continue;
        }

        // Collect the following siblings which need the same white-space style.
        GC::RootVector<GC::Ref<DOM::Node>> group;
        group.append(first.node);
        for (++index; index < recorded.size(); ++index) {
            auto const& next = recorded[index];
            if (next.node.ptr() != group.last()->next_sibling() || next.white_space != first.white_space
                || resolved_white_space(next.node) == next.white_space)
                break;
            group.append(next.node);
        }

        if (group.size() == 1 && is<HTML::HTMLElement>(*first.node) && !is<HTML::HTMLBRElement>(*first.node)) {
            MUST(static_cast<HTML::HTMLElement&>(*first.node).style()->set_property(CSS::PropertyID::WhiteSpace, *value));
            continue;
        }

        auto span = MUST(DOM::create_element(document, HTML::TagNames::span, Namespace::HTML));
        DOM::RustFFI::rust_editing_insert_node_before(&*span, &*first.node->parent(), first.node.ptr());
        MUST(static_cast<HTML::HTMLElement&>(*span).style()->set_property(CSS::PropertyID::WhiteSpace, *value));
        for (auto node : group)
            DOM::RustFFI::rust_editing_move_node_preserving_ranges(&*node, &*span, span->child_count());
    }
}

// https://w3c.github.io/editing/docs/execCommand/#delete-the-selection
void delete_the_selection(Selection& selection, bool block_merging, bool strip_wrappers, Selection::Direction direction)
{
    auto& document = *selection.document();

    // 1. If the active range is null, abort these steps and do nothing.
    // NOTE: The selection is collapsed often in this algorithm, so we shouldn't store the active range in a variable.
    if (!active_range(document))
        return;

    // INTEROP: A collapsed selection has no content to delete. In particular, insertion must not first strip
    //          collapsed whitespace from adjacent content that is outside the insertion point.
    if (selection.is_collapsed())
        return;

    // INTEROP: Selecting all of an editor's content retains its first paragraph as the insertion container.
    auto initial_range = active_range(document);
    if (initial_range->start_container()->is_editing_host() && initial_range->start_offset() == 0) {
        auto* first = initial_range->start_container()->first_child();
        if (first && DOM::RustFFI::rust_editing_is_non_list_single_line_container(&*first))
            MUST(initial_range->set_start(*first, 0));
    }

    GC::RootVector<GC::Ref<HTML::HTMLAnchorElement>> links;
    for (auto endpoint : { initial_range->start_container(), initial_range->end_container() }) {
        for (auto* ancestor = endpoint.ptr(); ancestor && ancestor->is_editable(); ancestor = ancestor->parent()) {
            if (auto* anchor = as_if<HTML::HTMLAnchorElement>(*ancestor); anchor && !links.contains_slow(GC::Ref { *anchor }))
                links.append(*anchor);
        }
    }
    initial_range->for_each_contained([&](GC::Ref<DOM::Node> node) {
        if (auto* anchor = as_if<HTML::HTMLAnchorElement>(*node); anchor && anchor->is_editable() && !links.contains_slow(GC::Ref { *anchor }))
            links.append(*anchor);
        return IterationDecision::Continue;
    });
    // INTEROP: Deleting the last linked content removes the empty anchor and its inherited link style. Keep
    //          detached subtrees intact so undo can restore the original nodes.
    ScopeGuard prune_empty_links = [&] {
        for (auto link : links) {
            if (link->is_connected()) {
                if (DOM::RustFFI::rust_editing_has_visible_children(&*link))
                    continue;
                DOM::RustFFI::rust_editing_remove_node(&*link);
            }
            document.clear_command_value_override(CommandNames::createLink);
            document.clear_command_state_override(CommandNames::underline);
            document.clear_command_value_override(CommandNames::foreColor);
        }
    };

    // 2. Canonicalize whitespace at the active range's start.
    canonicalize_whitespace(active_range(document)->start(), DOM::RustFFI::CanonicalizeWhitespaceMode::FixCollapsedSpace);

    // 3. Canonicalize whitespace at the active range's end.
    canonicalize_whitespace(active_range(document)->end(), DOM::RustFFI::CanonicalizeWhitespaceMode::FixCollapsedSpace);

    // 4. Let (start node, start offset) be the last equivalent point for the active range's start.
    auto start = equivalent_point(active_range(document)->start(), DOM::RustFFI::EquivalentPoint::Last);

    // 5. Let (end node, end offset) be the first equivalent point for the active range's end.
    auto end = equivalent_point(active_range(document)->end(), DOM::RustFFI::EquivalentPoint::First);

    // 6. If (end node, end offset) is not after (start node, start offset):
    auto relative_position = DOM::position_of_boundary_point_relative_to_other_boundary_point(end, start);
    if (relative_position != DOM::RelativeBoundaryPointPosition::After) {
        // 1. If direction is "forward", call collapseToStart() on the context object's selection.
        if (direction == Selection::Direction::Forwards) {
            MUST(selection.collapse_to_start());
        }

        // 2. Otherwise, call collapseToEnd() on the context object's selection.
        else {
            MUST(selection.collapse_to_end());
        }

        // 3. Abort these steps.
        return;
    }

    // 7. If start node is a Text node and start offset is 0, set start offset to the index of start node, then set
    //    start node to its parent.
    if (is<DOM::Text>(*start.node) && start.offset == 0 && start.node->parent()) {
        start = {
            *start.node->parent(),
            static_cast<WebIDL::UnsignedLong>(start.node->index()),
        };
    }

    // 8. If end node is a Text node and end offset is its length, set end offset to one plus the index of end node,
    //    then set end node to its parent.
    if (is<DOM::Text>(*end.node) && end.offset == end.node->length() && end.node->parent()) {
        end = {
            *end.node->parent(),
            static_cast<WebIDL::UnsignedLong>(end.node->index() + 1),
        };
    }

    // 9. Call collapse(start node, start offset) on the context object's selection.
    MUST(selection.collapse(start.node, start.offset));

    // 10. Call extend(end node, end offset) on the context object's selection.
    MUST(selection.extend(end.node, end.offset));

    // NB: See the INTEROP note at step 30.
    auto starts_at_start_of_line = DOM::RustFFI::rust_editing_is_at_start_of_line(start.node.ptr(), start.offset);

    // 12. Let start block be the active range's start node.
    GC::Ptr<DOM::Node> start_block = active_range(document)->start_container();

    // 13. While start block's parent is in the same editing host and start block is an inline node, set start block to
    //     its parent.
    while (start_block->parent() && DOM::RustFFI::rust_editing_is_in_same_editing_host(&*start_block->parent(), &*start_block) && DOM::RustFFI::rust_editing_is_inline_node(&*start_block))
        start_block = *start_block->parent();

    // 14. If start block is neither a block node nor an editing host, or "span" is not an allowed child of start block,
    //     or start block is a td or th, set start block to null.
    if ((!DOM::RustFFI::rust_editing_is_block_node(&*start_block) && !start_block->is_editing_host())
        || !DOM::RustFFI::rust_editing_is_allowed_child_of_node(nullptr, HTML::TagNames::span.raw_identity(), &*start_block, 0)
        || is<HTML::HTMLTableCellElement>(*start_block))
        start_block = {};

    // 15. Let end block be the active range's end node.
    GC::Ptr<DOM::Node> end_block = active_range(document)->end_container();

    // 16. While end block's parent is in the same editing host and end block is an inline node, set end block to its
    //     parent.
    while (end_block->parent() && DOM::RustFFI::rust_editing_is_in_same_editing_host(&*end_block->parent(), &*end_block) && DOM::RustFFI::rust_editing_is_inline_node(&*end_block))
        end_block = end_block->parent();

    // 17. If end block is neither a block node nor an editing host, or "span" is not an allowed child of end block, or
    //     end block is a td or th, set end block to null.
    if ((!DOM::RustFFI::rust_editing_is_block_node(&*end_block) && !end_block->is_editing_host())
        || !DOM::RustFFI::rust_editing_is_allowed_child_of_node(nullptr, HTML::TagNames::span.raw_identity(), &*end_block, 0)
        || is<HTML::HTMLTableCellElement>(*end_block))
        end_block = {};

    // 19. Record current states and values, and let overrides be the result.
    auto overrides = record_current_states_and_values(document);

    // INTEROP: Browsers keep the formatting of the deleted content for the text that is inserted next only if the
    //          selection starts with text. They do not keep it if it starts with an image or an empty element.
    GC::Ptr<DOM::Node> first_leaf = start.node;
    if (!is<DOM::Text>(*start.node) || start.offset == start.node->length()) {
        first_leaf = start.node->child_at_index(start.offset);
        while (first_leaf && first_leaf->first_child())
            first_leaf = first_leaf->first_child();
    }
    if (first_leaf && !is<DOM::Text>(*first_leaf))
        overrides.clear();

    // 21. If start node and end node are the same, and start node is an editable Text node:
    if (start.node == end.node && is<DOM::Text>(*start.node) && start.node->is_editable()) {
        // 1. Call deleteData(start offset, end offset − start offset) on start node.
        DOM::RustFFI::rust_editing_replace_data(start.node.ptr(), start.offset, end.offset - start.offset, Utf16String {}.raw_identity());

        // 2. Canonicalize whitespace at (start node, start offset), with fix collapsed space false.
        canonicalize_whitespace(start, DOM::RustFFI::CanonicalizeWhitespaceMode::KeepCollapsedSpace);

        // 3. If direction is "forward", call collapseToStart() on the context object's selection.
        if (direction == Selection::Direction::Forwards) {
            MUST(selection.collapse_to_start());
        }

        // 4. Otherwise, call collapseToEnd() on the context object's selection.
        else {
            MUST(selection.collapse_to_end());
        }

        // 5. Restore states and values from overrides.
        restore_states_and_values(document, overrides);

        // 6. Abort these steps.
        return;
    }

    // NB: See the INTEROP note at step 30. Record whether the selection contains anything to delete before the steps
    //     below delete it.
    bool selection_has_content = (is<DOM::Text>(*start.node) && start.node->is_editable() && start.offset < start.node->length())
        || (is<DOM::Text>(*end.node) && end.node->is_editable() && end.offset > 0);

    // 22. If start node is an editable Text node, call deleteData() on it, with start offset as the first argument and
    //     (length of start node − start offset) as the second argument.
    if (is<DOM::Text>(*start.node) && start.node->is_editable())
        DOM::RustFFI::rust_editing_replace_data(start.node.ptr(), start.offset, start.node->length() - start.offset, Utf16String {}.raw_identity());

    // 23. Let node list be a list of nodes, initially empty.
    GC::RootVector<GC::Ref<DOM::Node>> node_list;

    // 24. For each node contained in the active range, append node to node list if the last member of node list (if
    //     any) is not an ancestor of node; node is editable; and node is not a thead, tbody, tfoot, tr, th, or td.
    active_range(document)->for_each_contained([&node_list](GC::Ref<DOM::Node> node) {
        if (!node_list.is_empty() && node_list.last()->is_ancestor_of(node))
            return IterationDecision::Continue;

        if (!node->is_editable())
            return IterationDecision::Continue;

        // INTEROP: Browsers do not delete the body or the head element, or the content of the head element, in an
        //          editable html element. They delete the children of the body element instead.
        if (is<HTML::HTMLBodyElement>(*node) || node->first_ancestor_of_type<HTML::HTMLHeadElement>() || is<HTML::HTMLHeadElement>(*node))
            return IterationDecision::Continue;

        if (!is<HTML::HTMLTableSectionElement>(*node) && !is<HTML::HTMLTableRowElement>(*node) && !is<HTML::HTMLTableCellElement>(*node))
            node_list.append(node);

        return IterationDecision::Continue;
    });
    if (!node_list.is_empty())
        selection_has_content = true;

    // 25. For each node in node list:
    for (auto node : node_list) {
        // 1. Let parent be the parent of node.
        // NOTE: All nodes in node_list are descendants of common_ancestor and as such, always have a parent.
        GC::Ptr<DOM::Node> parent = *node->parent();

        // 2. Remove node from parent.
        DOM::RustFFI::rust_editing_remove_node(&*node);

        // INTEROP: Browsers remove the inline elements that the deletion leaves empty before they add a line break to
        //          an empty block, so that the line break is not inside them. The overrides keep their formatting for
        //          the text that is inserted next. So if the block node of parent has no visible children, do step 4
        //          before step 3 as well.
        auto strip_empty_wrappers = [&] {
            // 4. If strip wrappers is true or parent is not an inclusive ancestor of start node, while parent is an
            //    editable inline node with length 0, let grandparent be the parent of parent, then remove parent from
            //    grandparent, then set parent to grandparent.
            if (strip_wrappers || !parent->is_inclusive_ancestor_of(start.node)) {
                while (parent->parent() && parent->is_editable() && DOM::RustFFI::rust_editing_is_inline_node(&*parent) && parent->length() == 0) {
                    auto grandparent = parent->parent();
                    DOM::RustFFI::rust_editing_remove_node(&*parent);
                    parent = grandparent;
                }
            }
        };
        // NB: Keep a font element, and put the line break in it as the spec does. The overrides would create a new
        //     font element for the text that is inserted next, but with the resolved values instead of the attributes
        //     of the old one, such as color="#0000ff" instead of color="blue". The editing tests expect the old font
        //     element to be kept, for example when typing after deleting all of <font color=blue>[foo]</font>.
        GC::Ptr<DOM::Node> block_node_of_parent = DOM::RustFFI::rust_editing_block_node_of_node(&*parent);
        if (block_node_of_parent && !DOM::RustFFI::rust_editing_has_visible_children(&*block_node_of_parent) && !is<HTML::HTMLFontElement>(*parent))
            strip_empty_wrappers();

        // 3. If the block node of parent has no visible children, and parent is editable or an editing host, call
        //    createElement("br") on the context object and append the result as the last child of parent.
        block_node_of_parent = DOM::RustFFI::rust_editing_block_node_of_node(&*parent);
        if (block_node_of_parent && !DOM::RustFFI::rust_editing_has_visible_children(&*block_node_of_parent) && parent->is_editable_or_editing_host())
            DOM::RustFFI::rust_editing_append_node(MUST(DOM::create_element(document, HTML::TagNames::br, Namespace::HTML)).ptr(), &*parent);

        strip_empty_wrappers();
    }

    // 26. If end node is an editable Text node, call deleteData(0, end offset) on it.
    if (end.node->is_editable() && is<DOM::Text>(*end.node))
        DOM::RustFFI::rust_editing_replace_data(end.node.ptr(), 0, end.offset, Utf16String {}.raw_identity());

    // 27. Canonicalize whitespace at the active range's start, with fix collapsed space false.
    canonicalize_whitespace(active_range(document)->start(), DOM::RustFFI::CanonicalizeWhitespaceMode::KeepCollapsedSpace);

    // 28. Canonicalize whitespace at the active range's end, with fix collapsed space false.
    canonicalize_whitespace(active_range(document)->end(), DOM::RustFFI::CanonicalizeWhitespaceMode::KeepCollapsedSpace);

    // 30. If block merging is false, or start block or end block is null, or start block is not in the same editing
    //     host as end block, or start block and end block are the same:
    if (!block_merging || !start_block || !end_block || !DOM::RustFFI::rust_editing_is_in_same_editing_host(&*start_block, &*end_block) || start_block == end_block) {
        // 1. If direction is "forward", call collapseToStart() on the context object's selection.
        if (direction == Selection::Direction::Forwards) {
            MUST(selection.collapse_to_start());
        }

        // 2. Otherwise, call collapseToEnd() on the context object's selection.
        else {
            MUST(selection.collapse_to_end());
        }

        // 3. Restore states and values from overrides.
        restore_states_and_values(document, overrides);

        // 4. Abort these steps.
        return;
    }

    // INTEROP: If the selection started at the start of a line and ended in a descendant block of start block, browsers
    //          only delete the selected content and the preceding lines, without moving the first line of end block
    //          out of it. The caret then goes to where the selection ended. If the selection contained nothing, the
    //          steps below are what deletes the line break before end block, so this does not apply.
    if (starts_at_start_of_line && selection_has_content && start_block->is_ancestor_of(*end_block)) {
        MUST(selection.collapse_to_end());
        restore_states_and_values(document, overrides);
        return;
    }

    // 31. If start block has one child, which is a collapsed block prop, remove its child from it.
    if (start_block->child_count() == 1 && DOM::RustFFI::rust_editing_is_collapsed_block_prop(&*start_block->first_child()))
        DOM::RustFFI::rust_editing_remove_node(&*start_block->first_child());

    // 32. If start block is an ancestor of end block:
    RecordedNodeValues values;
    GC::RootVector<RecordedWhiteSpace> recorded_white_space;
    if (start_block->is_ancestor_of(*end_block)) {
        // 1. Let reference node be end block.
        auto reference_node = end_block;

        // 2. While reference node is not a child of start block, set reference node to its parent.
        while (reference_node->parent() && reference_node->parent() != start_block.ptr())
            reference_node = reference_node->parent();

        // 3. Call collapse() on the context object's selection, with first argument start block and second argument the
        //    index of reference node.
        MUST(selection.collapse(start_block, reference_node->index()));

        // 4. If end block has no children:
        if (!end_block->has_children()) {
            // 1. While end block is editable and is the only child of its parent and is not a child of start block, let
            //    parent equal end block, then remove end block from parent, then set end block to parent.
            while (end_block->parent() && end_block->is_editable() && end_block->parent()->child_count() == 1 && end_block->parent() != start_block.ptr()) {
                // AD-HOC: Set end_block's parent instead of end_block itself.
                //         See: https://github.com/w3c/editing/issues/473
                auto parent = end_block->parent();
                DOM::RustFFI::rust_editing_remove_node(&*end_block);
                end_block = parent;
            }

            // 2. If end block is editable and is not an inline node, and its previousSibling and nextSibling are both
            //    inline nodes, call createElement("br") on the context object and insert it into end block's parent
            //    immediately after end block.
            if (end_block->is_editable() && !DOM::RustFFI::rust_editing_is_inline_node(&*end_block) && end_block->previous_sibling() && end_block->next_sibling()
                && DOM::RustFFI::rust_editing_is_inline_node(&*end_block->previous_sibling()) && DOM::RustFFI::rust_editing_is_inline_node(&*end_block->next_sibling())) {
                auto br = MUST(DOM::create_element(document, HTML::TagNames::br, Namespace::HTML));
                DOM::RustFFI::rust_editing_insert_node_before(&*br, &*end_block->parent(), end_block->next_sibling());
            }

            // 3. If end block is editable, remove it from its parent.
            if (end_block->is_editable())
                DOM::RustFFI::rust_editing_remove_node(&*end_block);

            // 4. Restore states and values from overrides.
            restore_states_and_values(document, overrides);

            // 5. Abort these steps.
            return;
        }

        // 5. If end block's firstChild is not an inline node, restore states and values from record, then abort these
        //    steps.
        if (!DOM::RustFFI::rust_editing_is_inline_node(&*end_block->first_child())) {
            restore_states_and_values(document, overrides);
            return;
        }

        // 6. Let children be a list of nodes, initially empty.
        // 7. Append the first child of end block to children.
        // 8. While children's last member is not a br, and children's last member's nextSibling is an inline node,
        //    append children's last member's nextSibling to children.
        // INTEROP: Only the first line is moved, and its line break is removed. See
        //          isolate_first_line_of_inline_run().
        auto children = isolate_first_line_of_inline_run(*end_block, *end_block->first_child());
        if (children.is_empty()) {
            if (!end_block->has_children() && end_block->is_editable())
                DOM::RustFFI::rust_editing_remove_node(&*end_block);
            restore_states_and_values(document, overrides);
            return;
        }

        // 9. Record the values of children, and let values be the result.
        recorded_white_space = record_white_space_of_nodes(children);
        values = record_the_values_of_nodes(children);

        // 10. While children's first member's parent is not start block, split the parent of children.
        while (children.first()->parent() != start_block.ptr())
            DOM::RustFFI::rust_editing_split_the_parent_of_nodes(children.data(), children.size());

        // 11. If children's first member's previousSibling is an editable br, remove that br from its parent.
        if (is<HTML::HTMLBRElement>(children.first()->previous_sibling()) && children.first()->previous_sibling()->is_editable())
            DOM::RustFFI::rust_editing_remove_node(&*children.first()->previous_sibling());
    }

    // 33. Otherwise, if start block is a descendant of end block:
    else if (start_block->is_descendant_of(*end_block)) {
        // 1. Call collapse() on the context object's selection, with first argument start block and second argument
        //    start block's length.
        MUST(selection.collapse(start_block, start_block->length()));

        // 2. Let reference node be start block.
        auto reference_node = start_block;

        // 3. While reference node is not a child of end block, set reference node to its parent.
        while (reference_node->parent() && reference_node->parent() != end_block.ptr())
            reference_node = reference_node->parent();

        // 4. If reference node's nextSibling is an inline node and start block's lastChild is a br, remove start
        //    block's lastChild from it.
        if (reference_node->next_sibling() && DOM::RustFFI::rust_editing_is_inline_node(&*reference_node->next_sibling())
            && is<HTML::HTMLBRElement>(start_block->last_child()))
            DOM::RustFFI::rust_editing_remove_node(&*start_block->last_child());

        // 5. Let nodes to move be a list of nodes, initially empty.
        GC::RootVector<GC::Ref<DOM::Node>> nodes_to_move;

        // 6. If reference node's nextSibling is neither null nor a block node, append it to nodes to move.
        // 7. While nodes to move is nonempty and its last member isn't a br and its last member's nextSibling is
        //    neither null nor a block node, append its last member's nextSibling to nodes to move.
        // INTEROP: Only the first line is moved, and its line break is removed. See
        //          isolate_first_line_of_inline_run().
        if (reference_node->next_sibling() && !DOM::RustFFI::rust_editing_is_block_node(&*reference_node->next_sibling()))
            nodes_to_move = isolate_first_line_of_inline_run(*end_block, *reference_node->next_sibling());

        // 8. Record the values of nodes to move, and let values be the result.
        recorded_white_space = record_white_space_of_nodes(nodes_to_move);
        values = record_the_values_of_nodes(nodes_to_move);

        // 9. For each node in nodes to move, append node as the last child of start block, preserving ranges.
        auto new_position = start_block->length();
        for (auto node : nodes_to_move)
            DOM::RustFFI::rust_editing_move_node_preserving_ranges(&*node, &*start_block, new_position++);
    }

    // 34. Otherwise:
    else {
        // 1. Call collapse() on the context object's selection, with first argument start block and second argument
        //    start block's length.
        MUST(selection.collapse(start_block, start_block->length()));

        // 2. If end block's firstChild is an inline node and start block's lastChild is a br, remove start block's
        //    lastChild from it.
        if (end_block->first_child() && DOM::RustFFI::rust_editing_is_inline_node(&*end_block->first_child())
            && start_block->last_child() && is<HTML::HTMLBRElement>(*start_block->last_child()))
            DOM::RustFFI::rust_editing_remove_node(&*start_block->last_child());

        // 3. Record the values of end block's children, and let values be the result.
        // INTEROP: If end block starts with an inline node and has another white-space style than start block, only
        //          its first line is moved, and its line break is removed. The other lines keep their white-space
        //          style in end block. See isolate_first_line_of_inline_run().
        GC::RootVector<GC::Ref<DOM::Node>> end_block_children;
        if (end_block->first_child() && DOM::RustFFI::rust_editing_is_inline_node(&*end_block->first_child())
            && resolved_white_space(*start_block) != resolved_white_space(*end_block)) {
            end_block_children = isolate_first_line_of_inline_run(*end_block, *end_block->first_child());
        } else {
            end_block_children.ensure_capacity(end_block->child_count());
            end_block->for_each_child([&end_block_children](auto& child) {
                end_block_children.append(child);
                return IterationDecision::Continue;
            });
        }
        recorded_white_space = record_white_space_of_nodes(end_block_children);
        values = record_the_values_of_nodes(end_block_children);

        // 4. While end block has children, append the first child of end block to start block, preserving ranges.
        auto new_position = start_block->length();
        for (auto child : end_block_children)
            DOM::RustFFI::rust_editing_move_node_preserving_ranges(&*child, &*start_block, new_position++);

        // 5. While end block has no children, let parent be the parent of end block, then remove end block from parent,
        //    then set end block to parent.
        while (end_block->parent() && !end_block->has_children()) {
            GC::Ptr<DOM::Node> parent = end_block->parent();
            DOM::RustFFI::rust_editing_remove_node(&*end_block);
            end_block = parent;
        }
    }

    // 36. Let ancestor be start block.
    auto ancestor = start_block;

    // 37. While ancestor has an inclusive ancestor ol in the same editing host whose nextSibling is also an ol in the
    //     same editing host, or an inclusive ancestor ul in the same editing host whose nextSibling is also a ul in the
    //     same editing host:
    while (true) {
        bool has_valid_ol_or_ul_ancestor = false;
        ancestor->for_each_inclusive_ancestor([&](GC::Ref<DOM::Node> inclusive_ancestor) {
            if (inclusive_ancestor->next_sibling() && DOM::RustFFI::rust_editing_is_in_same_editing_host(&*ancestor, &*inclusive_ancestor)
                && DOM::RustFFI::rust_editing_is_in_same_editing_host(&*inclusive_ancestor, &*inclusive_ancestor->next_sibling())
                && ((is<HTML::HTMLOListElement>(*inclusive_ancestor) && is<HTML::HTMLOListElement>(*inclusive_ancestor->next_sibling()))
                    || (is<HTML::HTMLUListElement>(*inclusive_ancestor) && is<HTML::HTMLUListElement>(*inclusive_ancestor->next_sibling())))) {
                has_valid_ol_or_ul_ancestor = true;
                return IterationDecision::Break;
            }
            return IterationDecision::Continue;
        });
        if (!has_valid_ol_or_ul_ancestor)
            break;

        // 1. While ancestor and its nextSibling are not both ols in the same editing host, and are also not both uls in
        //    the same editing host, set ancestor to its parent.
        while (ancestor->parent()) {
            if (ancestor->next_sibling() && DOM::RustFFI::rust_editing_is_in_same_editing_host(&*ancestor, &*ancestor->next_sibling())) {
                if (is<HTML::HTMLOListElement>(*ancestor) && is<HTML::HTMLOListElement>(*ancestor->next_sibling()))
                    break;
                if (is<HTML::HTMLUListElement>(*ancestor) && is<HTML::HTMLUListElement>(*ancestor->next_sibling()))
                    break;
            }
            ancestor = ancestor->parent();
        }

        // 2. While ancestor's nextSibling has children, append ancestor's nextSibling's firstChild as the last child of
        //    ancestor, preserving ranges.
        auto new_position = ancestor->length();
        while (ancestor->next_sibling()->has_children())
            DOM::RustFFI::rust_editing_move_node_preserving_ranges(&*ancestor->next_sibling()->first_child(), &*ancestor, new_position++);

        // 3. Remove ancestor's nextSibling from its parent.
        DOM::RustFFI::rust_editing_remove_node(&*ancestor->next_sibling());
    }

    // 38. Restore the values from values.
    restore_the_values_of_nodes(values);
    if (!recorded_white_space.is_empty())
        restore_white_space_of_nodes(recorded_white_space);

    // 39. If start block has no children, call createElement("br") on the context object and append the result as the
    //     last child of start block.
    if (!start_block->has_children())
        DOM::RustFFI::rust_editing_append_node(MUST(DOM::create_element(document, HTML::TagNames::br, Namespace::HTML)).ptr(), &*start_block);

    // 40. Remove extraneous line breaks at the end of start block.
    DOM::RustFFI::rust_editing_remove_extraneous_line_breaks(&*start_block, DOM::RustFFI::ExtraneousLineBreaks::AtTheEndOf);

    // 41. Restore states and values from overrides.
    restore_states_and_values(document, overrides);
}

Optional<Utf16String> effective_command_value(GC::Ptr<DOM::Node> node, Utf16FlyString const& command)
{
    VERIFY(node);
    auto value = DOM::RustFFI::rust_editing_effective_command_value(node.ptr(), command.raw_identity());
    return value ? Utf16String::adopt_raw(value) : Optional<Utf16String> {};
}

// https://w3c.github.io/editing/docs/execCommand/#formattable-block-name
Optional<Utf16FlyString const&> formattable_block_name_from_utf16(Utf16View local_name)
{
    // A formattable block name is "address", "dd", "div", "dt", "h1", "h2", "h3", "h4", "h5", "h6", "p", or "pre".
    if (local_name == "address"sv)
        return HTML::TagNames::address;
    if (local_name == "dd"sv)
        return HTML::TagNames::dd;
    if (local_name == "div"sv)
        return HTML::TagNames::div;
    if (local_name == "dt"sv)
        return HTML::TagNames::dt;
    if (local_name == "h1"sv)
        return HTML::TagNames::h1;
    if (local_name == "h2"sv)
        return HTML::TagNames::h2;
    if (local_name == "h3"sv)
        return HTML::TagNames::h3;
    if (local_name == "h4"sv)
        return HTML::TagNames::h4;
    if (local_name == "h5"sv)
        return HTML::TagNames::h5;
    if (local_name == "h6"sv)
        return HTML::TagNames::h6;
    if (local_name == "p"sv)
        return HTML::TagNames::p;
    if (local_name == "pre"sv)
        return HTML::TagNames::pre;

    // NB: See the INTEROP note at DOM::RustFFI::rust_editing_local_name_is(.raw_identity(), DOM::RustFFI::LocalNameQuestion::IsFormattableBlockName).
    for (auto const* name : { &HTML::TagNames::article, &HTML::TagNames::aside, &HTML::TagNames::blockquote,
             &HTML::TagNames::footer, &HTML::TagNames::header, &HTML::TagNames::hgroup, &HTML::TagNames::main,
             &HTML::TagNames::nav, &HTML::TagNames::section }) {
        if (local_name == name->view())
            return *name;
    }
    return {};
}

// https://w3c.github.io/editing/docs/execCommand/#record-current-overrides
Vector<RecordedOverride> record_current_overrides(DOM::Document const& document)
{
    // 1. Let overrides be a list of (string, string or boolean) ordered pairs, initially empty.
    Vector<RecordedOverride> overrides;

    // 2. If there is a value override for "createLink", add ("createLink", value override for "createLink") to
    //    overrides.
    if (auto override = document.command_value_override(CommandNames::createLink); override.has_value())
        overrides.empend(CommandNames::createLink, Utf16String::from_utf16(override.release_value()));

    // 3. For each command in the list "bold", "italic", "strikethrough", "subscript", "superscript", "underline", in
    //    order: if there is a state override for command, add (command, command's state override) to overrides.
    // INTEROP: Preserve the order in which inline styles were enabled so reconstructed typing style has the same nesting.
    for (auto const& entry : document.command_state_overrides())
        overrides.empend(entry.key, entry.value);

    // 4. For each command in the list "fontName", "fontSize", "foreColor", "hiliteColor", in order: if there is a value
    //    override for command, add (command, command's value override) to overrides.
    for (auto const& command : { CommandNames::fontName, CommandNames::fontSize, CommandNames::foreColor,
             CommandNames::hiliteColor }) {
        if (auto override = document.command_value_override(command); override.has_value())
            overrides.empend(command, Utf16String::from_utf16(override.release_value()));
    }

    // 5. Return overrides.
    return overrides;
}

// https://w3c.github.io/editing/docs/execCommand/#record-current-states-and-values
Vector<RecordedOverride> record_current_states_and_values(DOM::Document const& document)
{
    // 1. Let overrides be a list of (string, string or boolean) ordered pairs, initially empty.
    Vector<RecordedOverride> overrides;

    // 2. Let node be the first formattable node effectively contained in the active range, or null if there is none.
    auto range = active_range(document);
    GC::Ptr<DOM::Node> node = range ? DOM::RustFFI::rust_editing_next_node_effectively_contained(range.ptr(), nullptr, nullptr, DOM::RustFFI::EffectivelyContainedFilter::Formattable) : nullptr;

    // 3. If node is null, return overrides.
    if (!node)
        return overrides;

    // 4. Add ("createLink", node's effective command value for "createLink") to overrides.
    auto effective_value = effective_command_value(node, CommandNames::createLink);
    if (effective_value.has_value())
        overrides.empend(CommandNames::createLink, effective_value.release_value());

    // 5. For each command in the list "bold", "italic", "strikethrough", "subscript", "superscript", "underline", in
    //    order: if node's effective command value for command is one of its inline command activated values, add
    //    (command, true) to overrides, and otherwise add (command, false) to overrides.
    for (auto const& command : { CommandNames::bold, CommandNames::italic, CommandNames::strikethrough,
             CommandNames::subscript, CommandNames::superscript, CommandNames::underline }) {
        effective_value = effective_command_value(node, command);
        auto& inline_activated_values = find_command_definition(command)->inline_activated_values;
        overrides.empend(command, effective_value.has_value() && inline_activated_values.contains_slow(*effective_value));
    }

    // 6. For each command in the list "fontName", "foreColor", "hiliteColor", in order: add (command, command's value)
    //    to overrides.
    for (auto const& command : { CommandNames::fontName, CommandNames::foreColor, CommandNames::hiliteColor })
        overrides.empend(command, MUST(node->document().query_command_value(command)));

    // 7. Add ("fontSize", node's effective command value for "fontSize") to overrides.
    effective_value = effective_command_value(node, CommandNames::fontSize);
    if (effective_value.has_value())
        overrides.empend(CommandNames::fontSize, effective_value.release_value());

    // 8. Return overrides.
    return overrides;
}

// https://w3c.github.io/editing/docs/execCommand/#restore-states-and-values
void restore_states_and_values(DOM::Document& document, Vector<RecordedOverride> const& overrides)
{
    // 1. Let node be the first formattable node effectively contained in the active range, or null if there is none.
    auto range = active_range(document);
    GC::Ptr<DOM::Node> node = range ? DOM::RustFFI::rust_editing_next_node_effectively_contained(range.ptr(), nullptr, nullptr, DOM::RustFFI::EffectivelyContainedFilter::Formattable) : nullptr;

    // 2. If node is not null,
    if (node) {
        auto effective_font_size_is_loosely_equivalent = [&](Utf16String const& value) {
            auto effective_value = effective_command_value(node, CommandNames::fontSize);
            return DOM::RustFFI::rust_editing_values_are_loosely_equivalent(CommandNames::fontSize.raw_identity(),
                effective_value.has_value() ? effective_value->raw_identity() : 0, value.raw_identity(), node.ptr());
        };

        // INTEROP: Applying a state wraps the previously styled content. Reconstruct the innermost state first so
        //          earlier enabled styles remain outside later ones, while font values keep their existing order.
        Vector<RecordedOverride, 6> state_overrides;
        for (auto const& override : overrides) {
            if (override.value.has<bool>())
                state_overrides.append(override);
        }
        auto remaining_state_overrides = state_overrides.size();

        // then for each (command, override) pair in overrides, in order:
        for (auto override : overrides) {
            if (override.value.has<bool>())
                override = state_overrides[--remaining_state_overrides];

            // 1. If override is a boolean, and queryCommandState(command) returns something different from override,
            //    take the action for command, with value equal to the empty string.
            if (override.value.has<bool>() && MUST(document.query_command_state(override.command)) != override.value.get<bool>()) {
                take_the_action_for_command(document, override.command, {});
            }

            // 2. Otherwise, if override is a string, and command is neither "createLink" nor "fontSize", and
            //    queryCommandValue(command) returns something not equivalent to override, take the action for command,
            //    with value equal to override.
            else if (override.value.has<Utf16String>() && !override.command.is_one_of(CommandNames::createLink, CommandNames::fontSize)
                && MUST(document.query_command_value(override.command)) != override.value.get<Utf16String>()) {
                take_the_action_for_command(document, override.command, override.value.get<Utf16String>());
            }

            // 3. Otherwise, if override is a string; and command is "createLink"; and either there is a value override
            //    for "createLink" that is not equal to override, or there is no value override for "createLink" and
            //    node's effective command value for "createLink" is not equal to override: take the action for
            //    "createLink", with value equal to override.
            else if (auto value_override = document.command_value_override(CommandNames::createLink);
                override.value.has<Utf16String>() && override.command == CommandNames::createLink
                && ((value_override.has_value() && value_override.value() != override.value.get<Utf16String>())
                    || (!value_override.has_value()
                        && effective_command_value(node, CommandNames::createLink) != override.value.get<Utf16String>()))) {
                take_the_action_for_command(document, CommandNames::createLink, override.value.get<Utf16String>());
            }

            // 4. Otherwise, if override is a string; and command is "fontSize"; and either there is a value override
            //    for "fontSize" that is not equal to override, or there is no value override for "fontSize" and node's
            //    effective command value for "fontSize" is not loosely equivalent to override:
            else if (auto value_override = document.command_value_override(CommandNames::fontSize);
                override.value.has<Utf16String>() && override.command == CommandNames::fontSize
                && ((value_override.has_value() && value_override.value() != override.value.get<Utf16String>())
                    || (!value_override.has_value()
                        && !effective_font_size_is_loosely_equivalent(override.value.get<Utf16String>())))) {
                // 1. Convert override to an integer number of pixels, and set override to the legacy font size for the
                //    result.
                override.value = Utf16String::adopt_raw(DOM::RustFFI::rust_editing_legacy_font_size(move(override.value.get<Utf16String>()).into_raw(), node.ptr()));

                // 2. Take the action for "fontSize", with value equal to override.
                take_the_action_for_command(document, CommandNames::fontSize, override.value.get<Utf16String>());
            }

            // 5. Otherwise, continue this loop from the beginning.
            else {
                continue;
            }

            // 6. Set node to the first formattable node effectively contained in the active range, if there is one.
            if (GC::Ptr<DOM::Node> new_formattable_node = active_range(document) ? DOM::RustFFI::rust_editing_next_node_effectively_contained(active_range(document).ptr(), nullptr, nullptr, DOM::RustFFI::EffectivelyContainedFilter::Formattable) : nullptr)
                node = new_formattable_node;
        }
    }

    // 3. Otherwise, for each (command, override) pair in overrides, in order:
    else {
        for (auto const& override : overrides) {
            // 1. If override is a boolean, set the state override for command to override.
            // 2. If override is a string, set the value override for command to override.
            override.value.visit(
                [&](bool value) { document.set_command_state_override(override.command, value); },
                [&](Utf16String const& value) { document.set_command_value_override(override.command, value); });
        }
    }
}

// https://w3c.github.io/editing/docs/execCommand/#record-the-values
RecordedNodeValues record_the_values_of_nodes(Vector<GC::Ref<DOM::Node>> const& node_list)
{
    RecordedNodeValues recorded;
    recorded.nodes.extend(node_list);
    Vector<size_t> values;
    values.resize(node_list.size() * 9);
    DOM::RustFFI::rust_editing_record_the_values_of_nodes(node_list.data(), node_list.size(), values.data());
    recorded.values.ensure_capacity(values.size());
    for (auto value : values)
        recorded.values.unchecked_append(value ? Utf16String::adopt_raw(value) : Optional<Utf16String> {});
    return recorded;
}

// https://w3c.github.io/editing/docs/execCommand/#restore-the-values
void restore_the_values_of_nodes(RecordedNodeValues const& recorded)
{
    Vector<size_t> values;
    values.ensure_capacity(recorded.values.size());
    for (auto const& value : recorded.values)
        values.unchecked_append(value.has_value() ? value->raw_identity() : 0);
    DOM::RustFFI::rust_editing_restore_the_values_of_nodes(recorded.nodes.data(), recorded.nodes.size(), values.data());
}

void for_each_node_effectively_contained_in_range(GC::Ptr<DOM::Range> range, DOM::RustFFI::EffectivelyContainedFilter filter, Function<TraversalDecision(GC::Ref<DOM::Node>)> callback)
{
    if (!range)
        return;
    GC::Ref<DOM::Node> root = *DOM::RustFFI::rust_editing_effectively_contained_traversal_root(range.ptr());
    for (GC::Ptr<DOM::Node> node = DOM::RustFFI::rust_editing_next_node_effectively_contained(range.ptr(), root.ptr(), nullptr, filter); node;
        node = DOM::RustFFI::rust_editing_next_node_effectively_contained(range.ptr(), root.ptr(), node.ptr(), filter)) {
        if (callback(*node) == TraversalDecision::Break)
            return;
    }
}

// https://drafts.csswg.org/css-color/#parse-a-css-color-value
// NB: A system color or currentColor resolves to its value at context, if given.
Optional<Color> parse_a_css_color(Utf16View value, GC::Ptr<DOM::Node const> context)
{
    auto color = parse_css_value(CSS::Parser::ParsingParams {}, value, CSS::PropertyID::Color);
    if (!color || !color->has_color())
        return {};
    CSS::ColorResolutionStyle resolution_style;
    if (context) {
        GC::Ptr<DOM::Element const> element = is<DOM::Element>(*context) ? static_cast<DOM::Element const*>(context.ptr()) : context->parent_element();
        if (element)
            resolution_style = CSS::ColorResolutionStyle::for_element(DOM::AbstractElement { *element });
    }
    return color->to_color(resolution_style);
}

Array<Utf16View, 7> named_font_sizes()
{
    return { "x-small"sv, "small"sv, "medium"sv, "large"sv, "x-large"sv, "xx-large"sv, "xxx-large"sv };
}

Optional<CSS::Display> resolved_display(GC::Ref<DOM::Node> node)
{
    auto resolved_property = resolved_value(node, CSS::PropertyID::Display);
    if (!resolved_property || !resolved_property->is_display())
        return {};
    return resolved_property->as_display().display();
}

Optional<CSS::Keyword> resolved_keyword(GC::Ref<DOM::Node> node, CSS::PropertyID property_id)
{
    auto resolved_property = resolved_value(node, property_id);
    if (!resolved_property || !resolved_property->is_keyword())
        return {};
    return resolved_property->as_keyword().keyword();
}

RefPtr<CSS::StyleValue const> resolved_value(GC::Ref<DOM::Node> node, CSS::PropertyID property_id)
{
    // Find the nearest inclusive ancestor of node that is an Element. This allows for passing in a DOM::Text node.
    GC::Ptr<DOM::Node> element = node;
    while (element && !is<DOM::Element>(*element))
        element = element->parent();
    if (!element)
        return {};
    DOM::AbstractElement abstract_element { static_cast<DOM::Element&>(*element) };

    // OPTIMIZATION: For properties whose resolved value is the plain computed value, read it straight off the element's
    // computed style — instead of materializing a whole resolved-style declaration just to extract a single property.
    if (auto fast_value = CSS::CSSStyleProperties::resolved_value_read_from_computed_style(abstract_element, property_id); fast_value.has_value())
        return fast_value.release_value();

    // Retrieve resolved style value
    auto resolved_css_style_declaration = CSS::CSSStyleProperties::create_resolved_style(abstract_element);
    auto optional_style_property = resolved_css_style_declaration->get_property(property_id);
    if (!optional_style_property.has_value())
        return {};
    return optional_style_property.value().value;
}

void take_the_action_for_command(DOM::Document& document, Utf16FlyString const& command, Utf16View value)
{
    auto const& command_definition = find_command_definition(command);

    // https://w3c.github.io/editing/docs/execCommand/#preserves-overrides
    // If a command preserves overrides, then before taking its action, the user agent must record current overrides.
    Vector<RecordedOverride> overrides;
    if (command_definition->preserves_overrides)
        overrides = record_current_overrides(document);

    command_definition->action(document, value);

    // After taking the action, if the active range is collapsed, it must restore states and values from the recorded
    // list.
    if (!overrides.is_empty()) {
        if (auto range = active_range(document); range && range->collapsed())
            restore_states_and_values(document, overrides);
    }
}

// Where the user's caret is in text: The focused text control's selection end, or else the selection's focus.
Optional<CaretTextPosition> caret_text_position(DOM::Document& document)
{
    auto focused = document.focused_area();
    if (auto* text_control = as_if<HTML::FormAssociatedTextControlElement>(focused.ptr())) {
        auto text = text_control->form_associated_element_to_text_node();
        if (!text)
            return {};
        auto offset = min<size_t>(text_control->selection_end(), text->length_in_utf16_code_units());
        return CaretTextPosition { *text, offset, text_control->selection_start() == text_control->selection_end() };
    }
    auto selection = document.get_selection();
    if (!selection)
        return {};
    auto* text = as_if<DOM::Text>(selection->focus_node().ptr());
    if (!text)
        return {};
    return CaretTextPosition { *text, selection->focus_offset(), selection->is_collapsed() };
}

}
