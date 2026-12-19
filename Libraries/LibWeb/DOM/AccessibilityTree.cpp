/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Layout/RenderDocument.h>
#include <LibWebCommon/WebView/AccessibilityNodeData.h>

namespace Web::DOM {

// NB: libweb_rust builds the accessibility tree, see Rust/src/html/accessibility_tree.rs. This turns the nodes it hands
//     over into the IPC type.
struct AccessibilityNodeDataSink {
    Document::AccessibilityTreeChange change;
    Vector<WebView::AccessibilityShared<WebView::AccessibilityTextStyle>> text_styles;
};

static_assert(to_underlying(WebView::AccessibilityNodeData::CheckedState::NotApplicable) == RustFFI::CHECKED_STATE_NOT_APPLICABLE);
static_assert(to_underlying(WebView::AccessibilityNodeData::CheckedState::Unchecked) == RustFFI::CHECKED_STATE_UNCHECKED);
static_assert(to_underlying(WebView::AccessibilityNodeData::CheckedState::Checked) == RustFFI::CHECKED_STATE_CHECKED);
static_assert(to_underlying(WebView::AccessibilityNodeData::CheckedState::Mixed) == RustFFI::CHECKED_STATE_MIXED);
static_assert(to_underlying(WebView::AccessibilityNodeData::ExpandedState::NotApplicable) == RustFFI::EXPANDED_STATE_NOT_APPLICABLE);
static_assert(to_underlying(WebView::AccessibilityNodeData::ExpandedState::Collapsed) == RustFFI::EXPANDED_STATE_COLLAPSED);
static_assert(to_underlying(WebView::AccessibilityNodeData::ExpandedState::Expanded) == RustFFI::EXPANDED_STATE_EXPANDED);
static_assert(to_underlying(WebView::AccessibilityNodeData::PressedState::NotApplicable) == RustFFI::PRESSED_STATE_NOT_APPLICABLE);
static_assert(to_underlying(WebView::AccessibilityNodeData::PressedState::NotPressed) == RustFFI::PRESSED_STATE_NOT_PRESSED);
static_assert(to_underlying(WebView::AccessibilityNodeData::PressedState::Pressed) == RustFFI::PRESSED_STATE_PRESSED);
static_assert(to_underlying(WebView::AccessibilityNodeData::PressedState::Mixed) == RustFFI::PRESSED_STATE_MIXED);

static String to_string(size_t raw)
{
    return Utf16String::from_raw(raw).to_utf8();
}

static String to_string(ReadonlyBytes bytes)
{
    return MUST(String::from_utf8(StringView { bytes }));
}

static Optional<double> to_optional(double const* value)
{
    return value ? Optional<double> { *value } : OptionalNone {};
}

static void copy_details(WebView::AccessibilityNodeDetails& details, RustFFI::AccessibilityDetailsFields const& fields)
{
    details.description = to_string(fields.description);
    details.value = to_string(fields.value);
    details.url = to_string(fields.url);
    details.language = to_string(fields.language);
    details.live = to_string(fields.live);
    details.keybinding = to_string(fields.keybinding);
    details.table_summary = to_string(fields.table_summary);
    details.column_span = fields.column_span;
    details.row_span = fields.row_span;
    details.cell_column_index = fields.cell_column_index;
    details.table_row_index = fields.table_row_index;
    details.table_row_count = fields.table_row_count;
    details.table_column_count = fields.table_column_count;
    details.table_caption_id = fields.table_caption_id;
    details.column_header_ids.append(fields.column_header_ids.data(), fields.column_header_ids.size());
    details.row_header_ids.append(fields.row_header_ids.data(), fields.row_header_ids.size());
    details.value_numeric = to_optional(fields.value_numeric);
    details.value_minimum = to_optional(fields.value_minimum);
    details.value_maximum = to_optional(fields.value_maximum);
    details.value_step = to_optional(fields.value_step);
}

static void append_node(void* raw_sink, RustFFI::AccessibilityNodeFields const* fields)
{
    auto& sink = *static_cast<AccessibilityNodeDataSink*>(raw_sink);
    WebView::AccessibilityNodeData node;
    node.id = fields->id;
    node.parent_id = fields->parent_id;
    node.child_ids.append(fields->child_ids.data(), fields->child_ids.size());
    node.role = Utf16FlyString::from_utf8(StringView { fields->role });
    node.name = to_string(fields->name);
    node.display = Utf16FlyString::from_raw(fields->display);
    node.bounds = { fields->bounds.x, fields->bounds.y, fields->bounds.width, fields->bounds.height };
    node.heading_level = fields->heading_level;
    node.hierarchical_level = fields->hierarchical_level;
    node.caret_offset = fields->caret_offset;
    node.selection_start = fields->selection_start;
    node.selection_end = fields->selection_end;
    node.checked_state = static_cast<WebView::AccessibilityNodeData::CheckedState>(fields->checked_state);
    node.expanded_state = static_cast<WebView::AccessibilityNodeData::ExpandedState>(fields->expanded_state);
    node.pressed_state = static_cast<WebView::AccessibilityNodeData::PressedState>(fields->pressed_state);
    node.is_focused = fields->is_focused;
    node.is_disabled = fields->is_disabled;
    node.has_click_listener = fields->has_click_listener;
    node.is_selected = fields->is_selected;
    node.is_editable = fields->is_editable;
    node.is_multi_line = fields->is_multi_line;
    node.is_password = fields->is_password;
    node.is_read_only = fields->is_read_only;
    node.is_required = fields->is_required;
    node.is_invalid = fields->is_invalid;
    node.is_multi_selectable = fields->is_multi_selectable;
    if (fields->details)
        copy_details(node.details.ensure(), *fields->details);
    if (fields->has_text_control_selection) {
        auto& details = node.details.ensure();
        details.text_control_selection_utf16 = WebView::AccessibilityTextRange { fields->text_control_start_utf16, fields->text_control_end_utf16 };
        details.text_control_origin = { fields->text_control_origin_x, fields->text_control_origin_y };
    }
    if (auto const* style = fields->new_text_style) {
        VERIFY(fields->text_style_index == sink.text_styles.size());
        sink.text_styles.empend();
        sink.text_styles.last().set({
            .font_family = to_string(style->font_family),
            .font_size = to_string(style->font_size),
            .font_weight = to_string(style->font_weight),
            .font_style = to_string(style->font_style),
            .color = to_string(style->color),
            .background_color = to_string(style->background_color),
            .text_decoration = to_string(style->text_decoration),
        });
    }
    if (fields->text_style_index != RustFFI::ACCESSIBILITY_TEXT_STYLE_NONE)
        node.text_style = sink.text_styles[fields->text_style_index];
    if (!fields->text_geometry.is_empty()) {
        auto& geometry = node.text_geometry.ensure();
        geometry.data.append(fields->text_geometry.data(), fields->text_geometry.size());
        geometry.line_end_x.append(fields->text_geometry_line_end_x.data(), fields->text_geometry_line_end_x.size());
    }
    sink.change.nodes.append(move(node));
}

Utf16String Document::dump_accessibility_tree_as_json()
{
    update_layout(UpdateLayoutReason::InspectAccessibilityTree);
    Layout::ForcedReadScope read { *this };
    return Utf16String::adopt_raw(RustFFI::rust_accessibility_tree_as_json(this));
}

bool Document::accessibility_tree_includes_element(Element& element)
{
    update_layout(UpdateLayoutReason::InspectAccessibilityTree);
    Layout::ForcedReadScope read { *this };
    return RustFFI::rust_accessibility_tree_includes_element(&element);
}

Vector<WebView::AccessibilityNodeData> Document::build_accessibility_node_data()
{
    Layout::ForcedReadScope read { *this };
    AccessibilityNodeDataSink sink;
    RustFFI::rust_accessibility_tree_build_node_data(this, &sink, append_node);
    return move(sink.change.nodes);
}

Document::AccessibilityTreeChange Document::build_accessibility_tree_change(bool whole_tree)
{
    Layout::ForcedReadScope read { *this };
    AccessibilityNodeDataSink sink;
    sink.change.is_whole_tree = RustFFI::rust_accessibility_tree_build_change(this, whole_tree, &sink, append_node,
        [](void* raw_sink, ReadonlySpan<i64> removed_ids) { static_cast<AccessibilityNodeDataSink*>(raw_sink)->change.removed_ids.append(removed_ids.data(), removed_ids.size()); });
    return move(sink.change);
}

}
