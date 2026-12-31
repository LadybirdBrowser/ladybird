/*
 * Copyright (c) 2018-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, the SerenityOS developers.
 * Copyright (c) 2021-2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonValue.h>
#include <AK/StringBuilder.h>
#include <LibWeb/CSS/PropertyID.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/Dump.h>
#include <LibWeb/HTML/DocumentState.h>
#include <LibWeb/HTML/HTMLImageElement.h>
#include <LibWeb/HTML/HTMLTemplateElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Navigation.h>
#include <LibWeb/HTML/SessionHistoryEntry.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/Painting/PaintingRustBridge.h>
#include <LibWeb/SVG/SVGDecodedImageData.h>
#include <LibWeb/WebDriver/JSON.h>

namespace Web {

// NB: Implemented in Libraries/LibWeb/Bindings/Rust/src/css/exports.rs.
extern "C" void web_css_dump_style_sheets(DOM::Document const&);
extern "C" void web_css_dump_computed_styles(DOM::Document const&);
extern "C" void web_css_inspect_element(DOM::Node const&, u32 pseudo_element, u32 asked, bool include_inherited_rules, bool include_user_agent_rules, WebDriver::JSONBuilder&);

static void dump_session_history_entry(StringBuilder& builder, HTML::SessionHistoryEntry const& session_history_entry)
{
    builder.appendff("step=({}) url=({})", session_history_entry.step().get<int>(), session_history_entry.url());
    if (auto viewport_scroll_position = session_history_entry.scroll_position_data().viewport_scroll_position; viewport_scroll_position.has_value()) {
        builder.appendff(" viewport-scroll=({}, {})", viewport_scroll_position->x(), viewport_scroll_position->y());
    }
    builder.append('\n');
}

void dump_tree(HTML::LocalNavigable& navigable)
{
    StringBuilder builder;
    if (auto window = navigable.active_window()) {
        window->navigation()->for_each_entry([&](auto& entry) {
            dump_session_history_entry(builder, entry);
        });
    }
    dbgln("{}", builder.string_view());
}

void dump_tree(DOM::Node const& node)
{
    StringBuilder builder;
    dump_tree(builder, node);
    dbgln("{}", builder.string_view());
}

void dump_tree(StringBuilder& builder, DOM::Node const& node)
{
    static int indent = 0;
    for (int i = 0; i < indent; ++i)
        builder.append("  "sv);
    if (auto const* element = as_if<DOM::Element>(node)) {
        auto namespace_prefix = [&] -> Utf16FlyString {
            auto const& namespace_uri = element->namespace_uri();
            if (!namespace_uri.has_value() || node.document().is_default_namespace(namespace_uri->view()))
                return ""_utf16_fly_string;
            if (namespace_uri == Namespace::HTML)
                return "html:"_utf16_fly_string;
            if (namespace_uri == Namespace::SVG)
                return "svg:"_utf16_fly_string;
            if (namespace_uri == Namespace::MathML)
                return "mathml:"_utf16_fly_string;
            return *namespace_uri;
        }();

        builder.appendff("<{}{}", namespace_prefix, element->local_name());
        element->for_each_attribute([&](Utf16FlyString const& name, Utf16View value) {
            builder.appendff(" {}={}", name, value);
        });
        builder.append(">\n"sv);
        if (element->associated_shadow_host_pseudo_element().has_value()) {
            for (int i = 0; i < indent; ++i)
                builder.append("  "sv);
            builder.appendff("  (pseudo-element: {})\n", CSS::pseudo_element_name(element->associated_shadow_host_pseudo_element().value()));
        }
    } else if (auto const* text = as_if<DOM::Text>(node)) {
        builder.appendff("\"{}\"\n", DOM::data_of(*text));
    } else {
        builder.appendff("{}\n", node.node_name());
    }
    ++indent;
    if (auto const* element = as_if<DOM::Element>(node); element && element->shadow_root())
        dump_tree(builder, *element->shadow_root());
    if (auto const* image = as_if<HTML::HTMLImageElement>(node)) {
        if (auto svg_data = HTML::shown_image_data_of(*image); svg_data && svg_data->is_vector()) {
            ++indent;
            for (int i = 0; i < indent; ++i)
                builder.append("  "sv);
            builder.append("(SVG-as-image isolated context)\n"sv);
            dump_tree(builder, svg_data->svg_document());
            --indent;
        }
    }
    if (auto const* template_element = as_if<HTML::HTMLTemplateElement>(node)) {
        for (int i = 0; i < indent; ++i)
            builder.append("  "sv);
        builder.append("(template content)\n"sv);
        dump_tree(builder, HTML::template_contents(*template_element));
        builder.append("(template normal subtree)\n"sv);
    }
    node.for_each_child([&](auto const& child) {
        dump_tree(builder, child);
        return IterationDecision::Continue;
    });
    --indent;
}

void dump_tree(Layout::Node const& layout_node)
{
    StringBuilder builder;
    dump_tree(builder, layout_node, true);
    dbgln("{}", builder.string_view());
}

void dump_tree(StringBuilder& builder, Layout::Node const& layout_node, bool interactive)
{
    Painting::dump_layout_tree(builder, layout_node, interactive);
}

void dump_style_sheets(DOM::Document const& document)
{
    web_css_dump_style_sheets(document);
}

void dump_css_errors()
{
    CSS::Parser::ValueParserFFI::rust_css_dump_parse_errors();
}

void dump_computed_styles(DOM::Document const& document)
{
    web_css_dump_computed_styles(document);
}

JsonValue inspect_element(DOM::Element const& element, Optional<CSS::PseudoElement> pseudo_element, WebView::DOMNodeProperties::Type asked, bool include_inherited_rules, bool include_user_agent_rules)
{
    return WebDriver::build_json_value([&](WebDriver::JSONBuilder& builder) {
        web_css_inspect_element(element, pseudo_element.has_value() ? to_underlying(*pseudo_element) : NumericLimits<u8>::max(),
            to_underlying(asked), include_inherited_rules, include_user_agent_rules, builder);
    });
}

Utf16String serialize_dom_tree(DOM::Node const& node)
{
    return Utf16String::adopt_raw(DOM::RustFFI::rust_devtools_serialize_dom_tree(&node));
}

bool dom_tree_layout_is_up_to_date(DOM::Node const& node)
{
    return DOM::RustFFI::rust_devtools_dom_tree_layout_is_up_to_date(&node);
}

Utf16String inspect_dom_tree(DOM::Document const& document)
{
    return Utf16String::adopt_raw(DOM::RustFFI::rust_devtools_inspect_dom_tree(&document));
}

static JsonValue parse_raw_json(size_t raw)
{
    return MUST(JsonValue::from_string(Utf16String::adopt_raw(raw).to_utf8()));
}

JsonValue inspect_grid_layouts(DOM::Node const& root)
{
    return parse_raw_json(DOM::RustFFI::rust_devtools_inspect_grid_layouts(&root));
}

JsonValue inspect_current_grid(DOM::Node const& node)
{
    return parse_raw_json(DOM::RustFFI::rust_devtools_inspect_current_grid(&node));
}

JsonValue inspect_current_flexbox(DOM::Node const& node, bool only_look_at_parents)
{
    return parse_raw_json(DOM::RustFFI::rust_devtools_inspect_current_flexbox(&node, only_look_at_parents));
}

}
