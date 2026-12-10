/*
 * Copyright (c) 2024-2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/CSSStyleProperties.h>
#include <LibWeb/CSS/StyleValues/DisplayStyleValue.h>
#include <LibWeb/CSS/StyleValues/KeywordStyleValue.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/Range.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/Editing/CommandNames.h>
#include <LibWeb/Editing/Commands.h>
#include <LibWeb/Editing/Internal/Algorithms.h>
#include <LibWeb/HTML/FormAssociatedElement.h>
#include <LibWeb/HTML/HTMLAnchorElement.h>
#include <LibWeb/Layout/Node.h>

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
    RecordedOverrides overrides { document };
    MUST(selection.collapse(canonical_location.node, canonical_location.offset));
    overrides.restore(document, DOM::RustFFI::RestoreOverrides::ThoseThatAddFormatting);
}

// https://w3c.github.io/editing/docs/execCommand/#record-current-overrides
RecordedOverrides::RecordedOverrides(DOM::Document& document)
    : count(document.has_command_overrides() ? DOM::RustFFI::rust_editing_record_overrides(&document, entries.data()) : 0)
{
}

RecordedOverrides::~RecordedOverrides()
{
    for (size_t index = 0; index < count; ++index) {
        if (entries[index].kind == 2)
            (void)Utf16String::adopt_raw(entries[index].value);
    }
}

// https://w3c.github.io/editing/docs/execCommand/#restore-states-and-values
void RecordedOverrides::restore(DOM::Document& document, DOM::RustFFI::RestoreOverrides restore) const
{
    // OPTIMIZATION: Restoring no overrides does nothing.
    if (count == 0)
        return;
    DOM::RustFFI::rust_editing_restore_overrides(&document, restore, entries.data(), count);
}

void RecordedOverrides::unset_link_overrides(DOM::Document& document)
{
    // OPTIMIZATION: Without overrides, there are no link overrides to unset.
    if (!document.has_command_overrides() && count == 0)
        return;
    DOM::RustFFI::rust_editing_unset_link_overrides(&document, entries.data(), &count);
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
    Optional<RecordedOverrides> overrides;
    if (command_definition->preserves_overrides)
        overrides.emplace(document);

    command_definition->action(document, value);

    // After taking the action, if the active range is collapsed, it must restore states and values from the recorded
    // list.
    if (overrides.has_value() && !overrides->is_empty()) {
        if (auto range = active_range(document); range && range->collapsed())
            overrides->restore(document, DOM::RustFFI::RestoreOverrides::StatesAndValues);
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
