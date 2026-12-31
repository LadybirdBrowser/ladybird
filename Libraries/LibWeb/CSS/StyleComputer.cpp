/*
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, the SerenityOS developers.
 * Copyright (c) 2021-2026, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2024, Matthew Olsson <mattco@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/BinarySearch.h>
#include <AK/BuiltinWrappers.h>
#include <AK/Debug.h>
#include <AK/Error.h>
#include <AK/Find.h>
#include <AK/FixedBitmap.h>
#include <AK/Function.h>
#include <AK/HashMap.h>
#include <AK/HashTable.h>
#include <AK/JsonObject.h>
#include <AK/Math.h>
#include <AK/NeverDestroyed.h>
#include <AK/NonnullRawPtr.h>
#include <AK/QuickSort.h>
#include <AK/Utf8View.h>
#include <LibGC/Heap.h>
#include <LibWeb/CSS/FontComputer.h>
#include <LibWeb/CSS/PropertyNameAndID.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleSheetIdentifier.h>
#include <LibWeb/ComputedValuesRustFFI.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/HTML/AttributeNames.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/HTMLBRElement.h>
#include <LibWeb/HTML/HTMLImageElement.h>
#include <LibWeb/HTML/HTMLSlotElement.h>
#include <LibWeb/HTML/Parser/HTMLParser.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/Layout/LayoutRustBridge.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Layout/NodeArena.h>
#include <LibWeb/MathML/MathMLElement.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/SVG/SVGUseElement.h>
#include <LibWeb/StyleValueRustFFI.h>
#include <LibWeb/ValueParserRustFFI.h>
#include <math.h>

namespace Web::CSS {

// NB: Implemented in Libraries/LibWeb/Bindings/Rust/src/css/devtools_applied_rules.rs.

GC_DEFINE_ALLOCATOR(StyleComputer);

StyleComputer::StyleComputer(DOM::Document& document)
    : m_document(document)
    , m_style_engine(this)
{
}

ComputedStyleRecordView StyleComputer::computed_style_record_view(InstalledStyle const& style) const
{
    if (!style)
        return {};
    // NB: The view holds the style it reads, so it reads it however long it lives.
    return ComputedStyleRecordView { style };
}

// Registration is where an element's publications keyed by its style node begin: an attribute written before it had one
// published nothing.
void StyleEngineFFI::web_css_publish_attribute_facts_of_registered_element(DOM::Node const* node)
{
    auto& element = const_cast<DOM::Element&>(as<DOM::Element>(*node));
    if (element.is_svg_element())
        Layout::RustFFI::rust_svg_publish_attribute_facts(element.document().layout_node_arena().host(), &element);
    else if (auto* mathml_element = as_if<MathML::MathMLElement>(element))
        DOM::RustFFI::rust_mathml_publish_attribute_facts(mathml_element->document().layout_node_arena().host(), mathml_element);
}

void StyleComputer::for_each_shadow_root(Function<void(DOM::ShadowRoot&)> const& callback) const
{
    auto* host = m_style_engine.host();
    auto last_tree_scope = StyleEngineFFI::style_engine_last_tree_scope(host);
    u32 tree_scope = 0;
    while (auto* shadow_root = StyleEngineFFI::style_engine_next_numbered_shadow_root(host, m_document.ptr(), &tree_scope, last_tree_scope))
        callback(as<DOM::ShadowRoot>(*shadow_root));
}

void StyleComputer::prepare_elements_for_style_computation()
{
    HTML::ForbidScript forbid_script { HTML::main_thread_event_loop() };

    for (;;) {
        auto elements = m_style_engine.take_elements_awaiting_preparation_for_style_computation();
        if (elements.is_empty())
            break;
        for (auto style_node : elements) {
            auto element = element_for_style_node(style_node);
            if (!element || !element->is_connected())
                continue;
            if (is<SVG::SVGUseElement>(*element))
                DOM::RustFFI::rust_svg_use_element_prepare_for_style_computation(element.ptr());
            else if (is<HTML::HTMLDetailsElement>(*element))
                DOM::RustFFI::rust_html_details_create_default_summary_if_needed(element.ptr());
            else if (is<HTML::HTMLImageElement>(*element))
                DOM::RustFFI::rust_html_image_create_alt_text_shadow_tree_if_needed(element.ptr());
        }
    }
}

void StyleComputer::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_document);
    m_style_engine.visit_edges(visitor);
    StyleEngineFFI::style_engine_visit_style_nodes(m_style_engine.host(), &visitor);
}

template<size_t length>
static constexpr Utf16View utf16_view(char16_t const (&string)[length])
{
    return { string, length - 1 };
}

Optional<Utf16String> StyleComputer::user_agent_style_sheet_source(Utf16View name)
{
    using Parser::ValueParserFFI::UserAgentStyleSheetKind;

    auto source_text = [](UserAgentStyleSheetKind kind) {
        return Utf16String::adopt_raw(Parser::ValueParserFFI::rust_preparsed_user_agent_stylesheet_source_text(kind));
    };

    if (name == utf16_view(u"CSS/Default.css"))
        return source_text(UserAgentStyleSheetKind::Default);
    if (name == utf16_view(u"CSS/QuirksMode.css"))
        return source_text(UserAgentStyleSheetKind::QuirksMode);
    if (name == utf16_view(u"MathML/Default.css"))
        return source_text(UserAgentStyleSheetKind::MathML);
    if (name == utf16_view(u"SVG/Default.css"))
        return source_text(UserAgentStyleSheetKind::SVG);
    return {};
}

u8 StyleEngineFFI::web_css_preferred_color_scheme(DOM::Node const* document)
{
    return to_underlying(as<DOM::Document>(*document).page().preferred_color_scheme());
}

u64 StyleEngineFFI::web_css_timeline_declarations_generation(DOM::Node const* document)
{
    return as<DOM::Document>(*document).timeline_declarations_generation();
}

bool StyleEngineFFI::web_css_is_in_rendering_update(DOM::Node const* document)
{
    auto const& event_loop = HTML::main_thread_event_loop();
    return event_loop.running_rendering_task() || event_loop.has_rendering_update_in_flight_of(as<DOM::Document>(*document));
}

// The FontStyleKeyword discriminants cross the boundary as the mapped keyword code; pin them.
static_assert(to_underlying(FontStyleKeyword::Normal) == 0);
static_assert(to_underlying(FontStyleKeyword::Italic) == 1);
static_assert(to_underlying(FontStyleKeyword::Left) == 2);
static_assert(to_underlying(FontStyleKeyword::Right) == 3);
static_assert(to_underlying(FontStyleKeyword::Oblique) == 4);

}
