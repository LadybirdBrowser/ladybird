/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGfx/Font/Font.h>
#include <LibWeb/DOM/AccessibilityChangeTracker.h>
#include <LibWeb/DOM/AccessibilityTree.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Layout/RenderDocument.h>
#include <LibWeb/Page/Page.h>
#include <LibWebCommon/WebView/AccessibilityNodeData.h>

namespace Web::DOM {

// Where libweb_rust puts the data of the nodes of an accessibility tree it builds: the node it fills in, and the list
// that takes each node once it is done.
struct AccessibilityNodeDataSink {
    GC::Ref<Document const> document;
    Vector<WebView::AccessibilityNodeData>& out;
    AccessibilityChangeTracker* tracker { nullptr };
    bool keeps_records { false };
    WebView::AccessibilityNodeData node;
};

static_assert(sizeof(Gfx::IntPoint) == 2 * sizeof(i32));

static String to_utf8(size_t raw)
{
    if (!raw)
        return {};
    return Utf16String::adopt_raw(raw).to_utf8();
}

static Utf16FlyString to_fly_string(size_t raw)
{
    if (!raw)
        return {};
    return Utf16FlyString::adopt_raw(raw);
}

static Document::CachedTextGeometry::Source text_geometry_source(RustFFI::TextGeometrySource const& source)
{
    return { static_cast<Layout::RustFFI::InlineContent const*>(source.line_content), source.x, source.y };
}

static AccessibilityNodeDataSink& sink_of(void* sink)
{
    return *static_cast<AccessibilityNodeDataSink*>(sink);
}

static RustFFI::AccessibilityTreeCallbacks const s_callbacks {
    .update_layout_if_known_stale = [](Node const* node) {
        auto& document = const_cast<Document&>(as<Document>(*node));
        if (!document.layout_is_known_stale())
            return false;
        document.update_layout(UpdateLayoutReason::InspectAccessibilityTree);
        return true; },
    .begin_node = [](void* raw_sink, Node const* node, bool restore, bool* is_password) -> u64 {
        auto& sink = sink_of(raw_sink);
        sink.node = {};
        sink.node.id = static_cast<i64>(node->unique_id().value());
        u64 version = 0;
        if (restore)
            version = sink.document->restore_accessibility_record(*node, sink.node);
        *is_password = sink.node.is_password;
        return version;
    },
    .use_kept_text = [](void* raw_sink, Node const* element) {
        auto& sink = sink_of(raw_sink);
        if (!sink.keeps_records || sink.document->accessibility_caches_bypassed())
            return false;
        auto const* kept = sink.document->cached_accessible_text(as<Element>(*element));
        if (!kept)
            return false;
        sink.node.name = kept->name;
        if (!kept->description.is_empty())
            sink.node.details.ensure().description = kept->description;
        return true; },
    .set_text = [](void* raw_sink, Node const* element, size_t name, size_t description) {
        auto& sink = sink_of(raw_sink);
        Document::CachedAccessibleText text { to_utf8(name), to_utf8(description) };
        if (element && sink.keeps_records && !sink.document->accessibility_caches_bypassed())
            sink.document->cache_accessible_text(as<Element>(*element), text);
        sink.node.name = move(text.name);
        if (!text.description.is_empty())
            sink.node.details.ensure().description = move(text.description); },
    .set_fields = [](void* raw_sink, RustFFI::AccessibilityFields const* fields) {
        auto& node = sink_of(raw_sink).node;
        node.role = to_fly_string(fields->role);
        node.display = to_fly_string(fields->display);
        node.heading_level = fields->heading_level;
        node.hierarchical_level = fields->hierarchical_level;
        node.checked_state = static_cast<WebView::AccessibilityNodeData::CheckedState>(fields->checked_state);
        node.expanded_state = static_cast<WebView::AccessibilityNodeData::ExpandedState>(fields->expanded_state);
        node.pressed_state = static_cast<WebView::AccessibilityNodeData::PressedState>(fields->pressed_state);
        node.is_disabled = fields->is_disabled;
        node.is_selected = fields->is_selected;
        node.is_editable = fields->is_editable;
        node.is_multi_line = fields->is_multi_line;
        node.is_password = fields->is_password;
        node.is_read_only = fields->is_read_only;
        node.is_required = fields->is_required;
        node.is_invalid = fields->is_invalid;
        node.is_multi_selectable = fields->is_multi_selectable;
        auto const& from = fields->details;
        auto value = to_utf8(from.value);
        auto url = to_utf8(from.url);
        auto language = to_utf8(from.language);
        auto live = to_utf8(from.live);
        auto keybinding = to_utf8(from.keybinding);
        auto table_summary = to_utf8(from.table_summary);
        if (!fields->has_details)
            return;
        auto& details = node.details.ensure();
        details.value = move(value);
        details.url = move(url);
        details.language = move(language);
        details.live = move(live);
        details.keybinding = move(keybinding);
        details.table_summary = move(table_summary);
        details.column_span = from.column_span;
        details.row_span = from.row_span;
        details.cell_column_index = from.cell_column_index;
        details.table_row_index = from.table_row_index;
        details.table_row_count = from.table_row_count;
        details.table_column_count = from.table_column_count;
        details.table_caption_id = from.table_caption_id;
        details.column_header_ids.append(from.column_header_ids.data(), from.column_header_ids.size());
        details.row_header_ids.append(from.row_header_ids.data(), from.row_header_ids.size());
        auto optional = [](bool has_value, double value) -> Optional<double> {
            if (!has_value)
                return {};
            return value;
        };
        details.value_numeric = optional(from.has_value_numeric, from.value_numeric);
        details.value_minimum = optional(from.has_value_minimum, from.value_minimum);
        details.value_maximum = optional(from.has_value_maximum, from.value_maximum);
        details.value_step = optional(from.has_value_step, from.value_step); },
    .set_text_style = [](void* raw_sink, RustFFI::AccessibilityTextStyleFields const* fields) {
        auto& sink = sink_of(raw_sink);
        WebView::AccessibilityTextStyle text_style;
        if (fields->font)
            text_style.font_family = MUST(static_cast<Gfx::Font const*>(fields->font)->family().view().to_utf8());
        text_style.font_size = to_utf8(fields->font_size);
        text_style.font_weight = to_utf8(fields->font_weight);
        text_style.font_style = to_utf8(fields->font_style);
        text_style.color = to_utf8(fields->color);
        text_style.background_color = to_utf8(fields->background_color);
        text_style.text_decoration = to_utf8(fields->text_decoration);
        sink.node.text_style.set(move(text_style));
        sink.document->intern_accessibility_text_style(sink.node.text_style); },
    .set_text_geometry = [](void* raw_sink, RustFFI::AccessibilityTextGeometryFields const* fields) {
        ReadonlySpan<Gfx::IntPoint> character_offsets { reinterpret_cast<Gfx::IntPoint const*>(fields->character_offsets.data()), fields->character_offsets.size() / 2 };
        auto geometry = WebView::AccessibilityTextGeometry::create(character_offsets, fields->line_break_character_offsets, fields->line_tops, fields->line_heights);
        geometry.line_end_x.append(fields->line_end_x.data(), fields->line_end_x.size());
        sink_of(raw_sink).node.text_geometry.set(move(geometry)); },
    .reuse_text_geometry = [](void* raw_sink, Node const* text, RustFFI::TextGeometrySource const* sources, size_t count) -> u64 {
        auto& sink = sink_of(raw_sink);
        auto const* kept = sink.document->cached_text_geometry(*text);
        if (!kept || kept->sources.size() != count)
            return 0;
        for (size_t i = 0; i < count; ++i) {
            if (kept->sources[i] != text_geometry_source(sources[i]))
                return 0;
        }
        sink.node.text_geometry = kept->geometry;
        return kept->version;
    },
    .keep_text_geometry = [](void* raw_sink, Node const* text, RustFFI::TextGeometrySource const* sources, size_t count) -> u64 {
        auto& sink = sink_of(raw_sink);
        // NB: The kept geometry takes the references the sources hold, and shares the geometry with the node's data.
        Document::CachedTextGeometry geometry;
        geometry.sources.ensure_capacity(count);
        for (size_t i = 0; i < count; ++i)
            geometry.sources.unchecked_append(text_geometry_source(sources[i]));
        geometry.geometry = sink.node.text_geometry;
        return sink.document->cache_text_geometry(*text, move(geometry));
    },
    .keep_record = [](void* raw_sink, Node const* node) -> u64 {
        auto& sink = sink_of(raw_sink);
        return sink.document->cache_accessibility_record(*node, sink.node);
    },
    .end_node = [](void* raw_sink, RustFFI::AccessibilityNodeEnd const* end) {
        auto& sink = sink_of(raw_sink);
        auto& node = sink.node;
        node.parent_id = end->parent_id;
        node.bounds = { end->bounds_x, end->bounds_y, end->bounds_width, end->bounds_height };
        node.is_focused = end->is_focused;
        node.caret_offset = end->caret_offset;
        node.selection_start = end->selection_start;
        node.selection_end = end->selection_end;
        if (end->has_text_control_range) {
            auto& details = node.details.ensure();
            details.text_control_selection_utf16 = WebView::AccessibilityTextRange { end->text_control_start_utf16, end->text_control_end_utf16 };
            details.text_control_origin = { end->text_control_origin_x, end->text_control_origin_y };
        }
        node.child_ids.append(end->child_ids.data(), end->child_ids.size());
        Optional<u64> geometry_version;
        if (end->has_geometry_version)
            geometry_version = end->geometry_version;
        if (!sink.tracker || sink.tracker->note(node, end->record_version, geometry_version))
            sink.out.append(move(node)); },
};

Utf16String accessibility_tree_as_json(Document& document)
{
    document.update_layout(UpdateLayoutReason::InspectAccessibilityTree);
    Layout::ForcedReadScope read { document };
    AccessibleNameContext context { read, document };
    return Utf16String::adopt_raw(RustFFI::rust_accessibility_tree_as_json(&document, &context, &s_callbacks));
}

void build_accessibility_node_data(Document& document, Vector<WebView::AccessibilityNodeData>& out, AccessibilityChangeTracker* tracker)
{
    Layout::ForcedReadScope read { document };
    AccessibleNameContext context { read, document };
    AccessibilityNodeDataSink sink { document, out, tracker, document.page().accessibility_interested(), {} };
    RustFFI::rust_accessibility_tree_build_node_data(&document, &context, &s_callbacks, &sink, sink.keeps_records);
}

Document::CachedAccessibleText compute_accessible_text(Element const& element, Document const& document)
{
    Layout::ForcedReadScope read { document };
    AccessibleNameContext context { read, document };
    size_t name = 0;
    size_t description = 0;
    RustFFI::rust_accessibility_tree_accessible_text(&element, &context, &name, &description);
    return { to_utf8(name), to_utf8(description) };
}

}
