/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2019-2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024, Tim Ledbetter <timledbetter@gmail.com>
 * Copyright (c) 2026, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Badge.h>
#include <AK/Function.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/NonnullRefPtr.h>
#include <AK/OwnPtr.h>
#include <AK/RefPtr.h>
#include <AK/Utf16View.h>
#include <AK/WeakPtr.h>
#include <AK/Weakable.h>
#include <LibGC/Cell.h>
#include <LibGC/Member.h>
#include <LibGC/Weak.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/CSS/RustMediaList.h>
#include <LibWeb/CSS/RustStyleSheet.h>
#include <LibWeb/Export.h>
#include <LibWeb/TraversalOrder.h>
#include <LibWebCommon/WebIDL/Types.h>

namespace Web::CSS::StyleEngineFFI {

struct StyleRuleCache;

}

namespace Web::CSS {

class StyleSheetImport;
class StyleScope;

// Document attachment, resource loading, and style-engine integration for a Rust stylesheet.
// This is not a CSSOM object. Only cssom_sheet() creates its JavaScript-facing facade.
// Documents and import loaders own this state. Back-references are weak; lazy CSSOM
// facades retain the observable owner chain. The parsed graph is owned by Rust.
class WEB_API StyleSheetState final : public RefCounted<StyleSheetState>
    , public Weakable<StyleSheetState> {
public:
    enum class LoadingState : u8 {
        Unloaded,
        Loading,
        Loaded,
        Error,
    };

    // Adopts an owned reference to the sheet.
    [[nodiscard]] static NonnullRefPtr<StyleSheetState> create(Parser::ValueParserFFI::NativeStyleSheet const*, GC::Ptr<DOM::Document>);

    enum class IsContentBlocker {
        No,
        Yes,
    };
    [[nodiscard]] static NonnullRefPtr<StyleSheetState> parse(GC::Ptr<DOM::Document>, Utf16View text, IsContentBlocker = IsContentBlocker::No);

    ~StyleSheetState();

    void visit_edges(GC::Cell::Visitor&);
    size_t external_memory_size() const;

    StyleSheetImport* owner_import() const { return m_owner_import.ptr(); }
    void set_owner_import(RefPtr<StyleSheetImport>);

    // The CSSStyleSheet.
    Bindings::RustInterfaceCell& cssom_sheet() const;

    RustStyleSheet const& native_sheet() const { return m_native_sheet; }

    // NB: For a test of what an edit of the rules does to a sheet that shares them. Returns whether the rule was inserted.
    bool insert_rule(Utf16View rule, size_t index);

    void recalculate_rule_caches();

    ReadonlySpan<GC::Member<DOM::Node>> owning_documents_or_shadow_roots() const;
    void invalidate_owners();
    GC::Ptr<DOM::Document> owning_document() const;
    void set_disabled(bool);

    StyleSheetImport* import_for_rule(u64 identity) const;

    void add_critical_subresource(StyleSheetImport&);
    void remove_critical_subresource(StyleSheetImport&);
    LoadingState loading_state() const;
    void check_if_loading_completed();

    // The sheet's StyleEngine program handle, one-based, or 0 while it has none.
    [[nodiscard]] SheetID style_engine_sheet_id() const;

    // Whether the sheet's rules are compiled in a program the document's sheets with the same contents share.
    [[nodiscard]] bool shares_compiled_style_sheet() const;

    DOM::Element* owner_node() const;
    void set_owner_node(DOM::Element*);

    void set_media(Utf16View);

    StyleSheetState* parent_style_sheet() { return m_parent_style_sheet.ptr(); }
    StyleSheetState const* parent_style_sheet() const { return m_parent_style_sheet.ptr(); }
    void set_parent_css_style_sheet(StyleSheetState*);

private:
    StyleSheetState(Parser::ValueParserFFI::NativeStyleSheet const*, GC::Ptr<DOM::Document>);

    void update_owner_chain();

    RustStyleSheet m_native_sheet;
    mutable GC::Weak<Bindings::RustInterfaceCell> m_cssom_sheet;
    WeakPtr<StyleSheetState> m_parent_style_sheet;

    Vector<NonnullRefPtr<StyleSheetImport>> m_import_rules;
    HashMap<u64, NonnullRefPtr<StyleSheetImport>> m_imports;

    WeakPtr<StyleSheetImport> m_owner_import;

    Vector<StyleSheetImport&> m_critical_subresources;

    bool m_visiting_edges { false };
};

}
