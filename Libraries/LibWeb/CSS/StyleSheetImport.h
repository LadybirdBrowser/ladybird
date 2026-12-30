/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/RefCounted.h>
#include <LibGC/Cell.h>
#include <LibGC/CellAllocator.h>
#include <LibWeb/CSS/RustImportRule.h>
#include <LibWeb/CSS/StyleSheetState.h>
#include <LibWeb/CSS/URL.h>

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
    RustRule const& native_rule() const;
    URL const& url() const;
    Utf16String const& href() const { return url().url(); }

    StyleSheetState* parent_style_sheet() const { return m_parent_style_sheet.ptr(); }
    Optional<::URL::URL> const& requested_url() const { return m_requested_url; }
    StyleSheetState* loaded_style_sheet() const { return m_style_sheet.ptr(); }
    void set_parent_style_sheet(StyleSheetState*);

    // The CSSImportRule.
    Bindings::RustInterfaceCell& cssom_rule() const;
    void visit_edges(GC::Cell::Visitor&);

    StyleSheetState::LoadingState loading_state() const { return m_loading_state; }
    void set_loading_state(StyleSheetState::LoadingState);

    void did_parse_style_sheet(StyleSheetState const& parent_style_sheet, RustRuleList, ::URL::URL, ReferrerPolicy::ReferrerPolicy, bool is_cors_same_origin);
    void finish_loading();

private:
    StyleSheetImport(u64 identity, RustImportRule, RustMediaList, GC::Ptr<DOM::Document>);
    void fetch();
    void set_style_sheet(NonnullRefPtr<StyleSheetState>);

    StyleSheetState::LoadingState m_loading_state { StyleSheetState::LoadingState::Unloaded };
    u64 m_identity;
    mutable Optional<RustRule> m_native_rule;
    RustImportRule m_rule;
    mutable Optional<URL> m_cached_url;
    Optional<::URL::URL> m_requested_url;
    GC::Ptr<DOM::Document> m_document;
    WeakPtr<StyleSheetState> m_parent_style_sheet;
    RustMediaList m_media_list;
    RefPtr<StyleSheetState> m_style_sheet;
    mutable GC::Weak<Bindings::RustInterfaceCell> m_cssom_rule;
};

// What the CSSImportRule of an import and its fetch hold it by, as they are cells that keep it alive and trace its
// edges.
class StyleSheetImportCell final : public GC::Cell {
    GC_CELL(StyleSheetImportCell, GC::Cell);
    GC_DECLARE_ALLOCATOR(StyleSheetImportCell);

public:
    [[nodiscard]] static GC::Ref<StyleSheetImportCell> create(NonnullRefPtr<StyleSheetImport>, RefPtr<StyleSheetState> loading_parent_style_sheet = {});

    StyleSheetImport& import() const { return *m_import; }
    StyleSheetState const* loading_parent_style_sheet() const { return m_loading_parent_style_sheet; }

private:
    StyleSheetImportCell(NonnullRefPtr<StyleSheetImport> import, RefPtr<StyleSheetState> loading_parent_style_sheet)
        : m_import(move(import))
        , m_loading_parent_style_sheet(move(loading_parent_style_sheet))
    {
    }

    virtual void visit_edges(GC::Cell::Visitor&) override;

    NonnullRefPtr<StyleSheetImport> m_import;
    // The style sheet that held the import as its fetch began, for the fetch only. The import may leave it meanwhile.
    RefPtr<StyleSheetState> m_loading_parent_style_sheet;
};

}
