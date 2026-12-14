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
#include <AK/Weakable.h>
#include <LibGC/Cell.h>
#include <LibGC/Member.h>
#include <LibGC/Weak.h>
#include <LibWeb/CSS/CSSRule.h>
#include <LibWeb/CSS/CSSRuleList.h>
#include <LibWeb/CSS/CSSStyleRule.h>
#include <LibWeb/CSS/CSSStyleSheet.h>
#include <LibWeb/CSS/MediaList.h>
#include <LibWeb/CSS/RustStyleSheet.h>
#include <LibWeb/Export.h>
#include <LibWeb/TraversalOrder.h>
#include <LibWeb/WebIDL/Promise.h>
#include <LibWebCommon/ReferrerPolicy/ReferrerPolicy.h>
#include <LibWebCommon/WebIDL/Types.h>

namespace Web::ViewTransition {

class ViewTransition;

}

namespace Web::CSS {

class StyleSheetImport;
class StyleScope;
class StyleRuleCache;

// https://drafts.csswg.org/cssom/#dictdef-cssstylesheetinit
struct CSSStyleSheetOptions {
    Optional<Utf16String> base_url;
    Variant<GC::Ref<MediaList>, Utf16String> media { Utf16String {} };
    bool disabled { false };
};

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

    [[nodiscard]] static NonnullRefPtr<StyleSheetState> create(RustRuleList, GC::Ptr<DOM::Document>, RustMediaList, Optional<::URL::URL> location, Optional<ReferrerPolicy::ReferrerPolicy> fetched_referrer_policy = {}, StyleSheetImport const* import = nullptr);
    static WebIDL::ExceptionOr<NonnullRefPtr<StyleSheetState>> create_constructed(DOM::Document const&, CSSStyleSheetOptions const& options = {});

    ~StyleSheetState();

    void visit_edges(GC::Cell::Visitor&);
    size_t external_memory_size() const;

    GC::Ptr<CSSRule> owner_rule();
    StyleSheetImport* owner_import() const { return m_owner_import.ptr(); }
    void set_owner_import(RefPtr<StyleSheetImport>);

    Utf16FlyString type() const { return "text/css"_utf16_fly_string; }

    CSSStyleSheet& cssom_sheet() const;

    RustRuleList const& native_rules() const { return m_native_sheet.rules(); }
    RustStyleSheet const& native_sheet() const { return m_native_sheet; }
    CSSRuleList const& rules() const;
    CSSRuleList& rules() { return const_cast<CSSRuleList&>(std::as_const(*this).rules()); }

    CSSRuleList* css_rules() { return &rules(); }
    CSSRuleList const* css_rules() const { return &rules(); }

    // NB: For the rules that LibWeb writes itself, which skips what the CSSOM method checks about its caller.
    WebIDL::ExceptionOr<unsigned> insert_rule(Utf16View rule, unsigned index);
    Optional<RustRule> parse_rule(Utf16View rule) const;
    void rule_inserted(RustRule const&);
    void remove_rule(u32 index);

    void replace(Utf16String text, GC::Ref<WebIDL::Promise>);
    void replace_rules(Utf16View text);

    void for_each_effective_rule_data(TraversalOrder, Function<void(RustRuleView const&, Utf16View)> const&) const;
    // Returns whether the match state of any media queries changed after evaluation.
    bool evaluate_media_queries(DOM::Document const&);
    bool evaluate_media_queries(DOM::Document const&, Parser::ValueParserFFI::NativeStyleSheetMediaEvaluation&);
    void reload_fonts_after_media_query_change();
    void synchronize_fonts_after_rule_change();
    void recalculate_rule_caches();
    void record_conditions_for_owners();

    ReadonlySpan<GC::Member<DOM::Node>> owning_documents_or_shadow_roots() const;
    void add_owning_document_or_shadow_root(DOM::Node& document_or_shadow_root);
    void remove_owning_document_or_shadow_root(DOM::Node& document_or_shadow_root);
    void invalidate_owners();
    GC::Ptr<DOM::Document> owning_document() const;
    void set_disabled(bool);
    void for_each_owning_style_scope(Function<void(StyleScope&)> const&) const;
    // What this constructed sheet's rules define, collected once for every scope that adopts it.
    StyleRuleCache const& rule_cache();

    Optional<Utf16FlyString> default_namespace() const;
    RustNamespaceContext declared_namespaces() const;

    Optional<Utf16FlyString> namespace_uri(Utf16View namespace_prefix) const;
    void for_each_namespace(Function<void(Utf16View prefix, Utf16View uri)> const&) const;
    RefPtr<FontFaceState> css_connected_font_face(u64 rule_identity) const;
    void set_css_connected_font_face(u64 rule_identity, NonnullRefPtr<FontFaceState>);
    void remove_css_connected_font_face(u64 rule_identity);
    void disconnect_font_faces_in_rule(RustRule const&);
    void disconnect_font_faces_in_rules(Parser::ValueParserFFI::NativeRuleList const*);

    Vector<NonnullRefPtr<StyleSheetImport>> const& import_rules() const { return m_import_rules; }
    bool has_counter_style_rules() const;
    StyleSheetImport* import_for_rule(u64 identity) const;

    Optional<::URL::URL> base_url() const { return m_base_url; }
    void set_base_url(Optional<::URL::URL> base_url) { m_base_url = move(base_url); }

    Optional<::URL::URL> style_resource_base_url() const;

    bool constructed() const { return m_native_sheet.flag(RustStyleSheet::Flag::Constructed); }

    // Whether the sheet was injected into its document from outside of it, as by a WebExtension. See StyleScope.
    bool is_injected() const { return m_native_sheet.flag(RustStyleSheet::Flag::Injected); }
    void set_injected() { m_native_sheet.set_flag(RustStyleSheet::Flag::Injected, true); }

    GC::Ptr<DOM::Document const> constructor_document() const;
    void set_constructor_document(GC::Ptr<DOM::Document const>);

    bool disallow_modification() const { return m_native_sheet.flag(RustStyleSheet::Flag::DisallowModification); }

    // The text the sheet was parsed from, which its parse shares between the documents it serves.
    Optional<Utf16String> source_text() const;

    void add_critical_subresource(StyleSheetImport&);
    void remove_critical_subresource(StyleSheetImport&);
    LoadingState loading_state() const;
    void check_if_loading_completed();

    u64 style_engine_occurrence_id() const;
    void set_style_engine_occurrence_id(u64);

    // The sheet's StyleEngine program handle, one-based, or 0 while it has none.
    [[nodiscard]] SheetID style_engine_sheet_id() const;
    void set_style_engine_sheet_id(SheetID);

    // Whether the sheet's rules are compiled in a program the document's sheets with the same contents share.
    [[nodiscard]] bool shares_compiled_style_sheet() const;

    DOM::Element* owner_node() const;
    void set_owner_node(DOM::Element*);

    Optional<String> href() const;
    Optional<Utf16String> href_for_bindings() const;

    Optional<::URL::URL> location() const { return m_location; }
    // The URL the import that loaded this sheet requested, before any redirect.
    Optional<::URL::URL> const& requested_url() const { return m_requested_url; }
    void set_location(Optional<::URL::URL> location) { m_location = move(location); }

    // AD-HOC: The referrer policy of the response that this style sheet was fetched from, or none if it was not fetched.
    //         See fetch_a_style_resource().
    Optional<ReferrerPolicy::ReferrerPolicy> fetched_referrer_policy() const { return m_fetched_referrer_policy; }

    Utf16String const& title() const;
    void set_title(Utf16String);

    GC::Ref<MediaList> media() const;
    RustMediaList const& native_media_list() const { return m_native_sheet.media(); }
    void set_media(Utf16View);

    bool is_alternate() const { return m_native_sheet.flag(RustStyleSheet::Flag::Alternate); }
    void set_alternate(bool alternate) { m_native_sheet.set_flag(RustStyleSheet::Flag::Alternate, alternate); }

    bool is_origin_clean() const { return m_native_sheet.flag(RustStyleSheet::Flag::OriginClean); }
    void set_origin_clean(bool origin_clean) { m_native_sheet.set_flag(RustStyleSheet::Flag::OriginClean, origin_clean); }

    bool disabled() const { return m_native_sheet.flag(RustStyleSheet::Flag::Disabled); }

    StyleSheetState* parent_style_sheet() { return m_parent_style_sheet.ptr(); }
    StyleSheetState const* parent_style_sheet() const { return m_parent_style_sheet.ptr(); }
    void set_parent_css_style_sheet(StyleSheetState*);

private:
    StyleSheetState(RustRuleList, GC::Ptr<DOM::Document>, RustMediaList, Optional<::URL::URL> location, Optional<ReferrerPolicy::ReferrerPolicy> fetched_referrer_policy, StyleSheetImport const* import);

    void set_rules(RustRuleList);
    bool has_document_owner() const;
    void forget_font_feature_values();

    void set_constructed(bool constructed) { m_native_sheet.set_flag(RustStyleSheet::Flag::Constructed, constructed); }
    void set_disallow_modification(bool disallow_modification) { m_native_sheet.set_flag(RustStyleSheet::Flag::DisallowModification, disallow_modification); }

    Parser::ParsingParams make_parsing_params() const;

    RustStyleSheet m_native_sheet;
    struct DocumentMediaState {
        AK_ALLOC_WITH_KMALLOC;

        explicit DocumentMediaState(DOM::Document const&);
        ~DocumentMediaState();
        GC::Weak<DOM::Document> document;
        Parser::ValueParserFFI::NativeMediaEvaluationState* state;
    };
    Vector<NonnullOwnPtr<DocumentMediaState>> m_document_media_states;
    mutable GC::Weak<CSSStyleSheet> m_cssom_sheet;
    mutable GC::Weak<MediaList> m_media;
    WeakPtr<StyleSheetState> m_parent_style_sheet;
    Optional<::URL::URL> m_location;
    Optional<::URL::URL> m_requested_url;
    Optional<ReferrerPolicy::ReferrerPolicy> m_fetched_referrer_policy;

    mutable GC::Weak<CSSRuleList> m_rules;
    GC::Ptr<DOM::Document> m_parsing_document;
    HashMap<u64, WeakPtr<FontFaceState>> m_css_connected_font_faces;
    Vector<NonnullRefPtr<StyleSheetImport>> m_import_rules;
    HashMap<u64, NonnullRefPtr<StyleSheetImport>> m_imports;

    WeakPtr<StyleSheetImport> m_owner_import;

    Optional<::URL::URL> m_base_url;
    OwnPtr<StyleRuleCache> m_rule_cache;

    Vector<StyleSheetImport&> m_critical_subresources;

    bool m_visiting_edges { false };
};

}
