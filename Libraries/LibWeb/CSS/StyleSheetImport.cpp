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
#include <LibWeb/CSS/CSSImportRule.h>
#include <LibWeb/CSS/CSSStyleSheet.h>
#include <LibWeb/CSS/Fetch.h>
#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/CSS/StyleSheetImport.h>
#include <LibWeb/CSS/StyleValues/URLStyleValue.h>
#include <LibWeb/CSS/Supports.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentLoadEventDelayer.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/StyleEngineRustFFI.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/MIME.h>

namespace Web::CSS {

using Parser::ValueParserFFI::NativeRule;

// NB: Implemented in Libraries/LibWeb/Bindings/Rust/src/css/exports.rs.
extern "C" void* web_css_import_rule_create(NativeRule const* rule, void* import, void* sheet);

// NB: What the implementation of CSSImportRule in Rust asks of the C++ code of LibWeb.
extern "C" {
void* web_css_import_create(NativeRule const* rule, void* document);
void web_css_import_set_rule(void* import, void* rule);
void web_css_import_set_parent_style_sheet(void* import, void* sheet);
FlatPtr web_css_import_href(void* import);
FlatPtr web_css_import_url_text(void* import);
void* web_css_import_media(void* import);
void* web_css_import_style_sheet(void* import);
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

static StyleSheetImport& import_from_cell(void* import)
{
    return static_cast<StyleSheetImportCell*>(static_cast<GC::Cell*>(import))->import();
}

void* web_css_import_create(NativeRule const* rule, void* document)
{
    auto* document_object = static_cast<DOM::Document*>(static_cast<GC::Cell*>(document));
    return static_cast<GC::Cell*>(StyleSheetImportCell::create(StyleSheetImport::create(RustRule { rule }, document_object)).ptr());
}

void web_css_import_set_rule(void* import, void* rule)
{
    import_from_cell(import).set_cssom_rule(*static_cast<CSSImportRule*>(rule));
}

void web_css_import_set_parent_style_sheet(void* import_cell, void* sheet)
{
    auto& import = import_from_cell(import_cell);
    auto* state = sheet ? &static_cast<CSSStyleSheet*>(sheet)->state() : nullptr;
    if (import.parent_style_sheet() != state)
        import.set_parent_style_sheet(state);
}

FlatPtr web_css_import_href(void* import)
{
    return Utf16String { import_from_cell(import).href() }.into_raw();
}

FlatPtr web_css_import_url_text(void* import)
{
    return import_from_cell(import).url().to_utf16_string().into_raw();
}

void* web_css_import_media(void* import)
{
    return import_from_cell(import).media().ptr();
}

void* web_css_import_style_sheet(void* import)
{
    auto* sheet = import_from_cell(import).loaded_style_sheet();
    return sheet ? &sheet->cssom_sheet() : nullptr;
}

NonnullRefPtr<StyleSheetImport> StyleSheetImport::create(RustRule rule, GC::Ptr<DOM::Document> document)
{
    auto import = adopt_ref(*new StyleSheetImport(rule.identity(), RustImportRule { rule.payload().import_rule }, RustMediaList { Parser::ValueParserFFI::rust_media_list_retain(rule.payload().media) }, document));
    import->m_native_rule.emplace(move(rule));
    return import;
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
    visitor.visit(m_media.ptr());
    visitor.visit(m_style_sheet);
    visitor.visit(m_cssom_rule.ptr());
}

CSSImportRule& StyleSheetImport::cssom_rule() const
{
    if (!m_cssom_rule) {
        auto import = StyleSheetImportCell::create(const_cast<StyleSheetImport&>(*this));
        auto* sheet = parent_style_sheet();
        // NB: The new object tells this import that it is its rule.
        web_css_import_rule_create(native_rule().handle(), static_cast<GC::Cell*>(import.ptr()), sheet ? &sheet->cssom_sheet() : nullptr);
    }
    return *m_cssom_rule;
}

void StyleSheetImport::set_cssom_rule(CSSImportRule& rule)
{
    VERIFY(!m_cssom_rule || &*m_cssom_rule == &rule);
    m_cssom_rule = &rule;
}

URL const& StyleSheetImport::url() const
{
    if (!m_cached_url.has_value()) {
        auto const& url = *static_cast<StyleValueFFI::StyleValueData const*>(m_rule.url_data())->url._0;
        m_cached_url = url_from_rust_data(url.url, url.url_type, url.modifiers);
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
    dbgln_if(CSS_LOADER_DEBUG, "StyleSheetImport: Loading import URL: {}", url());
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
    (void)fetch_a_style_resource(URL { href() }, rule_or_declaration, Fetch::Infrastructure::Request::Destination::Style, CorsMode::NoCors,
        GC::create_function(GC::Heap::the(), GC::captures(NonnullRefPtr { *this }, NonnullRefPtr { parent_style_sheet }, m_document, DOM::DocumentLoadEventDelayer(*m_document, DOM::DocumentLoadEventDelayerReason::StyleSheetRequest)), [](auto& strong_this, auto& parent_style_sheet, auto& document, auto& load_event_delayer, GC::Ref<Fetch::Infrastructure::ResponseView> response, Fetch::Infrastructure::FetchAlgorithms::BodyBytes maybe_byte_stream) {
            // AD-HOC: Stop delaying the load event.
            auto finish_loading = [strong_this, document, load_event_delayer = move(load_event_delayer)] {
                auto imported_sheet = strong_this->m_style_sheet;
                document->remove_pending_css_import_rule({}, strong_this);
                if (!imported_sheet) {
                    strong_this->set_loading_state(StyleSheetState::LoadingState::Error);
                    return;
                }
                if (strong_this->loading_state() != StyleSheetState::LoadingState::Error) {
                    // If we have no critical subresources, or they're loaded already, we can report that immediately.
                    auto sheet_loading_state = imported_sheet->loading_state();
                    if (sheet_loading_state == StyleSheetState::LoadingState::Loaded || sheet_loading_state == StyleSheetState::LoadingState::Error) {
                        strong_this->set_loading_state(sheet_loading_state);
                    }
                }
            };
            ArmedScopeGuard guard = [&] { finish_loading(); };

            // 1. If byteStream is not a byte stream, return.
            auto byte_stream = maybe_byte_stream.template get_pointer<Core::ImmutableBytes>();
            if (!byte_stream) {
                // AD-HOC: This means the fetch failed, so we should report this as a load failure.
                strong_this->set_loading_state(StyleSheetState::LoadingState::Error);
                return;
            }

            // 2. If parentStylesheet is in quirks mode and response is CORS-same-origin, let content type be "text/css".
            //    Otherwise, let content type be the Content Type metadata of response.
            // NB: The Content Type metadata is read from the internal response, as an opaque response has no headers.
            auto extracted_mime_type = Fetch::Infrastructure::extract_mime_type(response->unsafe_response()->header_list());
            Optional<String> content_type;
            if (document->in_quirks_mode() && response->is_cors_same_origin())
                content_type = "text/css"_string;
            else if (extracted_mime_type.has_value())
                content_type = extracted_mime_type->essence();

            // 3. If content type is not "text/css", return.
            // AD-HOC: A response without a valid Content-Type is used as CSS, as for a <link> style sheet.
            if (content_type.has_value() && content_type != "text/css"sv) {
                dbgln_if(CSS_LOADER_DEBUG, "StyleSheetImport: Rejecting loaded style sheet; content type isn't text/css; is: '{}'", content_type);
                return;
            }

            // 4. Let importedStylesheet be the result of parsing byteStream given parsedUrl.
            // FIXME: Tidy up our parsing API. For now, do the decoding here.
            // FIXME: Spec issue: parsedURL is not defined - we instead need to get that from the response.
            //        https://github.com/w3c/csswg-drafts/issues/12288
            auto url = response->unsafe_response()->url().value();

            Optional<StringView> mime_type_charset;
            if (extracted_mime_type.has_value()) {
                if (auto charset = extracted_mime_type->parameters().get("charset"sv); charset.has_value())
                    mime_type_charset = charset->bytes_as_string_view();
            }
            // The environment encoding of an imported style sheet is the encoding of the style sheet that imported it. [css-syntax-3]
            // FIXME: Save encoding on Stylesheet to get it here
            Optional<StringView> environment_encoding;
            auto decoded_or_error = css_decode_bytes(environment_encoding, mime_type_charset, byte_stream->bytes());
            if (decoded_or_error.is_error()) {
                dbgln_if(CSS_LOADER_DEBUG, "StyleSheetImport: Failed to decode CSS file: {}", url);
                return;
            }
            Parser::Parser::parse_stylesheet_off_thread(
                Parser::ParsingParams { *document }, decoded_or_error.release_value(),
                [strong_this, parent_style_sheet, document = GC::make_root(document), url = move(url), is_cors_same_origin = response->is_cors_same_origin(), referrer_policy = ReferrerPolicy::parse_a_referrer_policy_from_a_referrer_policy_header(*response->unsafe_response()->record()), finish_loading = move(finish_loading)](Parser::RustStyleSheetParse parsed) mutable {
                    ScopeGuard guard = move(finish_loading);
                    // NB: The sheet records its referrer policy, its parent and its requested URL as it is created, before its
                    //     own imports start to load, which read them.
                    auto imported_style_sheet = StyleSheetState::create(parsed.native_rules(), document.ptr(), strong_this->m_media_list.retain(), move(url), referrer_policy, strong_this.ptr());

                    // 5. Set importedStylesheet’s origin-clean flag to parentStylesheet’s origin-clean flag.
                    imported_style_sheet->set_origin_clean(parent_style_sheet->is_origin_clean());

                    // 6. If response is not CORS-same-origin, unset importedStylesheet’s origin-clean flag.
                    if (!is_cors_same_origin)
                        imported_style_sheet->set_origin_clean(false);

                    // 7. Set rule’s styleSheet to importedStylesheet.
                    strong_this->set_style_sheet(imported_style_sheet);
                });
            guard.disarm();
        }));
}

void StyleSheetImport::set_style_sheet(NonnullRefPtr<StyleSheetState> style_sheet)
{
    m_style_sheet = style_sheet;
    m_style_sheet->set_parent_css_style_sheet(m_parent_style_sheet.ptr());
    if (m_media)
        m_media->set_associated_style_sheet(style_sheet);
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

// https://drafts.csswg.org/cssom/#dom-cssimportrule-media
GC::Ref<MediaList> StyleSheetImport::media() const
{
    // The media attribute must return the value of the media attribute of the associated CSS style sheet.
    // AD-HOC: Return our own MediaList.
    //         https://github.com/w3c/csswg-drafts/issues/12063
    if (!m_media) {
        m_media = MediaList::create(m_media_list);
        if (m_style_sheet)
            m_media->set_associated_style_sheet(*m_style_sheet);
        else
            m_media->set_associated_rule(cssom_rule());
    }
    return *m_media;
}

}
