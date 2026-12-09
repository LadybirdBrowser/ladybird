/*
 * Copyright (c) 2022, Jonah Shafran <jonahshafran@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <AK/NeverDestroyed.h>
#include <AK/Utf16String.h>
#include <AK/Utf8View.h>
#include <LibGC/Heap.h>
#include <LibGC/RootVector.h>
#include <LibGfx/Font/Font.h>
#include <LibUnicode/Segmenter.h>
#include <LibWeb/ARIA/AttributeNames.h>
#include <LibWeb/ARIA/Roles.h>
#include <LibWeb/CSS/ComputedValues.h>
#include <LibWeb/CSS/StyleValues/FontStyleStyleValue.h>
#include <LibWeb/DOM/AccessibilityTreeNode.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/HTMLCollection.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/DOM/NodeIdentity.h>
#include <LibWeb/DOM/Range.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/HTML/HTMLAnchorElement.h>
#include <LibWeb/HTML/HTMLAreaElement.h>
#include <LibWeb/HTML/HTMLDetailsElement.h>
#include <LibWeb/HTML/HTMLFrameElement.h>
#include <LibWeb/HTML/HTMLHeadElement.h>
#include <LibWeb/HTML/HTMLHeadingElement.h>
#include <LibWeb/HTML/HTMLHtmlElement.h>
#include <LibWeb/HTML/HTMLIFrameElement.h>
#include <LibWeb/HTML/HTMLInputElement.h>
#include <LibWeb/HTML/HTMLMeterElement.h>
#include <LibWeb/HTML/HTMLOptGroupElement.h>
#include <LibWeb/HTML/HTMLOptionElement.h>
#include <LibWeb/HTML/HTMLProgressElement.h>
#include <LibWeb/HTML/HTMLSelectElement.h>
#include <LibWeb/HTML/HTMLTableCellElement.h>
#include <LibWeb/HTML/HTMLTableElement.h>
#include <LibWeb/HTML/HTMLTableRowElement.h>
#include <LibWeb/HTML/HTMLTableSectionElement.h>
#include <LibWeb/HTML/HTMLTextAreaElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Numbers.h>
#include <LibWeb/Layout/Box.h>
#include <LibWeb/Layout/LayoutRustBridge.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Layout/TextNode.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/Painting/PaintableTypes.h>
#include <LibWeb/Selection/Selection.h>
#include <LibWebCommon/Infra/CharacterTypes.h>
#include <LibWebCommon/WebView/AccessibilityNodeData.h>

namespace Web::DOM {

// A frame element has no ARIA role, so the tree names it with a token of its own — the way Blink's Role::kIframe and
// Gecko's roles::INTERNAL_FRAME (an OuterDocAccessible) stand apart from the ARIA roles.
static bool is_frame_element(Element const& element)
{
    return is<HTML::HTMLIFrameElement>(element) || is<HTML::HTMLFrameElement>(element);
}

GC_DEFINE_ALLOCATOR(AccessibilityTreeNode);

// The advance of one code point shaped on its own — which is what a per-character offset table wants, kerning and
// ligatures across the character boundary aside.
static float glyph_advance(Gfx::Font const& font, u32 code_point)
{
    auto string = Utf16String::from_code_point(code_point);
    return font.width(string.utf16_view());
}

// Converts an offset into a password to an offset into its mask, which has one mark for each grapheme cluster (see
// text_transform.rs). An offset inside of a cluster is at the start of its mark, which is where the caret is painted.
static size_t password_mask_offset(Document const& document, Utf16View password, size_t offset)
{
    size_t mask_offset = 0;
    document.grapheme_segmenter().clone()->for_each_boundary(password, [&](size_t boundary) {
        if (boundary > offset)
            return IterationDecision::Break;
        if (boundary > 0)
            ++mask_offset;
        return IterationDecision::Continue;
    });
    return mask_offset;
}

static Optional<ARIA::AriaLive> parse_aria_live(Optional<Utf16String> const& value)
{
    if (!value.has_value())
        return {};
    if (value->utf16_view() == u"assertive"sv)
        return ARIA::AriaLive::Assertive;
    if (value->utf16_view() == u"off"sv)
        return ARIA::AriaLive::Off;
    if (value->utf16_view() == u"polite"sv)
        return ARIA::AriaLive::Polite;
    return {};
}

static String aria_live_name(ARIA::AriaLive live)
{
    switch (live) {
    case ARIA::AriaLive::Assertive:
        return "assertive"_string;
    case ARIA::AriaLive::Off:
        return "off"_string;
    case ARIA::AriaLive::Polite:
        return "polite"_string;
    }
    VERIFY_NOT_REACHED();
}

GC::Ref<AccessibilityTreeNode> AccessibilityTreeNode::create(DOM::Node const* value)
{
    return GC::Heap::the().allocate<AccessibilityTreeNode>(value);
}

AccessibilityTreeNode::AccessibilityTreeNode(GC::Ptr<DOM::Node const> value)
    : m_value(value)
{
    m_children = {};
}

void AccessibilityTreeNode::serialize_tree_as_json(JsonObjectSerializer<Utf16StringBuilder>& object, Document const& document) const
{
    if (value()->is_document()) {
        VERIFY_NOT_REACHED();
    } else if (value()->is_element()) {
        auto const* element = static_cast<DOM::Element const*>(value().ptr());

        // The tree's membership was decided when it was built (Node::build_accessibility_tree()), and a select's
        // options and optgroups are in it without passing Element::include_in_accessibility_tree() — they have no
        // layout node while the popup is closed. So, don't re-check membership here.
        MUST(object.add("type"sv, "element"sv));

        auto role = element->role_or_default();
        bool has_role = role.has_value() && !ARIA::is_abstract_role(*role);

        bool name_used_title = false;
        auto name = MUST(element->accessible_name(document, ShouldComputeRole::Yes, &name_used_title));
        MUST(object.add("name"sv, name.utf16_view()));
        auto description = MUST(element->accessible_description(document, name_used_title));
        MUST(object.add("description"sv, description.utf16_view()));

        if (has_role)
            MUST(object.add("role"sv, ARIA::role_name(*role).utf16_view()));
        else if (is_frame_element(*element))
            MUST(object.add("role"sv, "iframe"sv));
        else
            MUST(object.add("role"sv, ""sv));
    } else if (value()->is_text()) {
        MUST(object.add("type"sv, "text"sv));

        auto const* text_node = static_cast<DOM::Text const*>(value().ptr());
        MUST(object.add("name"sv, text_node->data().utf16_view()));
        MUST(object.add("role"sv, "text leaf"sv));
    }

    MUST(object.add("id"sv, value()->unique_id().value()));

    if (value()->has_child_nodes()) {
        auto node_children = MUST(object.add_array("children"sv));
        for (auto& child : children()) {
            if (child->value()->is_uninteresting_whitespace_node())
                continue;
            JsonObjectSerializer<Utf16StringBuilder> child_object = MUST(node_children.add_object());
            child->serialize_tree_as_json(child_object, document);
            MUST(child_object.finish());
        }
        MUST(node_children.finish());
    }
}

static Gfx::IntRect bounding_client_rect_of(Element const& element)
{
    CSSPixelRect rect;
    RustFFI::rust_dom_element_bounding_client_rect(&element, &rect);
    return rect.to_type<int>();
}

// The viewport-relative box a node reports. A display:contents element has no layout node, so getBoundingClientRect()
// gives it an empty rect while its children are laid out in its parent's box; the union of its child elements' boxes
// stands in — the way Blink (AXNodeObject::GetRelativeBounds) and Gecko (LocalAccessible::BoundsInAppUnits) build it.
// Text directly inside such an element contributes no box of its own, so whenever the union would miss content, the
// nearest laid-out ancestor's box — which is known to contain all of it — is reported instead.
static Gfx::IntRect accessibility_bounds(Layout::BegunRead const& read, Element const& element)
{
    if (element.layout_node(read))
        return bounding_client_rect_of(element);

    Gfx::IntRect united;
    bool has_bare_text = false;
    for (auto const* child = element.first_child(); child; child = child->next_sibling()) {
        if (auto const* child_element = as_if<Element>(*child)) {
            // A child that isn't rendered at all (display:none, so no layout node and not display:contents) has no box,
            // and neither does anything inside it. Left in, its text would count as bare text below and pull the
            // nearest laid-out ancestor's box into the union.
            if (!child_element->layout_node(read) && !child_element->has_display_contents())
                continue;
            auto rect = accessibility_bounds(read, *child_element);
            if (!rect.is_empty())
                united = united.is_empty() ? rect : united.united(rect);
        } else if (child->is_text() && !child->is_uninteresting_whitespace_node()) {
            has_bare_text = true;
        }
    }
    if (!united.is_empty() && !has_bare_text)
        return united;

    for (auto ancestor = element.parent_element(); ancestor; ancestor = ancestor->parent_element()) {
        if (ancestor->layout_node(read))
            return bounding_client_rect_of(*ancestor);
    }
    return united;
}

// The union of a text node's rendered fragments in viewport space, through the Element::get_bounding_client_rect()
// transform — so a text leaf's box sits in the same space as every element's. That's the box Blink, WebKit and
// Gecko report for a text leaf (LayoutText::LocalBoundingBoxRectForAccessibility unions its line-box rects;
// AccessibilityRenderObject::boundingBoxRect takes RenderText::absoluteQuads; LocalAccessible::ParentRelativeBounds
// unions the text frame's in-flow rects). Empty when the text renders no fragment.
// The row layout bound a text node to.
struct TextRow {
    Layout::RustFFI::DocumentHost* host { nullptr };
    Compositing::RustFFI::NodeSlotId slot;
};

// Reads the text node's row, or nothing when it has none.
// OPTIMIZATION: A build reads the row of every text node, and the layout node that Node::layout_node() makes for each
//               would stay alive as long as the row does: tens of megabytes on a long document.
static Optional<TextRow> text_row(DOM::Text const& text_node, Document const& document, Layout::BegunRead const& read)
{
    auto const* arena = document.layout_node_arena_if_created();
    if (!arena)
        return {};
    auto style_node = NodeIdentity::of(text_node).style_node();
    if (!style_node)
        return {};
    VERIFY(!document.layout_is_known_stale());
    auto slot = Layout::RustFFI::layout_row_bound_to_style_node(arena->host(), &read, style_node.value());
    if (slot.index == Compositing::RustFFI::NodeSlotId_INVALID.index)
        return {};
    return TextRow { arena->host(), slot };
}

static Optional<CSSPixelRect> text_bounding_client_rect(Document const& document, TextRow row)
{
    // The same test as getClientRects() of a range makes for a text node, see Rust/src/dom/cssom_view.rs, for a row.
    auto can_skip_visual_context_update = [&] {
        if (!document.has_layout_box() || !Layout::RustFFI::document_host_visual_contexts_need_update(row.host))
            return false;
        auto navigable = document.navigable();
        bool viewport_scroll_offset_is_zero = !navigable || navigable->viewport_scroll_offset().is_zero();
        return Layout::RustFFI::layout_script_can_compute_client_rects_without_visual_context_update(row.host, row.slot, viewport_scroll_offset_is_zero);
    };
    Layout::RustFFI::FfiViewportMapping viewport_mapping {};
    if (!can_skip_visual_context_update())
        viewport_mapping = Painting::viewport_mapping(document);
    Optional<CSSPixelRect> united;
    Layout::RustFFI::layout_script_text_range_rects(
        row.host, row.slot,
        to_underlying(Painting::SelectionState::Full), 0, 0, 0, NumericLimits<size_t>::max(),
        viewport_mapping, &united, [](void* context, CSSPixelRect rect) {
            auto& united = *static_cast<Optional<CSSPixelRect>*>(context);
            united = united.has_value() ? united->united(rect) : rect;
        });
    return united;
}

// The name and description that the accessibility tree reports for an element.
Document::CachedAccessibleText AccessibilityTreeNode::compute_accessible_text(Element const& element, Document const& document)
{
    Document::CachedAccessibleText text;
    bool name_used_title = false;
    // aria-label and aria-labelledby win over an option's own label/text — and accessible_name() resolves them
    // even though the option has no layout node. For an option with neither, accessible_name() is unreliable
    // (the option renders only in a popup) — so fall back to its label attribute or text.
    if (auto const* option = as_if<HTML::HTMLOptionElement>(element)) {
        auto has_aria_name = element.get_attribute(ARIA::AttributeNames::aria_label).has_value()
            || element.get_attribute(ARIA::AttributeNames::aria_labelled_by).has_value();
        if (has_aria_name)
            text.name = MUST(element.accessible_name(document, ShouldComputeRole::Yes, &name_used_title)).to_utf8();
        else if (auto label = HTML::option_idl_label(*option); !label.is_empty())
            text.name = label.to_utf8();
        else
            text.name = HTML::option_text(*option).to_utf8();
    } else if (auto const* group = as_if<HTML::HTMLOptGroupElement>(element)) {
        // Like an option, an optgroup only renders inside the popup, so accessible_name() comes back empty.
        if (auto label = group->attribute(HTML::AttributeNames::label); label.has_value())
            text.name = label->to_utf8();
    } else {
        text.name = MUST(element.accessible_name(document, ShouldComputeRole::Yes, &name_used_title)).to_utf8();
    }
    if (auto trimmed = text.name.bytes_as_string_view().trim(Infra::ASCII_WHITESPACE); trimmed != text.name.bytes_as_string_view())
        text.name = MUST(String::from_utf8(trimmed));
    text.description = MUST(element.accessible_description(document, name_used_title)).to_utf8();
    return text;
}

// Fills in where each character of a text leaf renders, relative to the text's own top-left; where its lines break and
// how tall they are; and, once its lines are known, its bounds. Any layout can change all of that, with nothing changing
// in the text node itself, so it's computed again on every build of the tree.
// Returns whether the geometry came from the lines layout rendered the text on, rather than from font metrics alone.
static bool fill_text_geometry(WebView::AccessibilityNodeData& node_data, DOM::Text const& text_node, Gfx::Font const* font, Document const& document, Layout::BegunRead const& read)
{
    // Compute per-character (x, y) offsets and line-break positions. Visual lines give the DOM offsets
    // of each rendered line of this text node; the caret rect at a line's first offset gives that line's
    // origin and height. Text that renders no lines falls back to a single-line font-metrics computation.
    auto utf8 = node_data.name.bytes_as_string_view();
    Utf8View view { utf8 };
    Vector<Gfx::IntPoint> character_offsets;
    Vector<i32> line_break_character_offsets;
    Vector<i32> line_tops;
    Vector<i32> line_heights;

    auto row = text_row(text_node, document, read);

    // The caret rect at a DOM offset is document-absolute and spans the height of the text on the line the offset
    // renders on, which is what a line's geometry is read from here.
    auto line_rect_at_offset = [&](size_t offset) -> Optional<CSSPixelRect> {
        if (!row.has_value())
            return {};
        Compositing::RustFFI::NodeSlotId const no_slot { Compositing::RustFFI::INVALID_NODE_SLOT_INDEX };
        Layout::RustFFI::FfiCaret caret;
        Layout::RustFFI::layout_script_caret(row->host,
            { .node = row->slot, .offset = offset, .downstream = true, .child_before = no_slot, .child_before_length = 0, .child_after = no_slot },
            {}, &caret);
        if (!caret.found)
            return {};
        return caret.rect;
    };

    Vector<Layout::RustFFI::FfiVisualLine> lines;
    if (row.has_value()) {
        Layout::RustFFI::render_state_text_visual_lines(row->host, row->slot, &lines,
            [](void* context, Layout::RustFFI::FfiVisualLine line) {
                static_cast<Vector<Layout::RustFFI::FfiVisualLine>*>(context)->append(line);
            });
    }
    struct RenderedLine {
        Layout::RustFFI::FfiVisualLine line;
        CSSPixelRect rect;
    };
    Vector<RenderedLine> rendered_lines;
    for (auto const& line : lines) {
        // FIXME: Find why layout gives a line that ends before it starts. Its characters can't be placed, so skip it.
        if (line.end_offset < line.start_offset)
            continue;
        if (auto rect = line_rect_at_offset(line.start_offset); rect.has_value())
            rendered_lines.append({ line, *rect });
    }

    if (!rendered_lines.is_empty()) {
        if (auto own_box = text_bounding_client_rect(document, *row); own_box.has_value())
            node_data.bounds = own_box->to_type<int>();

        // Report positions relative to the text's own top-left (its leftmost line's left edge and its
        // topmost line's top): Caret rects are document-absolute, so the offsets don't move with scrolling,
        // and node_data.bounds' top-left is that same point in viewport space — so bounds' top-left plus an
        // offset is where the character is on screen.
        auto text_origin = rendered_lines.first().rect.top_left();
        for (auto const& rendered : rendered_lines) {
            text_origin.set_x(min(text_origin.x(), rendered.rect.x()));
            text_origin.set_y(min(text_origin.y(), rendered.rect.y()));
        }
        auto text_utf16 = text_node.data().utf16_view();

        // The document-absolute x where each DOM offset's character starts, and where each fragment's text
        // ends, from the glyph runs layout shaped the text into.
        struct CharacterXPositions {
            Vector<Optional<float>> start_x;
            Vector<Optional<float>> fragment_end_x;
        };
        CharacterXPositions x_positions;
        x_positions.start_x.resize(text_utf16.length_in_code_units() + 1);
        x_positions.fragment_end_x.resize(text_utf16.length_in_code_units() + 1);
        Layout::RustFFI::layout_script_text_character_x_positions(
            row->host, row->slot, &x_positions,
            [](void* context, size_t offset, float x, bool is_fragment_end) {
                auto& positions = *static_cast<CharacterXPositions*>(context);
                auto& list = is_fragment_end ? positions.fragment_end_x : positions.start_x;
                if (offset < list.size())
                    list[offset] = x;
            });
        auto origin_x = text_origin.x().to_float();
        auto known_x = [&](Vector<Optional<float>> const& list, size_t offset) -> Optional<float> {
            if (offset >= list.size() || !list[offset].has_value())
                return {};
            return *list[offset] - origin_x;
        };

        // Where the rendered text last reached: the position of the characters no line renders.
        Optional<Gfx::IntPoint> rendered_end;
        for (auto const& [line, line_rect] : rendered_lines) {
            auto line_top_y = static_cast<i32>(line_rect.y().to_int() - text_origin.y().to_int());
            auto line_left_x = static_cast<i32>(line_rect.x().to_int() - text_origin.x().to_int());
            auto line_height = static_cast<i32>(line_rect.height().to_int());
            // A visual line's offsets index the DOM data(), which is what node_data.name and text_utf16
            // hold. Collapsed whitespace renders on no line: a line starts past any leading run, and its
            // end_offset excludes the run hanging at a soft wrap.
            auto line_character_start = text_utf16.code_point_offset_of(line.start_offset);
            auto line_character_end = text_utf16.code_point_offset_of(line.end_offset);
            // Entry N is character N's position, so the characters no line renders take the position the
            // rendered text last reached (a leading run: the first line's start), and the first line starts
            // at character 0, leading run included.
            auto gap_position = rendered_end.value_or(Gfx::IntPoint { line_left_x, line_top_y });
            while (character_offsets.size() < line_character_start)
                character_offsets.append(gap_position);
            line_break_character_offsets.append(line_break_character_offsets.is_empty() ? 0 : static_cast<i32>(line_character_start));
            line_tops.append(line_top_y);
            line_heights.append(line_height);
            // Each character's x is where layout's glyph run puts it. A character layout gives no position
            // to (whitespace that collapsed away) takes no width: It sits where the next positioned character
            // on the line starts, or where the line ends. Only a line layout positions nothing on (e.g. vertical
            // text) falls back to advancing each character by its own width, shaped on its own.
            auto utf8_start = view.byte_offset_of(line_character_start);
            auto utf8_end = view.byte_offset_of(line_character_end);
            Utf8View line_view { utf8.substring_view(utf8_start, utf8_end - utf8_start) };
            Vector<u32> line_code_points;
            Vector<Optional<float>> line_x;
            size_t code_unit_offset = line.start_offset;
            for (u32 code_point : line_view) {
                line_code_points.append(code_point);
                line_x.append(known_x(x_positions.start_x, code_unit_offset));
                code_unit_offset += code_point > 0xFFFF ? 2 : 1;
            }
            auto line_end_x = known_x(x_positions.fragment_end_x, line.end_offset);
            bool layout_positions_line = line_end_x.has_value() || any_of(line_x, [](auto const& x) { return x.has_value(); });

            float end_x = static_cast<float>(line_left_x);
            if (layout_positions_line) {
                Optional<float> next_x = line_end_x;
                for (size_t i = line_x.size(); i-- > 0;) {
                    if (line_x[i].has_value())
                        next_x = line_x[i];
                    else
                        line_x[i] = next_x;
                }
                Optional<float> previous_x;
                for (auto& x : line_x) {
                    if (!x.has_value())
                        x = previous_x.value_or(static_cast<float>(line_left_x));
                    previous_x = x;
                }
                end_x = line_end_x.value_or(previous_x.value_or(static_cast<float>(line_left_x)));
            } else {
                for (size_t i = 0; i < line_x.size(); ++i) {
                    line_x[i] = end_x;
                    end_x += font ? glyph_advance(*font, line_code_points[i]) : 0.0f;
                }
            }
            for (auto const& x : line_x)
                character_offsets.append(Gfx::IntPoint { static_cast<i32>(*x), line_top_y });
            rendered_end = Gfx::IntPoint { static_cast<i32>(end_x), line_top_y };
        }
        // A trailing run that renders on no line, likewise.
        while (rendered_end.has_value() && character_offsets.size() < view.length())
            character_offsets.append(*rendered_end);
        node_data.text_geometry.set(WebView::AccessibilityTextGeometry::create(character_offsets, line_break_character_offsets, line_tops, line_heights));
        return true;
    }
    if (font) {
        // Fallback: single-line font-metrics computation.
        line_break_character_offsets.append(0);
        line_tops.append(0);
        line_heights.append(node_data.bounds.height());
        float cumulative = 0;
        for (u32 code_point : view) {
            character_offsets.append(Gfx::IntPoint { static_cast<i32>(cumulative), 0 });
            cumulative += glyph_advance(*font, code_point);
        }
        node_data.text_geometry.set(WebView::AccessibilityTextGeometry::create(character_offsets, line_break_character_offsets, line_tops, line_heights));
    }
    return false;
}

// What layout computes a text node's character geometry from, or nothing when that can't be told.
static Optional<Document::CachedTextGeometry> text_geometry_sources(TextRow row)
{
    Document::CachedTextGeometry geometry;
    auto known = Layout::RustFFI::layout_script_text_geometry_sources(
        row.host, row.slot, &geometry,
        [](void* context, Layout::RustFFI::InlineContent const* line_content, i32 x, i32 y) {
            static_cast<Document::CachedTextGeometry*>(context)->sources.append({ line_content, x, y });
        });
    if (!known)
        return {};
    return geometry;
}

// Keeps the geometry just computed into the node's data, with what layout computed it from, and returns the version it
// gets: or nothing, when it can't be kept.
static Optional<u64> keep_text_geometry(WebView::AccessibilityNodeData const& node_data, DOM::Text const& text_node, Document const& document, Document::CachedTextGeometry geometry)
{
    // The kept geometry and the node's data share one copy of it.
    geometry.geometry = node_data.text_geometry;
    if (auto version = document.cache_text_geometry(text_node, move(geometry)))
        return version;
    return {};
}

// The fields that can change with nothing changing in the node itself or its style: its bounds and text geometry,
// which any layout can move, and whether it has the focus. They're computed again even for a node whose other fields
// are kept from the last build.
static Optional<u64> fill_volatile_fields(WebView::AccessibilityNodeData& node_data, DOM::Node const& node, Document const& document, Layout::BegunRead const& read)
{
    node_data.bounds = {};
    node_data.is_focused = false;
    node_data.text_geometry.clear();
    if (auto const* element = as_if<DOM::Element>(node)) {
        node_data.bounds = accessibility_bounds(read, *element);
        node_data.is_focused = element->is_focused();
        return 0;
    }
    auto const* text_node = as_if<DOM::Text>(node);
    if (!text_node)
        return 0;
    auto parent = text_node->parent_element();
    if (!parent)
        return 0;
    node_data.bounds = accessibility_bounds(read, *parent);
    if (!parent->style_group<CSS::ComputedValues::FontValues>() || !parent->style_group<CSS::ComputedValues::InheritedTextValues>())
        return 0;
    Gfx::Font const* font = nullptr;
    if (auto layout = parent->layout_node(read))
        font = &layout->first_available_font();

    // Text geometry is the costliest part of a build, so keep it for as long as the lines it came from stay the same.
    // Only its bounds are read again: They're viewport-relative, so scrolling moves them.
    auto row = text_row(*text_node, document, read);
    auto geometry = row.has_value() ? text_geometry_sources(*row) : Optional<Document::CachedTextGeometry> {};
    if (geometry.has_value()) {
        if (auto const* kept = document.cached_text_geometry(*text_node); kept && kept->sources == geometry->sources) {
            if (auto own_box = text_bounding_client_rect(document, *row); own_box.has_value())
                node_data.bounds = own_box->to_type<int>();
            node_data.text_geometry = kept->geometry;
            return kept->version;
        }
    }
    if (!fill_text_geometry(node_data, *text_node, font, document, read) || !geometry.has_value())
        return {};
    return keep_text_geometry(node_data, *text_node, document, geometry.release_value());
}

// The slots that the cells of an HTML table cover, and the index of each row in the table's rows collection. This
// counts every cell and row of the DOM, including the ones the accessibility tree leaves out, so the bridges can place
// the cells they see.
// https://html.spec.whatwg.org/multipage/tables.html#forming-a-table
struct TableModel {
    HashMap<UniqueNodeID, i32> row_indices;
    struct CellSlot {
        i32 column { 0 };
        i32 row_span { 1 };
    };
    HashMap<UniqueNodeID, CellSlot> cell_slots;
    i32 column_count { 0 };
};

static TableModel const& table_model(HTML::HTMLTableElement const& table)
{
    // OPTIMIZATION: Every cell and row of a table asks for the model, and the rows of a table can hold tables of their
    //               own, so keep the model of each table until the DOM tree changes.
    struct KeptModels {
        u64 dom_tree_version { 0 };
        HashMap<UniqueNodeID, TableModel> models;
    };
    static NeverDestroyed<KeptModels> s_kept_models;
    auto& kept = *s_kept_models;
    auto dom_tree_version = table.dom_tree_version();
    if (kept.dom_tree_version != dom_tree_version) {
        kept.dom_tree_version = dom_tree_version;
        kept.models.clear();
    }
    if (auto it = kept.models.find(table.unique_id()); it != kept.models.end())
        return it->value;

    TableModel model;

    auto rows = static_cast<HTMLCollection*>(RustFFI::rust_dom_kept_collection(&table, RustFFI::CollectionFilter::TableRows));
    for (u32 i = 0; i < rows->length(); ++i) {
        if (auto const* row = rows->item(i))
            model.row_indices.set(row->unique_id(), static_cast<i32>(i));
    }

    // The rows of a row group are the row children of a parent from first up to, but not including, end.
    auto process_row_group = [&](Node const* first, Node const* end) {
        i32 row_count = 0;
        for (auto const* child = first; child != end; child = child->next_sibling()) {
            if (is<HTML::HTMLTableRowElement>(*child))
                ++row_count;
        }
        // The row of the group up to which each column is covered by a cell of an earlier row.
        Vector<i32> column_covered_until_row;
        i32 row_in_group = 0;
        for (auto const* row = first; row != end; row = row->next_sibling()) {
            if (!is<HTML::HTMLTableRowElement>(*row))
                continue;
            i32 column = 0;
            for (auto const* child = row->first_child(); child; child = child->next_sibling()) {
                auto const* cell = as_if<HTML::HTMLTableCellElement>(*child);
                if (!cell)
                    continue;
                while (column < static_cast<i32>(column_covered_until_row.size()) && column_covered_until_row[column] > row_in_group)
                    ++column;
                auto column_span = static_cast<i32>(HTML::table_cell_column_span(cell->get_attribute(HTML::AttributeNames::colspan)));
                // A rowspan of 0, or one that reaches past the last row of the row group, covers the rest of the group.
                auto rows_left = row_count - row_in_group;
                auto row_span = static_cast<i32>(HTML::table_cell_row_span(cell->get_attribute(HTML::AttributeNames::rowspan)));
                if (row_span == 0 || row_span > rows_left)
                    row_span = rows_left;
                model.cell_slots.set(cell->unique_id(), { column, row_span });
                if (static_cast<i32>(column_covered_until_row.size()) < column + column_span)
                    column_covered_until_row.resize(column + column_span);
                for (auto covered_column = column; covered_column < column + column_span; ++covered_column)
                    column_covered_until_row[covered_column] = row_in_group + row_span;
                column += column_span;
                model.column_count = max(model.column_count, column);
            }
            ++row_in_group;
        }
    };

    // NB: Each table section is a row group, and so is each run of rows that are children of the table.
    Node const* first_direct_row = nullptr;
    for (auto const* child = table.first_child(); child; child = child->next_sibling()) {
        if (is<HTML::HTMLTableRowElement>(*child)) {
            if (!first_direct_row)
                first_direct_row = child;
            continue;
        }
        if (!is<HTML::HTMLTableSectionElement>(*child))
            continue;
        if (first_direct_row) {
            process_row_group(first_direct_row, child);
            first_direct_row = nullptr;
        }
        process_row_group(child->first_child(), nullptr);
    }
    if (first_direct_row)
        process_row_group(first_direct_row, nullptr);

    kept.models.set(table.unique_id(), move(model));
    return kept.models.find(table.unique_id())->value;
}

static HTML::HTMLTableElement const* table_of_row(Node const& row)
{
    auto const* parent = row.parent();
    if (!parent)
        return nullptr;
    if (auto const* table = as_if<HTML::HTMLTableElement>(*parent))
        return table;
    if (is<HTML::HTMLTableSectionElement>(*parent) && parent->parent())
        return as_if<HTML::HTMLTableElement>(*parent->parent());
    return nullptr;
}

static bool should_skip_child_in_node_data(AccessibilityTreeNode const& child)
{
    if (child.value()->is_uninteresting_whitespace_node())
        return true;
    if (child.value()->is_text()) {
        for (auto* ancestor = child.value()->parent(); ancestor; ancestor = ancestor->parent()) {
            if (is<HTML::HTMLHeadElement>(*ancestor))
                return true;
        }
    }
    return false;
}

void AccessibilityTreeNode::serialize_tree_as_node_data(Vector<WebView::AccessibilityNodeData>& out, Document const& document, Layout::BegunRead const& read, i64 parent_id, AccessibilityChangeTracker* tracker) const
{
    // Each node comes out before its subtree, and its children in order: a depth-first walk. It's done with a stack of
    // its own rather than by recursion, since a page's DOM can be many thousands of levels deep, and a frame per level
    // would exhaust the thread's stack.
    // The nodes still to serialize, each with its parent's ID at the same index of pending_parent_ids.
    // And with the point its parent's children's bounds are relative to at the same index of pending_parent_origins.
    GC::RootVector<GC::Ref<AccessibilityTreeNode const>> pending_nodes;
    Vector<i64> pending_parent_ids;
    Vector<Gfx::IntPoint> pending_parent_origins;
    pending_nodes.append(*this);
    pending_parent_ids.append(parent_id);
    pending_parent_origins.append({});
    while (!pending_nodes.is_empty()) {
        auto node = pending_nodes.take_last();
        auto node_parent_id = pending_parent_ids.take_last();
        auto node_parent_origin = pending_parent_origins.take_last();
        Gfx::IntPoint origin;
        auto id = node->serialize_node_as_node_data(out, document, read, node_parent_id, node_parent_origin, origin, tracker);
        auto children = node->children();
        for (size_t i = children.size(); i > 0; --i) {
            if (should_skip_child_in_node_data(*children[i - 1]))
                continue;
            pending_nodes.append(*children[i - 1]);
            pending_parent_ids.append(id);
            pending_parent_origins.append(origin);
        }
    }
}

i64 AccessibilityTreeNode::serialize_node_as_node_data(Vector<WebView::AccessibilityNodeData>& out, Document const& document, Layout::BegunRead const& read, i64 parent_id, Gfx::IntPoint parent_origin, Gfx::IntPoint& origin, AccessibilityChangeTracker* tracker) const
{
    WebView::AccessibilityNodeData node_data;
    node_data.parent_id = parent_id;

    // While an assistive technology consumes the tree, it's rebuilt after every change to the page. So keep what each
    // node's data holds from one build to the next until a change to the node or its style could alter it, and compute
    // again just the fields that can change without one.
    auto keeps_records = document.page().accessibility_interested();
    // What a change tracker tells this build of the node from the last one by: see AccessibilityChangeTracker::note().
    u64 record_version = 0;
    Optional<u64> geometry_version;
    if (keeps_records)
        record_version = document.restore_accessibility_record(*value(), node_data);
    if (record_version != 0) {
        geometry_version = fill_volatile_fields(node_data, *value(), document, read);
    } else {
        if (!value()->is_text())
            geometry_version = 0;
        bool text_geometry_from_lines = false;
        if (value()->is_element()) {
            auto const& element = static_cast<DOM::Element const&>(*value());

            node_data.id = static_cast<i64>(element.unique_id().value());
            // role_or_default() already applies the presentational-role conflict rules: a none/presentation role on an
            // element that's focusable or carries a global ARIA attribute is ignored, and the implicit role comes back in
            // its place — as Blink/WebKit/Gecko do in AXObject::DetermineAriaRole() / AccessibilityNodeObject::
            // determineAriaRoleAttribute() / nsAccessibilityService::CreateAccessible() before they fall back to the
            // element's own implicit role.
            auto role = element.role_or_default();
            if (role.has_value() && !ARIA::is_abstract_role(*role))
                node_data.role = ARIA::role_name(*role);
            else if (is_frame_element(element))
                node_data.role = "iframe"_utf16_fly_string;
            if (auto style = element.computed_style())
                node_data.display = Utf16FlyString::from_utf8(style->display().to_string());

            // While an assistive technology consumes the tree, it's rebuilt after every change to the page, so keep each
            // element's name and description from one build to the next until a change could alter them.
            Document::CachedAccessibleText text;
            if (!document.page().accessibility_interested() || document.accessibility_caches_bypassed()) {
                text = compute_accessible_text(element, document);
            } else if (auto const* cached = document.cached_accessible_text(element)) {
                text = *cached;
            } else {
                text = compute_accessible_text(element, document);
                document.cache_accessible_text(element, text);
            }
            node_data.name = move(text.name);
            if (!text.description.is_empty())
                node_data.details.ensure().description = move(text.description);
            node_data.bounds = accessibility_bounds(read, element);

            // aria-level is a heading's level only on a heading. On a treeitem, row or listitem it's the item's depth,
            // which the bridges expose as a hierarchical level (the ATK "level" object attribute, AXDisclosureLevel) and
            // never as the node's value — the split WebKit (AccessibilityNodeObject::headingLevel() vs. AXCoreObject::
            // hierarchicalLevel()), Blink (AXNodeObject::HeadingLevel() vs. AXNodeObject::HierarchicalLevel()) and Gecko
            // (HTMLHeadingAccessible vs. GroupPosition().level) all make. On any other role aria-level is an author error
            // and is ignored. A treeitem's depth isn't computed from its nesting yet, as Blink's HierarchicalLevel() does.
            auto level = element.aria_level();
            // NB: A heading element without an aria-level attribute has the default level of its tag name.
            if (!level.has_value() && is<HTML::HTMLHeadingElement>(element))
                level = element.aria_level_or_default_semantics();
            if (level.has_value() && role.has_value()) {
                if (auto parsed = level->to_number<i32>(); parsed.has_value() && *parsed >= 1) {
                    if (*role == ARIA::Role::heading)
                        node_data.heading_level = *parsed;
                    else if (*role == ARIA::Role::treeitem || *role == ARIA::Role::row || *role == ARIA::Role::listitem)
                        node_data.hierarchical_level = *parsed;
                }
            }

            // https://www.w3.org/TR/wai-aria-1.2/#aria-live
            // Only assertive, polite, and off are aria-live values. Any other value is ignored and the property treated as
            // not present (ARIA 1.2, Handling Author Errors), so the role's implicit value applies. WebKit does the same
            // (defaultLiveRegionStatusForRole(), with liveRegionStatusIsEnabled() admitting only polite and assertive);
            // Blink and Gecko instead pass an unknown value through as the platform's live attribute for the AT to judge
            // (AXObject::LiveRegionStatus(), nsAccUtils::SetLiveContainerAttributes()) — an attribute our bridges don't
            // expose. Here the value only decides whether a change is announced, and at which priority.
            auto live = parse_aria_live(element.aria_live());
            if (!live.has_value() && role.has_value())
                live = ARIA::implicit_aria_live_for_role(*role);
            if (live.has_value())
                node_data.details.ensure().live = aria_live_name(*live);

            // https://www.w3.org/TR/wai-aria-1.2/#aria-disabled
            auto aria_disabled = element.get_attribute(ARIA::AttributeNames::aria_disabled);
            if (element.is_actually_disabled() || (aria_disabled.has_value() && aria_disabled.value() == "true"sv))
                node_data.is_disabled = true;

            if (auto const* cell = as_if<HTML::HTMLTableCellElement>(element)) {
                auto& details = node_data.details.ensure();
                details.column_span = static_cast<i32>(HTML::table_cell_column_span(cell->get_attribute(HTML::AttributeNames::colspan)));
                details.row_span = static_cast<i32>(HTML::table_cell_row_span(cell->get_attribute(HTML::AttributeNames::rowspan)));

                // The cell's column, and its rows, in the table's slots. The index of its row is serialized on the row.
                auto const* row = cell->parent();
                auto const* table = row && is<HTML::HTMLTableRowElement>(*row) ? table_of_row(*row) : nullptr;
                if (table) {
                    if (auto slot = table_model(*table).cell_slots.get(cell->unique_id()); slot.has_value()) {
                        details.cell_column_index = slot->column;
                        details.row_span = slot->row_span;
                    }
                }
            }

            if (is<HTML::HTMLTableRowElement>(element)) {
                if (auto const* table = table_of_row(element)) {
                    if (auto index = table_model(*table).row_indices.get(element.unique_id()); index.has_value())
                        node_data.details.ensure().table_row_index = *index;
                }
            }

            if (auto const* table = as_if<HTML::HTMLTableElement>(element)) {
                auto& details = node_data.details.ensure();
                auto rows = static_cast<HTMLCollection*>(RustFFI::rust_dom_kept_collection(table, RustFFI::CollectionFilter::TableRows));
                details.table_row_count = static_cast<i32>(rows->length());
                // Column count: maximum over all rows of summed col_span.
                i32 max_cols = 0;
                for (u32 i = 0; i < rows->length(); ++i) {
                    auto* row = rows->item(i);
                    if (!row)
                        continue;
                    i32 cols = 0;
                    for (auto const* c = row->first_child(); c; c = c->next_sibling()) {
                        if (auto const* cell = as_if<HTML::HTMLTableCellElement>(c))
                            cols += static_cast<i32>(HTML::table_cell_column_span(cell->get_attribute(HTML::AttributeNames::colspan)));
                    }
                    max_cols = max(max_cols, cols);
                }
                // NB: Cells pushed right by row spans from earlier rows widen the table past the widest row.
                details.table_column_count = max(max_cols, table_model(*table).column_count);

                for (auto const* c = table->first_child(); c; c = c->next_sibling()) {
                    if (c->is_element()
                        && static_cast<DOM::Element const&>(*c).tag_name().equals_ignoring_ascii_case("caption"sv)) {
                        details.table_caption_id = static_cast<i64>(c->unique_id().value());
                        break;
                    }
                }

                if (auto summary = table->get_attribute(HTML::AttributeNames::summary); summary.has_value())
                    details.table_summary = summary.release_value().to_utf8();

                // Column headers: first row's th cells (or any row with explicit scope=col). Row headers: first th cell in
                // each row (or any cell with scope=row).
                details.column_header_ids.resize(max_cols, true);
                for (i32 c = 0; c < max_cols; ++c)
                    details.column_header_ids[c] = -1;
                details.row_header_ids.resize(rows->length(), true);
                for (u32 r = 0; r < rows->length(); ++r)
                    details.row_header_ids[r] = -1;

                for (u32 row_index = 0; row_index < rows->length(); ++row_index) {
                    auto* row = rows->item(row_index);
                    if (!row)
                        continue;
                    i32 col_index = 0;
                    for (auto const* c = row->first_child(); c; c = c->next_sibling()) {
                        auto const* cell = as_if<HTML::HTMLTableCellElement>(c);
                        if (!cell)
                            continue;
                        auto cell_id = static_cast<i64>(cell->unique_id().value());
                        auto tag = cell->tag_name();
                        auto scope_attr = cell->get_attribute(HTML::AttributeNames::scope).value_or({});
                        auto scope = scope_attr.utf16_view();
                        bool is_th = tag.equals_ignoring_ascii_case("th"sv);
                        if (is_th && (scope == "col"sv || (scope.is_empty() && row_index == 0))) {
                            if (col_index < max_cols)
                                details.column_header_ids[col_index] = cell_id;
                        }
                        if (is_th && (scope == "row"sv || (scope.is_empty() && col_index == 0))) {
                            if (row_index < details.row_header_ids.size())
                                details.row_header_ids[row_index] = cell_id;
                        }
                        col_index += static_cast<i32>(HTML::table_cell_column_span(cell->get_attribute(HTML::AttributeNames::colspan)));
                    }
                }
            }

            // The text a control now holds, which AT reads back as its value. A password field's is the mask the field
            // renders — one U+25CF BLACK CIRCLE for each mark text_transform.rs draws — never the text typed, so an
            // AT's caret and selection offsets stay valid without the password reaching every AT client. That's
            // the rendered text WebKit (AccessibilityRenderObject::secureFieldValue()) and Blink (AXNodeObject::
            // GetValueForControl() masks with the text-security character) hand out; Gecko (HTMLTextFieldAccessible::
            // Value()) exposes no value for a password field at all.
            if (auto const* input = as_if<HTML::HTMLInputElement>(element)) {
                using TAS = HTML::HTMLInputElement::TypeAttributeState;
                auto type = input->type_state();
                if (type == TAS::Text || type == TAS::Search || type == TAS::Email || type == TAS::Telephone
                    || type == TAS::URL) {
                    if (auto value = input->relevant_value(); !value.is_empty())
                        node_data.details.ensure().value = value.to_utf8();
                } else if (type == TAS::Password) {
                    node_data.is_password = true;
                    auto password = input->relevant_value();
                    if (auto length = password_mask_offset(document, password, password.length_in_code_units()); length > 0)
                        node_data.details.ensure().value = MUST(String::repeated(0x25CF, length));
                }
            } else if (auto const* text_area = as_if<HTML::HTMLTextAreaElement>(element)) {
                if (auto value = text_area->value(); !value.is_empty())
                    node_data.details.ensure().value = value.to_utf8();
            }

            // AtkValue fields for numeric-value elements.
            if (is<HTML::HTMLProgressElement>(element)) {
                auto progress = RustFFI::rust_html_progress_values(&element);
                node_data.details.ensure().value_numeric = progress.value;
                node_data.details.ensure().value_minimum = 0.0;
                node_data.details.ensure().value_maximum = progress.maximum;
            } else if (is<HTML::HTMLMeterElement>(element)) {
                auto meter = RustFFI::rust_html_meter_values(&element);
                node_data.details.ensure().value_numeric = meter.actual;
                node_data.details.ensure().value_minimum = meter.minimum;
                node_data.details.ensure().value_maximum = meter.maximum;
            } else if (auto const* input = as_if<HTML::HTMLInputElement>(element)) {
                if (input->type_state() == HTML::HTMLInputElement::TypeAttributeState::Range) {
                    auto& details = node_data.details.ensure();
                    details.value_numeric = RustFFI::rust_html_input_value_as_number(input);
                    details.value_minimum = input->min();
                    details.value_maximum = input->max();
                    details.value_step = input->allowed_value_step();
                } else if (RustFFI::rust_html_input_value_as_number_applies(input)) {
                    // NB: An input whose value is not a number, such as an empty one, has a NaN valueAsNumber.
                    if (auto number = RustFFI::rust_html_input_value_as_number(input); !isnan(number))
                        node_data.details.ensure().value_numeric = number;
                    if (auto min_attr = input->get_attribute(HTML::AttributeNames::min); min_attr.has_value()) {
                        if (auto parsed = min_attr->to_number<double>(); parsed.has_value())
                            node_data.details.ensure().value_minimum = *parsed;
                    }
                    if (auto max_attr = input->get_attribute(HTML::AttributeNames::max); max_attr.has_value()) {
                        if (auto parsed = max_attr->to_number<double>(); parsed.has_value())
                            node_data.details.ensure().value_maximum = *parsed;
                    }
                    if (auto step_attr = input->get_attribute(HTML::AttributeNames::step); step_attr.has_value()) {
                        if (auto parsed = step_attr->to_number<double>(); parsed.has_value())
                            node_data.details.ensure().value_step = *parsed;
                    }
                }
            }

            // AtkSelection state. An <option> carries the state in the host language; anything else, such as a
            // role="option" element, carries it in aria-selected.
            // https://www.w3.org/TR/wai-aria-1.2/#aria-selected
            if (auto const* option = as_if<HTML::HTMLOptionElement>(element)) {
                node_data.is_selected = HTML::option_selectedness(*option);
            } else if (auto aria_selected = element.get_attribute(ARIA::AttributeNames::aria_selected); aria_selected.has_value()) {
                node_data.is_selected = aria_selected.value() == "true"sv;
            }

            // A checkbox or radio button carries the state in the host language, which wins over aria-checked. Any other
            // element (including an input whose role's been overridden to one that's checkable) takes it from aria-checked.
            if (auto const* input = as_if<HTML::HTMLInputElement>(element);
                input && (input->type_state() == HTML::HTMLInputElement::TypeAttributeState::Checkbox || input->type_state() == HTML::HTMLInputElement::TypeAttributeState::RadioButton)) {
                if (input->indeterminate())
                    node_data.checked_state = WebView::AccessibilityNodeData::CheckedState::Mixed;
                else
                    node_data.checked_state = input->checked()
                        ? WebView::AccessibilityNodeData::CheckedState::Checked
                        : WebView::AccessibilityNodeData::CheckedState::Unchecked;
            } else if (auto aria_checked = element.get_attribute(ARIA::AttributeNames::aria_checked); aria_checked.has_value()) {
                auto value = aria_checked.value();
                if (value == "true"sv)
                    node_data.checked_state = WebView::AccessibilityNodeData::CheckedState::Checked;
                else if (value == "false"sv)
                    node_data.checked_state = WebView::AccessibilityNodeData::CheckedState::Unchecked;
                else if (value == "mixed"sv)
                    node_data.checked_state = WebView::AccessibilityNodeData::CheckedState::Mixed;
            }

            if (auto const* details = as_if<HTML::HTMLDetailsElement>(element)) {
                node_data.expanded_state = details->has_attribute(HTML::AttributeNames::open)
                    ? WebView::AccessibilityNodeData::ExpandedState::Expanded
                    : WebView::AccessibilityNodeData::ExpandedState::Collapsed;
            } else if (auto aria_expanded = element.get_attribute(ARIA::AttributeNames::aria_expanded);
                aria_expanded.has_value()) {
                auto value = aria_expanded.value();
                if (value == "true"sv)
                    node_data.expanded_state = WebView::AccessibilityNodeData::ExpandedState::Expanded;
                else if (value == "false"sv)
                    node_data.expanded_state = WebView::AccessibilityNodeData::ExpandedState::Collapsed;
            }

            // Editable/multi-line/read-only for text inputs and textareas and contenteditable.
            auto is_readonly_attr = element.has_attribute(HTML::AttributeNames::readonly);
            auto is_required_attr = element.has_attribute(HTML::AttributeNames::required);
            if (auto const* input = as_if<HTML::HTMLInputElement>(element)) {
                // Only text-like inputs are "editable"; checkbox/radio/button/submit, etc., are form controls but not
                // text-editable. AT-SPI2's EDITABLE state refers specifically to text editing.
                using TAS = HTML::HTMLInputElement::TypeAttributeState;
                auto type = input->type_state();
                bool is_text_type = type == TAS::Text || type == TAS::Search || type == TAS::Email
                    || type == TAS::Password || type == TAS::Telephone || type == TAS::URL || type == TAS::Number;
                if (is_text_type && !is_readonly_attr)
                    node_data.is_editable = true;
                if (is_text_type && is_readonly_attr)
                    node_data.is_read_only = true;
                if (is_required_attr)
                    node_data.is_required = true;
            } else if (is<HTML::HTMLTextAreaElement>(element)) {
                if (!is_readonly_attr)
                    node_data.is_editable = true;
                if (is_readonly_attr)
                    node_data.is_read_only = true;
                if (is_required_attr)
                    node_data.is_required = true;
                node_data.is_multi_line = true;
            } else if (element.is_editable_or_editing_host()) {
                node_data.is_editable = true;
                node_data.is_multi_line = true; // contenteditable elements default to multi-line.
            }

            // A disabled control cannot be edited, whichever branch above decided it was editable.
            if (node_data.is_disabled)
                node_data.is_editable = false;

            // aria-* overrides.
            if (auto ro = element.get_attribute(ARIA::AttributeNames::aria_read_only);
                ro.has_value() && ro.value() == "true"sv) {
                node_data.is_read_only = true;
                node_data.is_editable = false;
            }
            if (auto req = element.get_attribute(ARIA::AttributeNames::aria_required);
                req.has_value() && req.value() == "true"sv)
                node_data.is_required = true;
            if (auto ml = element.get_attribute(ARIA::AttributeNames::aria_multi_line);
                ml.has_value() && ml.value() == "true"sv)
                node_data.is_multi_line = true;

            if (auto invalid = element.get_attribute(ARIA::AttributeNames::aria_invalid);
                invalid.has_value() && invalid.value() != "false"sv
                && !invalid.value().is_empty())
                node_data.is_invalid = true;

            if (auto const* select = as_if<HTML::HTMLSelectElement>(element)) {
                if (select->has_attribute(HTML::AttributeNames::multiple))
                    node_data.is_multi_selectable = true;
            }
            if (auto ms = element.get_attribute(ARIA::AttributeNames::aria_multi_selectable);
                ms.has_value() && ms.value() == "true"sv)
                node_data.is_multi_selectable = true;

            if (auto aria_pressed = element.get_attribute(ARIA::AttributeNames::aria_pressed); aria_pressed.has_value()) {
                auto value = aria_pressed.value();
                if (value == "true"sv)
                    node_data.pressed_state = WebView::AccessibilityNodeData::PressedState::Pressed;
                else if (value == "false"sv)
                    node_data.pressed_state = WebView::AccessibilityNodeData::PressedState::NotPressed;
                else if (value == "mixed"sv)
                    node_data.pressed_state = WebView::AccessibilityNodeData::PressedState::Mixed;
            }

            // Visited links.
            if (auto const* anchor = as_if<HTML::HTMLAnchorElement>(element)) {
                (void)anchor;
            }

            if (auto accesskey = element.get_attribute(HTML::AttributeNames::accesskey); accesskey.has_value() && !accesskey->is_empty())
                node_data.details.ensure().keybinding = accesskey.release_value().to_utf8();

            String url;
            if (element.is_html_anchor_element() || element.is_html_area_element())
                url = element.hyperlink_href().to_utf8();
            if (!url.is_empty())
                node_data.details.ensure().url = move(url);

            if (auto const* html_element = as_if<HTML::HTMLHtmlElement>(element)) {
                if (auto lang = html_element->get_attribute(HTML::AttributeNames::lang); lang.has_value() && !lang->is_empty())
                    node_data.details.ensure().language = lang.release_value().to_utf8();
            }

            // Only the element that has the focus is focused — not the body that activeElement falls back to when nothing
            // does. Focus is on the document then, and the bridges hand the AT the document root, as Gecko, WebKit, and
            // Blink do (FocusManager::FocusedDOMNode() / AccessibilityNodeObject::isFocused() / AXNodeObject::IsFocused()).
            node_data.is_focused = element.is_focused();
        } else if (value()->is_text()) {
            auto const& text_node = static_cast<DOM::Text const&>(*value());
            node_data.id = static_cast<i64>(text_node.unique_id().value());
            node_data.role = "text leaf"_utf16_fly_string;
            node_data.name = text_node.data().to_utf8();

            // A text leaf's box is the union of its rendered lines, set below once those are known. Until then — and for
            // good when the text renders no line — the parent element's box stands in.
            if (auto parent = text_node.parent_element()) {
                node_data.bounds = accessibility_bounds(read, *parent);

                // Read text formatting from the parent element's computed style. Text leaves inherit all their formatting
                // from their containing element. So this covers the common case: mixed inline text and formatting changes.
                // <p>Hello <b>world</b>: "Hello " and "world" are separate text leaves with different computed_properties.
                auto const* font_values = parent->style_group<CSS::ComputedValues::FontValues>();
                auto const* text_values = parent->style_group<CSS::ComputedValues::InheritedTextValues>();
                auto const* text_reset_values = parent->style_group<CSS::ComputedValues::TextResetValues>();
                auto const* background_values = parent->style_group<CSS::ComputedValues::BackgroundValues>();
                if (font_values && text_values) {
                    WebView::AccessibilityTextStyle text_style;
                    Gfx::Font const* font = nullptr;
                    if (auto layout = parent->layout_node(read)) {
                        font = &layout->first_available_font();
                        text_style.font_family = MUST(font->family().view().to_utf8());
                    }
                    text_style.font_size = MUST(String::formatted("{}", font_values->font_size.to_double()));
                    text_style.font_weight = MUST(String::formatted("{}", font_values->font_weight));

                    switch (font_values->font_style_keyword()) {
                    case CSS::FontStyleKeyword::Italic:
                        text_style.font_style = "italic"_string;
                        break;
                    case CSS::FontStyleKeyword::Oblique:
                        text_style.font_style = "oblique"_string;
                        break;
                    default:
                        text_style.font_style = "normal"_string;
                        break;
                    }

                    StringBuilder decoration_builder;
                    for (auto line : text_reset_values ? text_reset_values->decoration_lines() : ReadonlySpan<CSS::TextDecorationLine> {}) {
                        if (!decoration_builder.is_empty())
                            decoration_builder.append(' ');
                        switch (line) {
                        case CSS::TextDecorationLine::Underline:
                            decoration_builder.append("underline"sv);
                            break;
                        case CSS::TextDecorationLine::LineThrough:
                            decoration_builder.append("line-through"sv);
                            break;
                        case CSS::TextDecorationLine::Overline:
                            decoration_builder.append("overline"sv);
                            break;
                        case CSS::TextDecorationLine::Blink:
                            decoration_builder.append("blink"sv);
                            break;
                        default:
                            break;
                        }
                    }
                    text_style.text_decoration = decoration_builder.is_empty()
                        ? "none"_string
                        : MUST(decoration_builder.to_string());

                    auto fg = text_values->color_value();
                    text_style.color = MUST(String::from_byte_string(fg.to_byte_string_without_alpha()));
                    auto bg = background_values ? background_values->background_color_value(fg) : Color::Transparent;
                    if (bg.alpha() > 0)
                        text_style.background_color = MUST(String::from_byte_string(bg.to_byte_string_without_alpha()));

                    node_data.text_style.set(move(text_style));
                    document.intern_accessibility_text_style(node_data.text_style);

                    text_geometry_from_lines = fill_text_geometry(node_data, text_node, font, document, read);
                }
            }
        }
        if (keeps_records) {
            record_version = document.cache_accessibility_record(*value(), node_data);
            // Keep the text's geometry with its record right away, so the next build reuses it rather than computing it
            // again.
            if (text_geometry_from_lines) {
                auto const& text_node = static_cast<DOM::Text const&>(*value());
                if (auto row = text_row(text_node, document, read); row.has_value()) {
                    if (auto sources = text_geometry_sources(*row); sources.has_value())
                        geometry_version = keep_text_geometry(node_data, text_node, document, sources.release_value());
                }
            }
        }
    }
    node_data.parent_id = parent_id;

    HTML::FormAssociatedTextControlElement const* focused_control = nullptr;
    if (node_data.is_focused) {
        if (auto const* input = as_if<HTML::HTMLInputElement>(value().ptr()); input && (input->selection_or_range_applies() || input->type_state() == HTML::HTMLInputElement::TypeAttributeState::Email))
            focused_control = input;
        else
            focused_control = as_if<HTML::HTMLTextAreaElement>(value().ptr());
    }
    if (focused_control) {
        auto text = focused_control->relevant_value();
        auto view = text.utf16_view();
        auto offset = min(static_cast<size_t>(focused_control->selection_focus_offset()), view.length_in_code_units());
        // The caret of a password field is an offset into its mask.
        auto character_offset = node_data.is_password
            ? password_mask_offset(document, view, offset)
            : view.code_point_offset_of(offset);
        node_data.caret_offset = static_cast<i32>(character_offset);
    } else if (auto selection = document.get_selection()) {
        auto* focus_node = selection->focus_node().ptr();
        auto* anchor_node = selection->anchor_node().ptr();
        if (focus_node && focus_node == value().ptr()) {
            // DOM offsets into text nodes are UTF-16 code-unit offsets — but AT-SPI2 expects Unicode character offsets.
            // For ASCII and BMP, those two match; but they diverge for astral-plane code points (emoji, etc.) — where
            // one code point occupies two UTF-16 code units. So, convert using Utf16View::code_point_offset_of.
            auto utf16_offset_to_character_offset = [focus_node](u32 utf16_offset) -> i32 {
                if (!focus_node->is_text())
                    return static_cast<i32>(utf16_offset);
                auto const& text = static_cast<DOM::Text const&>(*focus_node).data();
                return static_cast<i32>(text.utf16_view().code_point_offset_of(utf16_offset));
            };
            node_data.caret_offset = utf16_offset_to_character_offset(selection->focus_offset());
            if (!selection->is_collapsed() && anchor_node == focus_node) {
                auto anchor_character_offset = utf16_offset_to_character_offset(selection->anchor_offset());
                node_data.selection_start = min(node_data.caret_offset, anchor_character_offset);
                node_data.selection_end = max(node_data.caret_offset, anchor_character_offset);
            }
        }
    }

    auto my_id = node_data.id;

    for (auto const& child : children()) {
        if (should_skip_child_in_node_data(*child))
            continue;
        node_data.child_ids.append(static_cast<i64>(child->value()->unique_id().value()));
    }

    // OPTIMIZATION: A node's bounds go out relative to its nearest ancestor that has bounds, so a layout that moves a
    //               subtree, or a scroll, changes the data of only the nodes at the top of it: see
    //               AccessibilityNodeData::bounds.
    if (node_data.bounds == Gfx::IntRect {}) {
        origin = parent_origin;
    } else {
        origin = node_data.bounds.location();
        node_data.bounds.translate_by(-parent_origin.x(), -parent_origin.y());
    }

    if (!tracker || tracker->note(node_data, record_version, geometry_version))
        out.append(move(node_data));
    return my_id;
}

void AccessibilityTreeNode::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_value);
    visitor.visit(m_children);
}

}
