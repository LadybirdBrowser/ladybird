/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/RefCounted.h>
#include <LibGC/Cell.h>
#include <LibGC/CellAllocator.h>
#include <LibWeb/CSS/RustRule.h>
#include <LibWeb/CSS/StyleSheetState.h>

namespace Web::CSS {

// Main-thread resource state for a native @import, shared by its sheet, pending requests, and
// any CSSOM wrapper. The parsed rule data remains owned by Rust. Owners trace its referenced
// GC objects through visit_edges().
class WEB_API StyleSheetImport final
    : public RefCounted<StyleSheetImport>
    , public Weakable<StyleSheetImport> {
public:
    static NonnullRefPtr<StyleSheetImport> create(RustRuleView const&, GC::Ptr<DOM::Document>);

    u64 identity() const { return m_identity; }

    StyleSheetState* parent_style_sheet() const { return m_parent_style_sheet.ptr(); }
    StyleSheetState* loaded_style_sheet() const { return m_style_sheet.ptr(); }
    void set_parent_style_sheet(StyleSheetState*);

    // The CSSImportRule.
    Bindings::RustInterfaceCell& cssom_rule() const;
    void visit_edges(GC::Cell::Visitor&);

    StyleSheetState::LoadingState loading_state() const { return m_loading_state; }
    void set_loading_state(StyleSheetState::LoadingState);

    void start_loading();
    void set_style_sheet(Parser::ValueParserFFI::NativeStyleSheet const*);
    void finish_loading();

private:
    StyleSheetImport(u64 identity, RustRule, GC::Ptr<DOM::Document>);
    void fetch();

    StyleSheetState::LoadingState m_loading_state { StyleSheetState::LoadingState::Unloaded };
    u64 m_identity;
    RustRule m_rule;
    GC::Ptr<DOM::Document> m_document;
    WeakPtr<StyleSheetState> m_parent_style_sheet;
    RefPtr<StyleSheetState> m_style_sheet;
    mutable GC::Weak<Bindings::RustInterfaceCell> m_cssom_rule;
};

// What the CSSImportRule of an import and its fetch hold it by, as they are cells that keep it alive and trace its
// edges.
class StyleSheetImportCell final : public GC::Cell {
    GC_CELL(StyleSheetImportCell, GC::Cell);
    GC_DECLARE_ALLOCATOR(StyleSheetImportCell);

public:
    [[nodiscard]] static GC::Ref<StyleSheetImportCell> create(NonnullRefPtr<StyleSheetImport>);

    StyleSheetImport& import() const { return *m_import; }

private:
    explicit StyleSheetImportCell(NonnullRefPtr<StyleSheetImport> import)
        : m_import(move(import))
    {
    }

    virtual void visit_edges(GC::Cell::Visitor&) override;

    NonnullRefPtr<StyleSheetImport> m_import;
};

}
