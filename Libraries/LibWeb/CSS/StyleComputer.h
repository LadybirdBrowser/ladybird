/*
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2024, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/OwnPtr.h>
#include <AK/Utf16String.h>
#include <AK/Utf16View.h>
#include <AK/WeakPtr.h>
#include <LibGC/Weak.h>
#include <LibWeb/CSS/CascadeOrigin.h>
#include <LibWeb/CSS/ComputedStyleWorkingSet.h>
#include <LibWeb/CSS/ComputedValues.h>
#include <LibWeb/CSS/CustomPropertyData.h>
#include <LibWeb/CSS/InstalledStyle.h>
#include <LibWeb/CSS/PresentationalHint.h>
#include <LibWeb/CSS/RustDeclarationBlock.h>
#include <LibWeb/CSS/Selector.h>
#include <LibWeb/CSS/StyleInvalidation.h>
#include <LibWeb/CSS/StyleScope.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

#include <LibWeb/CSS/StyleEngineBridge.h>

namespace Web::CSS {

class WEB_API StyleComputer final : public GC::Cell {
    GC_CELL(StyleComputer, GC::Cell);
    GC_DECLARE_ALLOCATOR(StyleComputer);

public:
    static Optional<Utf16String> user_agent_style_sheet_source(Utf16View name);

    static Vector<PresentationalHint> collect_presentational_hint_properties(DOM::AbstractElement);

    explicit StyleComputer(DOM::Document&);
    virtual ~StyleComputer() override = default;

    DOM::Document& document() { return m_document; }
    DOM::Document const& document() const { return m_document; }

    // Interns the document's own style, the viewport's, which no element holds.
    [[nodiscard]] StyleRecordID intern_document_style(Layout::BegunRead const&) const;

    // The style of a pseudo-element the element holds no style for, as the style engine derives it for one read alone;
    // null where the engine leaves the read to C++.
    [[nodiscard]] JsonValue collect_devtools_applied_style_rules(Layout::BegunRead const& read, DOM::AbstractElement, bool include_inherited, bool include_user_agent_styles);

    // The way back from a StyleEngine rule identity to what that rule contributes to the cascade.
    // Matching in the engine answers with identities; the cascade needs a declaration and the place
    // it sits in. Rust owns the rule data and per-document identities; this side resolves only
    // the source's document/loading state.
    // DevTools resolves native identities to CSSOM wrappers only when requested.

    static CSSPixels default_user_font_size();

    void begin_style_update() const { StyleEngineFFI::style_engine_begin_style_update_scope(m_style_engine.host()); }
    void end_style_update() const { StyleEngineFFI::style_engine_end_style_update_scope(m_style_engine.host()); }

    [[nodiscard]] ComputedStyleRecordView computed_style_record_view(InstalledStyle const&) const;
    void begin_style_record_view_epoch() const { StyleEngineFFI::style_engine_begin_style_record_view_epoch(m_style_engine.host()); }
    void end_style_record_view_epoch() const { StyleEngineFFI::style_engine_end_style_record_view_epoch(m_style_engine.host()); }

private:
    virtual void visit_edges(Visitor&) override;

public:
    // The document's StyleEngine.
    [[nodiscard]] StyleEngine& style_engine() { return m_style_engine; }
    [[nodiscard]] StyleEngine const& style_engine() const { return m_style_engine; }

    // The node a style node identity names, which the document's style engine host keeps.
    [[nodiscard]] GC::Ptr<DOM::Node> node_for_style_node(StyleNodeID style_node_id) const { return StyleEngineFFI::style_engine_node_for_style_node(m_style_engine.host(), style_node_id.value()); }
    [[nodiscard]] GC::Ptr<DOM::Element> element_for_style_node(StyleNodeID style_node_id) const { return as_if<DOM::Element>(node_for_style_node(style_node_id).ptr()); }
    [[nodiscard]] GC::Ptr<DOM::Node> node_for_lane_style_node(StyleNodeID style_node_id) const { return StyleEngineFFI::style_engine_node_for_lane_style_node(m_style_engine.host(), style_node_id.value()); }
    void prepare_elements_for_style_computation();

    // Each shadow root a tree scope numbers, while it lives and still belongs to this document, in the order of the
    // scopes. A scope numbered during the walk is not visited.
    void for_each_shadow_root(Function<void(DOM::ShadowRoot&)> const&) const;

private:
    GC::Ref<DOM::Document> m_document;
    mutable StyleEngine m_style_engine;
};

}
