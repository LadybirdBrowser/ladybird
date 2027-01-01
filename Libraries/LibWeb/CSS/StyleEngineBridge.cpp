/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/StdLibExtras.h>
#include <AK/Time.h>
#include <LibWeb/CSS/FontComputer.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleEngineBridge.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/HTMLMediaElement.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Page/RenderingStats.h>
#include <LibWeb/StyleValueRustFFI.h>

namespace Web::CSS {

static_assert(!IsMoveConstructible<StyleEngine>);
// NB: The engine reads the nodes a GC::Ref<DOM::Node> names as the pointers they hold.
static_assert(sizeof(GC::Ref<DOM::Node>) == sizeof(DOM::Node*));
static_assert(!IsMoveAssignable<StyleEngine>);

StyleEngine::StyleEngine(StyleComputer* style_computer)
    : m_render_document(Layout::RenderDocument::create())
    , m_style_computer(style_computer)
{
}

StyleEngine::~StyleEngine() = default;

void StyleEngine::visit_edges(GC::Cell::Visitor& visitor)
{
    visitor.visit(m_style_computer);
}

bool StyleEngine::has_starting_style_rules()
{
    return StyleEngineFFI::style_engine_document_has_starting_style_rules(&m_style_computer->document());
}

bool StyleEngine::has_size_dependent_starting_style()
{
    return StyleEngineFFI::style_engine_document_has_size_dependent_starting_style(&m_style_computer->document());
}

void StyleEngineFFI::web_css_request_frame(DOM::Node const* node)
{
    auto& document = const_cast<DOM::Document&>(as<DOM::Document>(*node));
    set_rendering_pending(document, RenderingPendingReason::NeedsRenderingUpdate, 1);
    document.page().client().request_frame();
}

bool StyleEngine::has_recorded_input() const
{
    return StyleEngineFFI::style_engine_has_recorded_input(host());
}

bool StyleEngine::has_pending_transaction(Layout::BegunRead const& read) const
{
    return StyleEngineFFI::rust_css_has_pending_style_transaction(&m_style_computer->document(), &read);
}

}
