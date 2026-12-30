/*
 * Copyright (c) 2021, the SerenityOS developers.
 * Copyright (c) 2021-2026, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2022-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2025, Lorenz Ackermann <me@lorenzackermann.xyz>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Debug.h>
#include <AK/ScopeGuard.h>
#include <LibFetch/ReferrerPolicy/AbstractOperations.h>
#include <LibGC/Heap.h>
#include <LibGC/Root.h>
#include <LibWeb/CSS/Fetch.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/CSS/StyleSheetImport.h>
#include <LibWeb/CSS/StyleValues/URLStyleValue.h>
#include <LibWeb/CSS/Supports.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/StyleEngineRustFFI.h>

namespace Web::CSS {

using Parser::ValueParserFFI::NativeRule;

// NB: Implemented in Libraries/LibWeb/Bindings/Rust/src/css/exports.rs.
extern "C" void* web_css_import_rule_create(NativeRule const* rule, void* import, void* sheet);

// NB: Implemented in Libraries/LibWeb/Bindings/Rust/src/css/style_sheet_import.rs.
extern "C" GC::Cell* web_css_import_process_response_steps_create(StyleSheetImportCell&, DOM::Document&);

// NB: What the implementation of CSSImportRule and of the fetch of an import in Rust ask of the C++ code of LibWeb.
extern "C" {
void* web_css_import_style_sheet(void* import);
void web_css_import_did_parse_style_sheet(StyleSheetImportCell&, Parser::ValueParserFFI::NativeRuleList const* rules, ::URL::FFI::RustUrl const& url, u8 referrer_policy, bool is_cors_same_origin);
void web_css_import_finish_loading(StyleSheetImportCell&);
}

GC_DEFINE_ALLOCATOR(StyleSheetImportCell);

GC::Ref<StyleSheetImportCell> StyleSheetImportCell::create(NonnullRefPtr<StyleSheetImport> import, RefPtr<StyleSheetState> loading_parent_style_sheet)
{
    return GC::Heap::the().allocate<StyleSheetImportCell>(move(import), move(loading_parent_style_sheet));
}

void StyleSheetImportCell::visit_edges(GC::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    m_import->visit_edges(visitor);
    visitor.visit(m_loading_parent_style_sheet);
}

void* web_css_import_style_sheet(void* import)
{
    auto* sheet = static_cast<StyleSheetImportCell*>(static_cast<GC::Cell*>(import))->import().loaded_style_sheet();
    return sheet ? &sheet->cssom_sheet() : nullptr;
}

void web_css_import_did_parse_style_sheet(StyleSheetImportCell& cell, Parser::ValueParserFFI::NativeRuleList const* rules, ::URL::FFI::RustUrl const& rust_url, u8 referrer_policy, bool is_cors_same_origin)
{
    ::URL::URL url;
    url.set_from_rust(rust_url);
    cell.import().did_parse_style_sheet(*cell.loading_parent_style_sheet(), RustRuleList { rules }, move(url), static_cast<ReferrerPolicy::ReferrerPolicy>(referrer_policy), is_cors_same_origin);
}

void web_css_import_finish_loading(StyleSheetImportCell& cell)
{
    cell.import().finish_loading();
}

NonnullRefPtr<StyleSheetImport> StyleSheetImport::create(RustRuleView const& rule, GC::Ptr<DOM::Document> document)
{
    return adopt_ref(*new StyleSheetImport(rule.identity(), rule.import_rule(), rule.import_media(), document));
}

StyleSheetImport::StyleSheetImport(u64 identity, RustImportRule rule, RustMediaList media, GC::Ptr<DOM::Document> document)
    : m_identity(identity)
    , m_rule(move(rule))
    , m_document(document)
    , m_media_list(move(media))
{
}

RustRule const& StyleSheetImport::native_rule() const
{
    if (!m_native_rule.has_value()) {
        auto* rule = Parser::ValueParserFFI::rust_rule_materialize_import(m_identity, m_rule.handle(), m_media_list.handle());
        m_native_rule.emplace(rule);
        Parser::ValueParserFFI::rust_rule_release(rule);
    }
    return *m_native_rule;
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
        m_cssom_rule = static_cast<Bindings::RustInterfaceCell*>(web_css_import_rule_create(native_rule().handle(), static_cast<GC::Cell*>(import.ptr()), sheet ? &sheet->cssom_sheet() : nullptr));
    }
    return *m_cssom_rule;
}

URL const& StyleSheetImport::url() const
{
    if (!m_cached_url.has_value()) {
        auto const& url = *static_cast<StyleValueFFI::StyleValueData const*>(m_rule.url_data())->url._0;
        m_cached_url = url_from_rust_data(url.url, url.modifiers);
    }
    return *m_cached_url;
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
        parent_style_sheet->native_sheet().set_import(m_identity, &m_style_sheet->native_sheet());
        for (auto owning_document_or_shadow_root : parent_style_sheet->owning_documents_or_shadow_roots())
            StyleEngineFFI::rust_style_sheet_add_owner(m_style_sheet->native_sheet().handle(), owning_document_or_shadow_root.ptr());
    }

    if (loading_state() != StyleSheetState::LoadingState::Unloaded)
        return;

    // Only try to fetch if we now have a parent
    if (parent_style_sheet)
        fetch();
}

// https://drafts.csswg.org/css-cascade-4/#fetch-an-import
void StyleSheetImport::fetch()
{
    dbgln_if(CSS_LOADER_DEBUG, "StyleSheetImport: Loading import URL: {}", url().url());
    // To fetch an @import, given an @import rule rule:

    // 1. Let parentStylesheet be rule’s parent CSS style sheet. [CSSOM]
    VERIFY(parent_style_sheet());
    auto& parent_style_sheet = *this->parent_style_sheet();

    // 2. If rule has a <supports-condition>, and that condition is not true, return.
    if (auto supports = m_rule.supports(); supports.has_value() && !supports_condition_matches(*supports)) {
        set_loading_state(StyleSheetState::LoadingState::Loaded);
        return;
    }

    RuleOrDeclaration rule_or_declaration {
        .environment_settings_object = HTML::relevant_settings_object(*m_document),
        .value = RuleOrDeclaration::Rule {
            .parent_style_sheet = &parent_style_sheet,
        },
        .style_resource_base_url = {},
        .parent_style_sheet_origin_clean = {},
    };

    // AD-HOC: An import of the style sheet the rule is in, or of a sheet that imports that one, would fetch and import
    //         that sheet again, and again without end. So it imports nothing, as an unmet supports condition does. A
    //         sheet is matched by the URL it was requested from as well as the one a redirect ended at.
    m_requested_url = resolve_a_style_resource_url(URL { href() }, rule_or_declaration);
    if (m_requested_url.has_value()) {
        auto is_import_url = [&](Optional<::URL::URL> const& url) {
            return url.has_value() && url->equals(*m_requested_url, ::URL::ExcludeFragment::Yes);
        };
        for (auto* sheet = &parent_style_sheet; sheet; sheet = sheet->parent_style_sheet()) {
            if (is_import_url(sheet->location()) || is_import_url(sheet->base_url()) || is_import_url(sheet->requested_url())) {
                set_loading_state(StyleSheetState::LoadingState::Loaded);
                return;
            }
        }
    }

    // NB: Track pending import rules for stylesheet load accounting.
    m_document->add_pending_css_import_rule({}, *this);
    set_loading_state(StyleSheetState::LoadingState::Loading);

    // 3. Fetch a style resource from rule’s URL, with ruleOrDeclaration rule, destination "style", CORS mode "no-cors", and
    //    processResponse being the following steps given response response and byte stream, null or failure byteStream:
    // NB: The steps are ProcessImportResponse in Libraries/LibWeb/Bindings/Rust/src/css/style_sheet_import.rs.
    auto& steps = *web_css_import_process_response_steps_create(StyleSheetImportCell::create(*this, parent_style_sheet), *m_document);
    (void)fetch_a_style_resource(URL { href() }, rule_or_declaration, Fetch::Infrastructure::Request::Destination::Style, CorsMode::NoCors, Fetch::Fetching::create_process_response_consume_body(steps));
}

void StyleSheetImport::did_parse_style_sheet(StyleSheetState const& parent_style_sheet, RustRuleList rules, ::URL::URL url, ReferrerPolicy::ReferrerPolicy referrer_policy, bool is_cors_same_origin)
{
    // NB: The sheet records its referrer policy, its parent and its requested URL as it is created, before its
    //     own imports start to load, which read them.
    auto imported_style_sheet = StyleSheetState::create(move(rules), m_document, m_media_list.retain(), move(url), referrer_policy, this);

    // 5. Set importedStylesheet’s origin-clean flag to parentStylesheet’s origin-clean flag.
    imported_style_sheet->set_origin_clean(parent_style_sheet.is_origin_clean());

    // 6. If response is not CORS-same-origin, unset importedStylesheet’s origin-clean flag.
    if (!is_cors_same_origin)
        imported_style_sheet->set_origin_clean(false);

    // 7. Set rule’s styleSheet to importedStylesheet.
    set_style_sheet(imported_style_sheet);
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

void StyleSheetImport::set_style_sheet(NonnullRefPtr<StyleSheetState> style_sheet)
{
    m_style_sheet = style_sheet;
    m_style_sheet->set_parent_css_style_sheet(m_parent_style_sheet.ptr());
    m_style_sheet->set_owner_import(*this);
    if (m_parent_style_sheet)
        m_style_sheet->set_owner_node(m_parent_style_sheet->owner_node());

    if (m_parent_style_sheet) {
        m_parent_style_sheet->native_sheet().set_import(m_identity, &m_style_sheet->native_sheet());
        for (auto owning_document_or_shadow_root : m_parent_style_sheet->owning_documents_or_shadow_roots())
            StyleEngineFFI::rust_style_sheet_add_owner(m_style_sheet->native_sheet().handle(), owning_document_or_shadow_root.ptr());
    }

    // The rules the import brings in arrive now, at the position the import already holds.
    if (m_parent_style_sheet)
        StyleEngineFFI::rust_sheet_record_rule_inserted(m_parent_style_sheet->native_sheet().handle(), nullptr, m_identity);
    m_style_sheet->invalidate_owners();
}

}
