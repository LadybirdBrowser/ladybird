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
#include <LibWeb/Editing/Internal/Algorithms.h>
#include <LibWeb/HTML/FormAssociatedElement.h>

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
