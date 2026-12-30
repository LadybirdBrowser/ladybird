/*
 * Copyright (c) 2021, the SerenityOS developers.
 * Copyright (c) 2021-2026, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2022-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2025, Lorenz Ackermann <me@lorenzackermann.xyz>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibGC/Root.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/CSS/StyleSheetImport.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/StyleEngineRustFFI.h>

namespace Web::CSS {

using Parser::ValueParserFFI::NativeRule;

// NB: Implemented in Libraries/LibWeb/Bindings/Rust/src/css/exports.rs.
extern "C" void* web_css_import_rule_create(NativeRule const* rule, void* import, void* sheet);

// NB: Implemented in Libraries/LibWeb/Bindings/Rust/src/css/style_sheet_import.rs.
extern "C" bool web_css_fetch_an_import(StyleSheetImportCell&, DOM::Document&, Parser::ValueParserFFI::NativeStyleSheet const* parent_style_sheet, NativeRule const*);

// NB: What the implementation of CSSImportRule and of the fetch of an import in Rust ask of the C++ code of LibWeb.
extern "C" {
void* web_css_import_style_sheet(void* import);
void web_css_import_start_loading(StyleSheetImportCell&);
void web_css_import_set_style_sheet(StyleSheetImportCell&, Parser::ValueParserFFI::NativeStyleSheet const*);
void web_css_import_finish_loading(StyleSheetImportCell&);
}

GC_DEFINE_ALLOCATOR(StyleSheetImportCell);

GC::Ref<StyleSheetImportCell> StyleSheetImportCell::create(NonnullRefPtr<StyleSheetImport> import)
{
    return GC::Heap::the().allocate<StyleSheetImportCell>(move(import));
}

void StyleSheetImportCell::visit_edges(GC::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    m_import->visit_edges(visitor);
}

void* web_css_import_style_sheet(void* import)
{
    auto* sheet = static_cast<StyleSheetImportCell*>(static_cast<GC::Cell*>(import))->import().loaded_style_sheet();
    return sheet ? &sheet->cssom_sheet() : nullptr;
}

void web_css_import_start_loading(StyleSheetImportCell& cell)
{
    cell.import().start_loading();
}

void web_css_import_set_style_sheet(StyleSheetImportCell& cell, Parser::ValueParserFFI::NativeStyleSheet const* sheet)
{
    cell.import().set_style_sheet(sheet);
}

void web_css_import_finish_loading(StyleSheetImportCell& cell)
{
    cell.import().finish_loading();
}

NonnullRefPtr<StyleSheetImport> StyleSheetImport::create(RustRuleView const& rule, GC::Ptr<DOM::Document> document)
{
    return adopt_ref(*new StyleSheetImport(rule.identity(), rule.import_rule(), document));
}

StyleSheetImport::StyleSheetImport(u64 identity, RustRule rule, GC::Ptr<DOM::Document> document)
    : m_identity(identity)
    , m_rule(move(rule))
    , m_document(document)
{
}

void StyleSheetImport::set_loading_state(StyleSheetState::LoadingState loading_state)
{
    m_loading_state = loading_state;
    if (loading_state == StyleSheetState::LoadingState::Loaded || loading_state == StyleSheetState::LoadingState::Error) {
        if (auto style_sheet = m_parent_style_sheet.strong_ref())
            style_sheet->check_if_loading_completed();
    }
}

void StyleSheetImport::visit_edges(GC::Cell::Visitor& visitor)
{
    // NB: The parent is a weak back-reference, not an owning edge.
    visitor.ignore(m_parent_style_sheet);
    visitor.visit(m_document);
    visitor.visit(m_style_sheet);
    visitor.visit(m_cssom_rule.ptr());
}

Bindings::RustInterfaceCell& StyleSheetImport::cssom_rule() const
{
    if (!m_cssom_rule) {
        auto import = StyleSheetImportCell::create(const_cast<StyleSheetImport&>(*this));
        auto* sheet = parent_style_sheet();
        m_cssom_rule = static_cast<Bindings::RustInterfaceCell*>(web_css_import_rule_create(m_rule.handle(), static_cast<GC::Cell*>(import.ptr()), sheet ? &sheet->cssom_sheet() : nullptr));
    }
    return *m_cssom_rule;
}

void StyleSheetImport::set_parent_style_sheet(StyleSheetState* parent_style_sheet)
{
    if (m_parent_style_sheet) {
        m_parent_style_sheet->native_sheet().set_import(m_identity, nullptr);
        if (m_style_sheet && m_parent_style_sheet.ptr() != parent_style_sheet) {
            for (auto owner : m_parent_style_sheet->owning_documents_or_shadow_roots())
                StyleEngineFFI::rust_style_sheet_remove_owner(m_style_sheet->native_sheet().handle(), owner.ptr());
        }
        m_parent_style_sheet->remove_critical_subresource(*this);
    }

    m_parent_style_sheet = parent_style_sheet;
    if (m_style_sheet)
        m_style_sheet->set_parent_css_style_sheet(parent_style_sheet);

    if (m_parent_style_sheet)
        m_parent_style_sheet->add_critical_subresource(*this);

    if (m_style_sheet && parent_style_sheet) {
        parent_style_sheet->native_sheet().set_import(m_identity, m_style_sheet->native_sheet().handle());
        for (auto owning_document_or_shadow_root : parent_style_sheet->owning_documents_or_shadow_roots())
            StyleEngineFFI::rust_style_sheet_add_owner(m_style_sheet->native_sheet().handle(), owning_document_or_shadow_root.ptr());
    }

    if (loading_state() != StyleSheetState::LoadingState::Unloaded)
        return;

    // Only try to fetch if we now have a parent
    if (parent_style_sheet)
        fetch();
}

void StyleSheetImport::fetch()
{
    if (!web_css_fetch_an_import(StyleSheetImportCell::create(*this), *m_document, m_parent_style_sheet->native_sheet().handle(), m_rule.handle()))
        set_loading_state(StyleSheetState::LoadingState::Loaded);
}

void StyleSheetImport::start_loading()
{
    // NB: Track pending import rules for stylesheet load accounting.
    m_document->add_pending_css_import_rule({}, *this);
    set_loading_state(StyleSheetState::LoadingState::Loading);
}

void StyleSheetImport::finish_loading()
{
    m_document->remove_pending_css_import_rule({}, *this);
    if (!m_style_sheet) {
        set_loading_state(StyleSheetState::LoadingState::Error);
        return;
    }
    if (loading_state() == StyleSheetState::LoadingState::Error)
        return;
    // If we have no critical subresources, or they're loaded already, we can report that immediately.
    auto sheet_loading_state = m_style_sheet->loading_state();
    if (sheet_loading_state == StyleSheetState::LoadingState::Loaded || sheet_loading_state == StyleSheetState::LoadingState::Error)
        set_loading_state(sheet_loading_state);
}

void StyleSheetImport::set_style_sheet(Parser::ValueParserFFI::NativeStyleSheet const* native_sheet)
{
    // NB: The sheet has its parent before its own imports start to load, which must not import one that imports them.
    if (m_parent_style_sheet)
        m_parent_style_sheet->native_sheet().set_import(m_identity, native_sheet);
    m_style_sheet = StyleSheetState::create(native_sheet, m_document);
    m_style_sheet->set_parent_css_style_sheet(m_parent_style_sheet.ptr());
    m_style_sheet->set_owner_import(*this);
    if (m_parent_style_sheet) {
        m_style_sheet->set_owner_node(m_parent_style_sheet->owner_node());
        for (auto owning_document_or_shadow_root : m_parent_style_sheet->owning_documents_or_shadow_roots())
            StyleEngineFFI::rust_style_sheet_add_owner(m_style_sheet->native_sheet().handle(), owning_document_or_shadow_root.ptr());
    }

    // The rules the import brings in arrive now, at the position the import already holds.
    if (m_parent_style_sheet)
        StyleEngineFFI::rust_sheet_record_rule_inserted(m_parent_style_sheet->native_sheet().handle(), nullptr, m_identity);
    m_style_sheet->invalidate_owners();
}

}
