/*
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022-2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <AK/StringBuilder.h>
#include <AK/Utf16StringBuilder.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibFetch/Loader/ContentBlocker.h>
#include <LibFetch/Loader/LoaderConfig.h>
#include <LibWeb/CSS/Enums.h>
#include <LibWeb/CSS/FontFaceSet.h>
#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/PropertyID.h>
#include <LibWeb/CSS/RustMediaList.h>
#include <LibWeb/CSS/StyleComputeFFI.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/CSS/StyleScope.h>
#include <LibWeb/CSS/StyleSheetImport.h>
#include <LibWeb/CSS/StyleSheetState.h>
#include <LibWeb/ComputedValuesRustFFI.h>
#include <LibWeb/DOM/AdoptedStyleSheets.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/Layout/NodeArena.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Platform/EventLoopPlugin.h>
#include <LibWeb/StyleEngineRustFFI.h>
#include <LibWeb/ValueParserRustFFI.h>

namespace Web::CSS {

static void call_with_sheet_state(void* context, void const* companion)
{
    (*static_cast<Function<void(StyleSheetState&)> const*>(context))(*static_cast<StyleSheetState*>(const_cast<void*>(companion)));
}

static void for_each_sheet(DOM::Node const& scope, StyleEngineFFI::FfiScopeSheets which, Function<void(StyleSheetState&)> const& callback)
{
    StyleEngineFFI::rust_style_scope_for_each_sheet(&scope, which, const_cast<Function<void(StyleSheetState&)>*>(&callback), call_with_sheet_state);
}

void StyleScope::for_each_css_style_sheet(Function<void(StyleSheetState&)> const& callback) const
{
    for_each_sheet(m_node, StyleEngineFFI::FfiScopeSheets::List, callback);
}

void StyleScope::for_each_css_and_adopted_style_sheet(Function<void(StyleSheetState&)> const& callback) const
{
    for_each_sheet(m_node, StyleEngineFFI::FfiScopeSheets::ListAndAdopted, callback);
}

u16& StyleScope::flags() const
{
    if (auto* shadow_root = as_if<DOM::ShadowRoot>(*m_node))
        return shadow_root->m_shadow_root_core.style_scope_flags;
    return as<DOM::Document>(*m_node).m_document_core.style_scope_flags;
}

bool StyleScope::has_flag(u16 flag) const
{
    return flags() & flag;
}

void StyleScope::set_flag(u16 flag, bool value) const
{
    auto& flags = this->flags();
    flags = value ? (flags | flag) : (flags & ~flag);
}

// NB: The data, once made, lives as long as the node, so a reference to its fields stays good.
StyleEngineFFI::StyleScopeFields const* StyleScope::fields_if_any() const
{
    if (auto* shadow_root = as_if<DOM::ShadowRoot>(*m_node))
        return static_cast<StyleEngineFFI::StyleScopeFields const*>(shadow_root->m_shadow_root_core.style_scope);
    return static_cast<StyleEngineFFI::StyleScopeFields const*>(as<DOM::Document>(*m_node).m_document_core.style_scope);
}

StyleEngineFFI::StyleScopeFields& StyleScope::fields() const
{
    auto const* fields = fields_if_any();
    if (!fields)
        fields = StyleEngineFFI::rust_style_scope_fields(m_node.ptr());
    return const_cast<StyleEngineFFI::StyleScopeFields&>(*fields);
}

StyleEngineFFI::StyleRuleCache const* StyleScope::rule_cache() const
{
    return StyleEngineFFI::rust_style_scope_rule_cache(m_node.ptr());
}

void StyleScope::invalidate_style_cache() const
{
    StyleEngineFFI::rust_style_scope_invalidate_style_cache(m_node.ptr());
}

void StyleScope::build_rule_cache_if_needed() const
{
    StyleEngineFFI::rust_style_scope_build_rule_cache_if_needed(m_node.ptr());
}

void StyleScope::invalidate_counter_style_cache() const
{
    StyleEngineFFI::rust_style_scope_invalidate_counter_style_cache(m_node.ptr());
}

u64 StyleScope::counter_style_environment_identity(Layout::BegunRead const& read) const
{
    return StyleEngineFFI::rust_style_scope_counter_style_environment_identity(m_node.ptr(), &read);
}

bool StyleScope::list_style_type_depends_on_counter_value(StyleValueFFI::StyleValueData const* list_style_type) const
{
    Layout::ForcedReadScope read { document() };
    return StyleEngineFFI::rust_style_scope_list_style_type_depends_on_counter_value(m_node.ptr(), read, list_style_type);
}

void StyleScope::invalidate_user_style_sheet() const
{
    set_flag(StyleEngineFFI::STYLE_SCOPE_USER_STYLE_SHEET_NEEDS_UPDATE, true);
    if (auto* sheet = user_style_sheet()) {
        fields().user_style_sheet = nullptr;
        sheet->unref();
    }
    invalidate_style_cache();
    invalidate_counter_style_cache();
}

StyleSheetState* StyleScope::user_style_sheet() const
{
    auto const* fields = fields_if_any();
    return fields ? static_cast<StyleSheetState*>(const_cast<void*>(fields->user_style_sheet)) : nullptr;
}

u64 StyleScope::injected_user_style_sheets_version() const
{
    auto const* fields = fields_if_any();
    return fields ? fields->injected_user_style_sheets_version : 0;
}

u64 StyleScope::add_injected_style_sheet(Utf16String text, CascadeOrigin origin) const
{
    VERIFY(m_node->is_document());
    VERIFY(origin == CascadeOrigin::Author || origin == CascadeOrigin::User);
    static u64 s_next_handle = 1;

    auto sheet = parse_css_stylesheet(Parser::ParsingParams { document() }, text.utf16_view());
    auto handle = s_next_handle++;
    StyleEngineFFI::rust_style_scope_add_injected_sheet(m_node.ptr(), sheet->native_sheet().handle(), handle,
        origin == CascadeOrigin::User ? StyleEngineFFI::FfiInjectedOrigin::User : StyleEngineFFI::FfiInjectedOrigin::Author, move(text).into_raw());
    if (origin == CascadeOrigin::User)
        injected_user_style_sheets_did_change();
    return handle;
}

bool StyleScope::remove_injected_style_sheet(u64 handle) const
{
    auto origin = StyleEngineFFI::FfiInjectedOrigin::None;
    auto const* sheet = StyleEngineFFI::rust_style_scope_take_injected_sheet(m_node.ptr(), handle, &origin);
    if (!sheet)
        return false;
    if (origin == StyleEngineFFI::FfiInjectedOrigin::User)
        injected_user_style_sheets_did_change();
    static_cast<StyleSheetState*>(const_cast<void*>(sheet))->unref();
    return true;
}

bool StyleScope::remove_injected_style_sheets(Utf16View text, CascadeOrigin origin) const
{
    Vector<u64> handles;
    StyleEngineFFI::rust_style_scope_for_each_injected_sheet_handle(m_node.ptr(), Utf16String::from_utf16(text).into_raw(),
        origin == CascadeOrigin::User ? StyleEngineFFI::FfiInjectedOrigin::User : StyleEngineFFI::FfiInjectedOrigin::Author,
        &handles, [](void* handles, u64 handle) { static_cast<Vector<u64>*>(handles)->append(handle); });
    for (auto handle : handles)
        remove_injected_style_sheet(handle);
    return !handles.is_empty();
}

void StyleScope::injected_user_style_sheets_did_change() const
{
    // NB: As with a new user style sheet, the style engine takes the change in when the document's user-agent and user
    //     sheets are recorded, which happens now if the document has a style computer yet.
    ++fields().injected_user_style_sheets_version;
    invalidate_style_cache();
    invalidate_counter_style_cache();
    if (document().style_computer_if_created())
        record_non_author_stylesheets(document());
}

void StyleScope::build_user_style_sheet_if_needed() const
{
    if (!has_flag(StyleEngineFFI::STYLE_SCOPE_USER_STYLE_SHEET_NEEDS_UPDATE) || !is<DOM::Document>(*m_node))
        return;

    set_flag(StyleEngineFFI::STYLE_SCOPE_USER_STYLE_SHEET_NEEDS_UPDATE, false);
    auto user_style_source = document().page().user_style();
    auto const& content_blocker_style_source = document().content_blocker_style_sheet();

    Utf16StringBuilder source;
    if (user_style_source.has_value())
        source.append(user_style_source->utf16_view());
    if (!content_blocker_style_source.is_empty()) {
        if (!source.is_empty())
            source.append_ascii('\n');
        source.append(content_blocker_style_source.utf16_view());
    }

    Parser::ParsingParams params(document());
    if (!document().is_decoded_svg()) {
        auto const& origin = document().origin();
        auto top_level_origin = document().relevant_settings_object().top_level_origin.value_or(origin);
        auto selectors = current_loader_config()->config.site_compatibility->data.selectors_to_hide(top_level_origin, origin);
        for (auto const& selector : selectors) {
            auto text = Utf16String::from_utf8(selector);
            auto parsed = parse_selector(params, text.utf16_view());
            if (!parsed.has_value())
                continue;
            source.append_ascii('\n');
            auto serialized = serialize_a_group_of_selectors(*parsed);
            source.append(serialized.utf16_view());
            source.append_ascii(" { display: none !important; }"sv);
        }
    }
    if (!source.is_empty()) {
        auto* previous = user_style_sheet();
        fields().user_style_sheet = &parse_css_stylesheet(params, source.view()).leak_ref();
        if (previous)
            previous->unref();
    }
}

extern "C" void rust_register_preparsed_user_agent_stylesheets();

namespace {

// Registers the compile-time parsed UA style sheets and their static atom table before main() so
// ProcessAtoms pre-interns them at their fixed IDs before any document or style engine is created.
struct RegisterPreparsedUserAgentStyleSheets {
    RegisterPreparsedUserAgentStyleSheets()
    {
        rust_register_preparsed_user_agent_stylesheets();
    }
};
RegisterPreparsedUserAgentStyleSheets s_register_preparsed_user_agent_stylesheets;

}

using Parser::ValueParserFFI::UserAgentStyleSheetKind;

// The user agent style sheets are parsed as LibWeb is built. A sheet here is the rule list over those tables, which
// the process makes when it first needs the sheet.
static StyleSheetState& user_agent_stylesheet(UserAgentStyleSheetKind kind)
{
    static auto& sheets = *new Array<RefPtr<StyleSheetState>, 4>;
    auto& sheet = sheets[to_underlying(kind)];
    if (!sheet)
        sheet = StyleSheetState::create(RustRuleList { Parser::ValueParserFFI::rust_preparsed_user_agent_stylesheet(kind) }, nullptr, {}, {});
    return *sheet;
}

static bool s_user_agent_rules_were_prepared_before_any_document = false;

static void prepare_user_agent_rules(MediaEnvironmentSnapshot const& environment, Parser::ValueParserFFI::UserAgentIndexThread index_on)
{
    auto& sheet = user_agent_stylesheet(UserAgentStyleSheetKind::Default);
    Parser::ValueParserFFI::rust_user_agent_style_sheet_prepare(sheet.native_sheet().handle(), environment.ffi_environment(nullptr), index_on);
}

void StyleScope::prepare_user_agent_rules(DOM::Document& document)
{
    // NB: A document outside an event loop has no task to do this in, and is only there to be looked at by a test.
    static bool prepared = false;
    if (prepared || !Core::EventLoop::is_running())
        return;
    prepared = true;
    if (!s_user_agent_rules_were_prepared_before_any_document) {
        Platform::EventLoopPlugin::the().deferred_invoke(GC::create_function(document.heap(), GC::captures(GC::Ref { document }), [](auto& document) {
            CSS::prepare_user_agent_rules(MediaEnvironmentSnapshot { document }, Parser::ValueParserFFI::UserAgentIndexThread::OfItsOwn);
        }));
    }

    // What only the process keeps goes some time after its last use, however idle the process is by then.
    static auto& prune_timer = *new RefPtr<Core::Timer>;
    prune_timer = Core::Timer::create_repeating(AK::Duration::from_seconds(60), [] { Parser::ValueParserFFI::rust_style_prune_kept_data(); });
    prune_timer->start();
}

void StyleScope::prepare_user_agent_rules_before_any_document()
{
    VERIFY(!s_user_agent_rules_were_prepared_before_any_document);
    s_user_agent_rules_were_prepared_before_any_document = true;
    CSS::prepare_user_agent_rules(MediaEnvironmentSnapshot::of_a_page_with_scripting(), Parser::ValueParserFFI::UserAgentIndexThread::Calling);
}

void StyleScope::release_kept_data()
{
    Parser::ValueParserFFI::rust_style_release_kept_data();
}

void StyleScope::release_shaped_texts()
{
    Parser::ValueParserFFI::rust_style_release_shaped_texts();
}

void StyleScope::for_each_user_agent_stylesheet(bool include_quirks_mode_stylesheet, bool include_mathml_and_svg_stylesheets, Function<void(CSS::StyleSheetState&, StyleSheetIdentifier const&)> const& callback)
{
    auto callback_with_identifier = [&](StyleSheetState& sheet, Utf16String url) {
        StyleSheetIdentifier identifier {
            .type = StyleSheetIdentifier::Type::UserAgent,
            .url = move(url),
        };
        callback(sheet, identifier);
    };

    callback_with_identifier(user_agent_stylesheet(UserAgentStyleSheetKind::Default), "CSS/Default.css"_utf16);
    if (include_quirks_mode_stylesheet)
        callback_with_identifier(user_agent_stylesheet(UserAgentStyleSheetKind::QuirksMode), "CSS/QuirksMode.css"_utf16);
    // Both sheets declare a default namespace, so every selector in them - the universal one
    // included - is restricted to the namespace it belongs to. Neither decides anything for a
    // document with no element in it, and every element of every page was evaluating them.
    if (include_mathml_and_svg_stylesheets) {
        callback_with_identifier(user_agent_stylesheet(UserAgentStyleSheetKind::MathML), "MathML/Default.css"_utf16);
        callback_with_identifier(user_agent_stylesheet(UserAgentStyleSheetKind::SVG), "SVG/Default.css"_utf16);
    }
}

void StyleScope::for_each_stylesheet(CascadeOrigin cascade_origin, Function<void(CSS::StyleSheetState&)> const& callback) const
{
    if (cascade_origin == CascadeOrigin::UserAgent) {
        for_each_user_agent_stylesheet(document().in_quirks_mode(), document().needs_mathml_and_svg_user_agent_style_sheets(), [&](auto& sheet, auto const&) {
            callback(sheet);
        });
    }
    if (cascade_origin == CascadeOrigin::User) {
        build_user_style_sheet_if_needed();
        if (auto* sheet = user_style_sheet())
            callback(*sheet);
        for_each_sheet(m_node, StyleEngineFFI::FfiScopeSheets::InjectedUser, callback);
    }
    if (cascade_origin == CascadeOrigin::Author) {
        for_each_active_css_style_sheet(move(callback));
    }
}

TreeScopeID StyleScope::style_engine_tree_scope() const
{
    return style_engine_tree_scope_for(*m_node);
}

DOM::Document& StyleScope::document() const
{
    return m_node->document();
}

void StyleScope::for_each_active_css_style_sheet(Function<void(CSS::StyleSheetState&)> const& callback) const
{
    for_each_sheet(m_node, StyleEngineFFI::FfiScopeSheets::Active, callback);
}

void StyleEngineFFI::web_css_document_non_author_sheets(DOM::Node const* document, FfiNonAuthorSheets which, void* context, void (*callback)(void*, Parser::ValueParserFFI::NativeStyleSheet const*))
{
    auto style_scope = as<DOM::Document>(*document).style_scope();
    if (which == FfiNonAuthorSheets::BuildUserStyleSheet) {
        style_scope.build_user_style_sheet_if_needed();
        return;
    }
    style_scope.for_each_stylesheet(which == FfiNonAuthorSheets::UserAgent ? CascadeOrigin::UserAgent : CascadeOrigin::User, [&](StyleSheetState& sheet) {
        callback(context, sheet.native_sheet().handle());
    });
}

void const* StyleEngineFFI::web_css_layout_node_arena_host(DOM::Node const* document_node, bool create)
{
    auto& document = const_cast<DOM::Document&>(as<DOM::Document>(*document_node));
    if (create)
        return document.layout_node_arena().host();
    auto* arena = document.layout_node_arena_if_created();
    return arena ? arena->host() : nullptr;
}

void StyleEngineFFI::web_css_note_counter_style_scope_to_settle(DOM::Node const* shadow_root_node)
{
    auto& shadow_root = const_cast<DOM::ShadowRoot&>(as<DOM::ShadowRoot>(*shadow_root_node));
    shadow_root.document().note_counter_style_scope_to_settle(shadow_root);
}

void StyleEngineFFI::web_css_lend_document_length_resolution_context(DOM::Node const* document, void* context, void (*call)(void*, void const*))
{
    auto length_resolution_context = to_ffi_length_resolution_context(Length::ResolutionContext::for_document(as<DOM::Document>(*document)));
    call(context, &length_resolution_context);
}

void StyleEngineFFI::web_css_for_each_shadow_root(DOM::Node const* document, void* context, void (*callback)(void*, DOM::Node const*))
{
    as<DOM::Document>(*document).for_each_shadow_root([&](DOM::ShadowRoot& shadow_root) {
        callback(context, &shadow_root);
    });
}

}
