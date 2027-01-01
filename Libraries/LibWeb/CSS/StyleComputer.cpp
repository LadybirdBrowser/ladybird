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
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleSheetIdentifier.h>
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
#include <LibWeb/Layout/RenderDocument.h>
#include <LibWeb/MathML/MathMLElement.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/SVG/SVGUseElement.h>
#include <LibWeb/StyleValueRustFFI.h>
#include <LibWeb/ValueParserRustFFI.h>
#include <math.h>

namespace Web::CSS {

GC_DEFINE_ALLOCATOR(StyleComputer);

StyleComputer::StyleComputer(DOM::Document& document)
    : m_document(document)
    , m_style_engine(this)
{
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

}
