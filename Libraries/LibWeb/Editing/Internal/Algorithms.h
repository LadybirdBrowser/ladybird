/*
 * Copyright (c) 2024-2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16FlyString.h>
#include <AK/Vector.h>
#include <LibGC/RootVector.h>
#include <LibGfx/Color.h>
#include <LibWeb/DOM/Range.h>
#include <LibWeb/Forward.h>
#include <LibWeb/Selection/Selection.h>

namespace Web::Editing {

// The values that "record the values" records for a list of nodes, nine for each node, which the editing algorithms in
// Rust record and restore.
// https://w3c.github.io/editing/docs/execCommand/#record-the-values
struct RecordedNodeValues {
    GC::RootVector<GC::Ref<DOM::Node>> nodes;
    Vector<Optional<Utf16String>> values;
};

// https://w3c.github.io/editing/docs/execCommand/#record-current-states-and-values
struct RecordedOverride {
    Utf16FlyString command;
    Variant<Utf16String, bool> value;
};

using Selection::Selection;

inline DOM::BoundaryPoint equivalent_point(DOM::BoundaryPoint point, DOM::RustFFI::EquivalentPoint which)
{
    DOM::RustFFI::EditingBoundaryPoint result {};
    DOM::RustFFI::rust_editing_equivalent_point(point.node.ptr(), point.offset, which, &result);
    return { *result.node, result.offset };
}

inline DOM::BoundaryPoint end_boundary_of_node(DOM::Node& node)
{
    DOM::RustFFI::EditingBoundaryPoint result {};
    DOM::RustFFI::rust_editing_end_boundary_of_node(&node, &result);
    return { *result.node, result.offset };
}

inline void canonicalize_whitespace(DOM::BoundaryPoint point, DOM::RustFFI::CanonicalizeWhitespaceMode mode)
{
    DOM::RustFFI::rust_editing_canonicalize_whitespace(point.node.ptr(), point.offset, mode);
}

// Below algorithms are specified here:
// https://w3c.github.io/editing/docs/execCommand/#assorted-common-algorithms

GC::Ptr<DOM::Range> active_range(DOM::Document const&);
void autolink(DOM::BoundaryPoint);
void canonicalize_collapsed_selection_for_editing(Selection&);
bool white_space_is_from_default_style(GC::Ref<DOM::Node>);
Optional<Utf16String> effective_command_value(GC::Ptr<DOM::Node>, Utf16FlyString const& command);
void delete_the_selection(Selection&, bool block_merging = true, bool strip_wrappers = true, Selection::Direction = Selection::Direction::Forwards);
struct CaretTextPosition {
    GC::Ref<DOM::Text> text;
    size_t offset { 0 };
    bool is_collapsed { false };
};
Optional<CaretTextPosition> caret_text_position(DOM::Document&);
Optional<Utf16FlyString const&> formattable_block_name_from_utf16(Utf16View);
Vector<RecordedOverride> record_current_overrides(DOM::Document const&);
void restore_overrides_that_add_formatting(DOM::Document&, Vector<RecordedOverride> const&);
Vector<RecordedOverride> record_current_states_and_values(DOM::Document const&);
RecordedNodeValues record_the_values_of_nodes(Vector<GC::Ref<DOM::Node>> const&);
void restore_states_and_values(DOM::Document&, Vector<RecordedOverride> const&);
void restore_the_values_of_nodes(RecordedNodeValues const&);

// Utility methods:

void for_each_node_effectively_contained_in_range(GC::Ptr<DOM::Range>, DOM::RustFFI::EffectivelyContainedFilter, Function<TraversalDecision(GC::Ref<DOM::Node>)>);
Array<Utf16View, 7> named_font_sizes();
Optional<Color> parse_a_css_color(Utf16View, GC::Ptr<DOM::Node const> context = {});
Optional<CSS::Display> resolved_display(GC::Ref<DOM::Node>);
Optional<CSS::Keyword> resolved_keyword(GC::Ref<DOM::Node>, CSS::PropertyID);
RefPtr<CSS::StyleValue const> resolved_value(GC::Ref<DOM::Node>, CSS::PropertyID);
void take_the_action_for_command(DOM::Document&, Utf16FlyString const&, Utf16View);

}
