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

static StyleEngineFFI::StyleRuleCache* rule_cache_of(StyleEngineFFI::StyleScopeFields const* fields)
{
    return fields ? static_cast<StyleEngineFFI::StyleRuleCache*>(fields->rule_cache) : nullptr;
}

static Parser::ValueParserFFI::RegisteredCounterStyles const* counter_styles_of(StyleEngineFFI::StyleScopeFields const* fields)
{
    return fields ? static_cast<Parser::ValueParserFFI::RegisteredCounterStyles const*>(fields->counter_styles) : nullptr;
}

// The rule cache of every scope that defines no rule.
static StyleEngineFFI::StyleRuleCache const* empty_rule_cache()
{
    static auto const* cache = StyleEngineFFI::style_engine_rule_cache_create();
    return cache;
}

bool StyleScope::has_active_author_sheets() const
{
    bool has_active_author_sheets = false;
    for_each_active_css_style_sheet([&](auto&) { has_active_author_sheets = true; });
    return has_active_author_sheets;
}

void StyleScope::build_rule_cache() const
{
    // OPTIMIZATION: A shadow root's scope holds only its own sheets, so one with no active sheet defines no rule, and
    //               has nothing to publish where it never published anything. That spares a rule cache for every shadow
    //               root without sheets, such as the user-agent shadow tree of each form control. rule_cache() answers
    //               with an empty one, shared by all of them, until a sheet change invalidates this scope's.
    auto const* existing_fields = fields_if_any();
    bool const has_rule_cache = rule_cache_of(existing_fields);
    if (!has_rule_cache && !m_node->is_document() && !has_flag(StyleEngineFFI::STYLE_SCOPE_HAS_PUBLISHED_NAMED_LAYER_ORDER) && !has_flag(StyleEngineFFI::STYLE_SCOPE_HAS_PUBLISHED_ANIMATION_KEYFRAMES)
        && !(existing_fields && existing_fields->published_position_try_rules) && !has_active_author_sheets()) {
        set_flag(StyleEngineFFI::STYLE_SCOPE_HAS_PUBLISHED_RULE_CACHE, true);
        return;
    }

    if (!has_rule_cache) {
        fields().rule_cache = StyleEngineFFI::style_engine_rule_cache_create();
        add_rules_to_rule_cache(CascadeOrigin::Author);

        // NB: A shadow root's scope holds only its own sheets. What the user and user-agent sheets define is found
        //     in the document's scope, where every name a shadow root's scope does not define is looked for next.
        if (m_node->is_document()) {
            build_user_style_sheet_if_needed();

            // A user-agent sheet is a process-wide singleton with no owning document, so nothing that walks a
            // document's own sheets ever evaluates its media rules. Its `@media` answers are still per
            // document - `(scripting)` is - so they are evaluated here, where the rule cache that consumes
            // them is built. Without this the cache is built against whatever state some other document
            // happened to leave behind, and `noscript` keeps the UA sheet's `display: none` only by accident.
            for (auto origin : { CascadeOrigin::UserAgent, CascadeOrigin::User }) {
                for_each_stylesheet(origin, [&](StyleSheetState& sheet) {
                    sheet.evaluate_media_queries(document());
                });
            }
            add_rules_to_rule_cache(CascadeOrigin::User);
            add_rules_to_rule_cache(CascadeOrigin::UserAgent);
        }
    }

    if (!has_flag(StyleEngineFFI::STYLE_SCOPE_HAS_PUBLISHED_RULE_CACHE)) {
        StyleEngineFFI::rust_style_scope_publish_cascade_layer_order(m_node.ptr());
        publish_animation_keyframes();
        publish_position_try_rules();
        set_flag(StyleEngineFFI::STYLE_SCOPE_HAS_PUBLISHED_RULE_CACHE, true);
    }
}

void StyleScope::invalidate_style_cache() const
{
    document().note_style_sheet_set_change();
    if (auto* rule_cache = rule_cache_of(fields_if_any())) {
        fields().rule_cache = nullptr;
        StyleEngineFFI::style_engine_rule_cache_release(rule_cache);
    }
    set_flag(StyleEngineFFI::STYLE_SCOPE_HAS_PUBLISHED_RULE_CACHE, false);
    // The registered custom properties cache is built from the document's active stylesheets, so it only needs a
    // rebuild when the document scope's rule set changes.
    if (m_node->is_document())
        document().set_needs_registered_properties_cache_update();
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

bool StyleScope::sheets_define_counter_styles() const
{
    return has_flag(StyleEngineFFI::STYLE_SCOPE_SHEETS_DEFINE_COUNTER_STYLES);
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

void StyleScope::build_rule_cache_if_needed() const
{
    // NB: Only build_rule_cache() sets this, and whatever makes what it built stale clears it.
    if (has_flag(StyleEngineFFI::STYLE_SCOPE_HAS_PUBLISHED_RULE_CACHE))
        return;
    build_rule_cache();
}

StyleEngineFFI::StyleRuleCache const* StyleScope::rule_cache() const
{
    build_rule_cache_if_needed();
    auto const* rule_cache = rule_cache_of(fields_if_any());
    return rule_cache ? rule_cache : empty_rule_cache();
}

static StyleSheetState& default_stylesheet()
{
    static auto& sheet = *new RefPtr<StyleSheetState>;
    if (!sheet) {
        extern String const& default_stylesheet_source;
        sheet = parse_css_stylesheet(CSS::Parser::ParsingParams(Parser::IsUAStyleSheet::Yes), default_stylesheet_source);
    }
    return *sheet;
}

static StyleSheetState& quirks_mode_stylesheet()
{
    static auto& sheet = *new RefPtr<StyleSheetState>;
    if (!sheet) {
        extern String const& quirks_mode_stylesheet_source;
        sheet = parse_css_stylesheet(CSS::Parser::ParsingParams(Parser::IsUAStyleSheet::Yes), quirks_mode_stylesheet_source);
    }
    return *sheet;
}

static StyleSheetState& mathml_stylesheet()
{
    static auto& sheet = *new RefPtr<StyleSheetState>;
    if (!sheet) {
        extern String const& mathml_stylesheet_source;
        sheet = parse_css_stylesheet(CSS::Parser::ParsingParams(Parser::IsUAStyleSheet::Yes), mathml_stylesheet_source);
    }
    return *sheet;
}

static StyleSheetState& svg_stylesheet()
{
    static auto& sheet = *new RefPtr<StyleSheetState>;
    if (!sheet) {
        extern String const& svg_stylesheet_source;
        sheet = parse_css_stylesheet(CSS::Parser::ParsingParams(Parser::IsUAStyleSheet::Yes), svg_stylesheet_source);
    }
    return *sheet;
}

void StyleScope::prepare_user_agent_rules(DOM::Document& document)
{
    // NB: A document outside an event loop has no task to do this in, and is only there to be looked at by a test.
    static bool prepared = false;
    if (prepared || !Core::EventLoop::is_running())
        return;
    prepared = true;
    Platform::EventLoopPlugin::the().deferred_invoke(GC::create_function(document.heap(), GC::captures(GC::Ref { document }), [](auto& document) {
        auto& sheet = default_stylesheet();
        StyleEngineFFI::rust_sheet_publish_user_agent_sheet(sheet.native_sheet().handle(), document.ptr());
        MediaEnvironmentSnapshot environment { document };
        Parser::ValueParserFFI::rust_user_agent_style_sheet_index_ahead(sheet.native_sheet().handle(), environment.ffi_environment());
    }));

    // What only the process keeps goes some time after its last use, however idle the process is by then.
    static auto& prune_timer = *new RefPtr<Core::Timer>;
    prune_timer = Core::Timer::create_repeating(AK::Duration::from_seconds(60), [] { Parser::ValueParserFFI::rust_style_prune_kept_data(); });
    prune_timer->start();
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

    callback_with_identifier(default_stylesheet(), "CSS/Default.css"_utf16);
    if (include_quirks_mode_stylesheet)
        callback_with_identifier(quirks_mode_stylesheet(), "CSS/QuirksMode.css"_utf16);
    // Both sheets declare a default namespace, so every selector in them - the universal one
    // included - is restricted to the namespace it belongs to. Neither decides anything for a
    // document with no element in it, and every element of every page was evaluating them.
    if (include_mathml_and_svg_stylesheets) {
        callback_with_identifier(mathml_stylesheet(), "MathML/Default.css"_utf16);
        callback_with_identifier(svg_stylesheet(), "SVG/Default.css"_utf16);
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

void StyleScope::add_rules_to_rule_cache(CascadeOrigin cascade_origin) const
{
    auto& rule_cache = *rule_cache_of(fields_if_any());
    for_each_stylesheet(cascade_origin, [&](auto& sheet) {
        if (!sheet.native_media_list().matches())
            return;
        // OPTIMIZATION: A constructed sheet may be adopted by many shadow roots, and a user-agent sheet is one for every
        //               document of the process. What it defines is collected once, on the sheet, and every scope that
        //               takes it takes that in.
        // NB: This holds for a user-agent sheet because no @media in one holds what this collects.
        if (sheet.constructed() || cascade_origin == CascadeOrigin::UserAgent)
            StyleEngineFFI::style_engine_rule_cache_add_rules_from_cache(&rule_cache, sheet.rule_cache());
        else
            add_rules_from_sheet_to_rule_cache(rule_cache, sheet, cascade_origin);
    });
}

void add_rules_from_sheet_to_rule_cache(StyleEngineFFI::StyleRuleCache& cache, StyleSheetState& sheet, CascadeOrigin cascade_origin)
{
    auto base_url = sheet.style_resource_base_url();
    auto base_url_string = base_url.has_value() ? base_url->to_string() : String {};
    StyleEngineFFI::style_engine_rule_cache_add_rules_from_sheet(
        &cache, sheet.native_sheet().handle(), cascade_origin_precedence(cascade_origin), base_url_string.bytes(), sheet.is_origin_clean());
}

void StyleScope::publish_animation_keyframes() const
{
    set_flag(StyleEngineFFI::STYLE_SCOPE_HAS_PUBLISHED_ANIMATION_KEYFRAMES,
        StyleEngineFFI::style_engine_rule_cache_publish_animation_keyframes(rule_cache_of(fields_if_any()), document().style_computer().style_engine().host(),
            style_engine_tree_scope().value(), has_flag(StyleEngineFFI::STYLE_SCOPE_HAS_PUBLISHED_ANIMATION_KEYFRAMES)));
}

void StyleScope::publish_position_try_rules() const
{
    auto& fields = this->fields();
    auto* previous = static_cast<StyleEngineFFI::PublishedPositionTryRules*>(fields.published_position_try_rules);
    auto* published = StyleEngineFFI::style_engine_rule_cache_publish_position_try_rules(
        static_cast<StyleEngineFFI::StyleRuleCache*>(fields.rule_cache), document().style_computer().style_engine().host(), style_engine_tree_scope().value(), previous);
    if (published == previous)
        return;
    fields.published_position_try_rules = published;
    StyleEngineFFI::style_engine_published_position_try_rules_release(previous);

    // NB: The position options of a box are made from these rules as it is laid out, so a box whose options they
    //     moved must be laid out again.
    document().set_needs_full_layout_tree_update();
}

Optional<StyleScope::DepartedAnimationKeyframes> StyleScope::take_published_animation_keyframes() const
{
    // The scope publishes again in the document it joins, if it joins one, under the tree scope that document gives it.
    set_flag(StyleEngineFFI::STYLE_SCOPE_HAS_PUBLISHED_RULE_CACHE, false);
    auto const* existing_fields = fields_if_any();
    auto* position_try_rules = existing_fields ? static_cast<StyleEngineFFI::PublishedPositionTryRules*>(existing_fields->published_position_try_rules) : nullptr;
    bool const has_position_try_rules = position_try_rules != nullptr;
    if (has_position_try_rules) {
        fields().published_position_try_rules = nullptr;
        StyleEngineFFI::style_engine_published_position_try_rules_release(position_try_rules);
    }
    auto* shadow_root = as_if<DOM::ShadowRoot>(*m_node);
    bool const has_animation_keyframes = has_flag(StyleEngineFFI::STYLE_SCOPE_HAS_PUBLISHED_ANIMATION_KEYFRAMES);
    set_flag(StyleEngineFFI::STYLE_SCOPE_HAS_PUBLISHED_ANIMATION_KEYFRAMES, false);
    if (!shadow_root || (!has_animation_keyframes && !has_position_try_rules))
        return {};
    return DepartedAnimationKeyframes {
        .tree_scope = shadow_root->style_engine_tree_scope(),
        .has_animation_keyframes = has_animation_keyframes,
        .has_position_try_rules = has_position_try_rules,
    };
}

TreeScopeID StyleScope::style_engine_tree_scope() const
{
    return style_engine_tree_scope_for(*m_node);
}

void StyleScope::invalidate_counter_style_cache() const
{
    set_flag(StyleEngineFFI::STYLE_SCOPE_NEEDS_COUNTER_STYLE_CACHE_UPDATE, true);
    if (auto* shadow_root = as_if<DOM::ShadowRoot>(*m_node))
        document().note_counter_style_scope_to_settle(*shadow_root);
    else
        document().set_counter_style_scopes_need_update(true);

    // Only this style scope and those whose counter style names pass on to it, which may include counter styles that
    // extend the ones defined in this scope, can resolve differently.
    m_node->document().for_each_shadow_root([&](DOM::ShadowRoot& shadow_root) {
        auto scope = shadow_root.style_scope();
        for (auto ancestor = scope.parent_style_scope(); ancestor.has_value(); ancestor = ancestor->parent_style_scope()) {
            if (ancestor->m_node == m_node) {
                scope.set_flag(StyleEngineFFI::STYLE_SCOPE_NEEDS_COUNTER_STYLE_CACHE_UPDATE, true);
                shadow_root.document().note_counter_style_scope_to_settle(shadow_root);
                break;
            }
        }
    });
}

// The precedence of a counter style rule's cascade origin: user agent, then user, then author.
u8 cascade_origin_precedence(CascadeOrigin origin)
{
    switch (origin) {
    case CascadeOrigin::UserAgent:
        return 0;
    case CascadeOrigin::User:
        return 1;
    default:
        return 2;
    }
}

void StyleScope::build_counter_style_cache(Layout::BegunRead const& read) const
{
    set_flag(StyleEngineFFI::STYLE_SCOPE_IS_DOING_COUNTER_STYLE_CACHE_UPDATE, true);

    // Counter styles can be resolved before any keyframe or function lookup builds the rule cache.
    // Publish this scope's layer order before comparing definitions from different layers.
    build_rule_cache_if_needed();

    bool const is_document = m_node->is_document();
    // OPTIMIZATION: A shadow root's scope holds only its own sheets, so one without an active sheet has no rule to
    //               collect.
    auto* rules = (is_document || has_active_author_sheets()) ? Parser::ValueParserFFI::rust_counter_style_rules_create() : nullptr;
    ScopeGuard release_rules = [&] { Parser::ValueParserFFI::rust_counter_style_rules_release(rules); };
    auto& style_engine = document().style_computer().style_engine();
    auto const tree_scope = style_engine_tree_scope();
    auto collect_counter_style_rules = [&](CSS::CascadeOrigin cascade_origin, CSS::StyleSheetState const& style_sheet) {
        if (!style_sheet.native_media_list().matches())
            return;
        Parser::ValueParserFFI::rust_counter_style_rules_add_rules_from_sheet(rules, style_sheet.native_sheet().handle(), cascade_origin_precedence(cascade_origin));
    };

    if (is_document)
        for_each_stylesheet(CSS::CascadeOrigin::User, [&](auto& sheet) { collect_counter_style_rules(CSS::CascadeOrigin::User, sheet); });
    if (rules)
        for_each_stylesheet(CSS::CascadeOrigin::Author, [&](auto& sheet) { collect_counter_style_rules(CSS::CascadeOrigin::Author, sheet); });

    // OPTIMIZATION: The predefined counter styles are the same for every document (they all come from Default.css),
    //               and so is what a document that defines no counter style of its own registers. Every new iframe
    //               and SVG image registers them in its first style update, so they are made once.
    static Parser::ValueParserFFI::RegisteredCounterStyles const* user_agent_counter_styles = nullptr;
    bool const sheets_define_counter_styles = rules && !Parser::ValueParserFFI::rust_counter_style_rules_is_empty(rules);
    set_flag(StyleEngineFFI::STYLE_SCOPE_SHEETS_DEFINE_COUNTER_STYLES, sheets_define_counter_styles);
    bool const registers_only_user_agent_counter_styles = is_document && !sheets_define_counter_styles;
    // OPTIMIZATION: A shadow root's scope registers only the counter styles its own sheets define, and leaves every other
    //               name to the outer scopes, so one whose sheets define none registers nothing. That spares asking the
    //               style engine for the layers of no rules, which waits on it, for every new shadow root, such as the
    //               user-agent shadow tree of each form control.
    bool const registers_no_counter_styles = !is_document && !sheets_define_counter_styles;
    auto const* previous_counter_styles = counter_styles_of(fields_if_any());
    Parser::ValueParserFFI::RegisteredCounterStyles const* counter_styles = nullptr;
    if (registers_only_user_agent_counter_styles && user_agent_counter_styles) {
        counter_styles = Parser::ValueParserFFI::rust_counter_styles_retain(user_agent_counter_styles);
    } else if (!registers_no_counter_styles) {
        // NB: Only the document's style scope registers the predefined counter styles, so that overrides of them are
        //     inherited by shadow roots.
        if (is_document)
            for_each_stylesheet(CSS::CascadeOrigin::UserAgent, [&](auto& sheet) { collect_counter_style_rules(CSS::CascadeOrigin::UserAgent, sheet); });
        auto parent = parent_style_scope();
        auto outer_scopes = parent.has_value() ? parent->counter_style_lookup_chain(read) : CounterStyleLookupChain {};
        auto length_resolution_context = to_ffi_length_resolution_context(CSS::Length::ResolutionContext::for_document(document()));
        counter_styles = Parser::ValueParserFFI::rust_counter_styles_resolve(rules, style_engine.host(), &read, tree_scope.value(), is_document, outer_scopes.data(), outer_scopes.size(), previous_counter_styles, &length_resolution_context);
        if (registers_only_user_agent_counter_styles)
            user_agent_counter_styles = Parser::ValueParserFFI::rust_counter_styles_retain(counter_styles);
    }

    // NB: A scope that registers nothing resolves every name in the outer scopes, which may have changed, as they are what
    //     rebuilds it then, so it takes a new identity every time but the first, before which no style can have read
    //     its environment.
    bool const outer_scopes_may_have_changed = registers_no_counter_styles && has_flag(StyleEngineFFI::STYLE_SCOPE_HAS_BUILT_COUNTER_STYLE_CACHE);
    set_flag(StyleEngineFFI::STYLE_SCOPE_HAS_BUILT_COUNTER_STYLE_CACHE, true);
    if (counter_styles != previous_counter_styles || outer_scopes_may_have_changed) {
        auto identity = document().next_counter_style_environment_identity();
        fields().counter_style_environment_identity = identity;
        // The style engine names the same registry on every record it computes against it.
        StyleEngineFFI::style_engine_set_counter_style_environment_identity(style_engine.host(), tree_scope, identity);
    }
    Parser::ValueParserFFI::rust_counter_styles_release(previous_counter_styles);
    if (counter_styles || previous_counter_styles)
        fields().counter_styles = counter_styles;

    set_flag(StyleEngineFFI::STYLE_SCOPE_IS_DOING_COUNTER_STYLE_CACHE_UPDATE, false);
    set_flag(StyleEngineFFI::STYLE_SCOPE_NEEDS_COUNTER_STYLE_CACHE_UPDATE, false);
}

void StyleScope::build_counter_style_cache_if_needed(Layout::BegunRead const& read) const
{
    if (has_flag(StyleEngineFFI::STYLE_SCOPE_NEEDS_COUNTER_STYLE_CACHE_UPDATE) && !has_flag(StyleEngineFFI::STYLE_SCOPE_IS_DOING_COUNTER_STYLE_CACHE_UPDATE))
        build_counter_style_cache(read);
}

u64 StyleScope::counter_style_environment_identity(Layout::BegunRead const& read) const
{
    build_counter_style_cache_if_needed(read);
    // NB: This is asked for whenever a style that depends on the counter style environment is published, which is
    //     what the layout tree build and the generated content counter style comparison resolve counter styles
    //     for, against the published registry.
    if (!has_flag(StyleEngineFFI::STYLE_SCOPE_IS_DOING_COUNTER_STYLE_CACHE_UPDATE))
        publish_counter_style_lookup_chain(read);
    auto const* fields = fields_if_any();
    return fields ? fields->counter_style_environment_identity : 0;
}

Optional<StyleScope> StyleScope::parent_style_scope() const
{
    auto* shadow_root = as_if<DOM::ShadowRoot>(*m_node);
    if (!shadow_root)
        return {};
    auto* host = shadow_root->host();
    if (!host)
        return {};
    auto& root = host->root();
    if (auto* host_shadow_root = as_if<DOM::ShadowRoot>(root)) {
        if (host_shadow_root->uses_document_style_sheets())
            return root.document().style_scope();
        return host_shadow_root->style_scope();
    }
    if (auto* document = as_if<DOM::Document>(root))
        return document->style_scope();
    // A detached host's node tree is rooted at an ordinary element, which carries no tree-scoped names of its own.
    return {};
}

// The counter styles of every scope a counter style name used in this scope is looked up in, nearest first.
StyleScope::CounterStyleLookupChain StyleScope::counter_style_lookup_chain(Layout::BegunRead const& read) const
{
    CounterStyleLookupChain chain;
    for (Optional<StyleScope> scope = *this; scope.has_value(); scope = scope->parent_style_scope()) {
        scope->build_counter_style_cache_if_needed(read);
        if (auto const* counter_styles = counter_styles_of(scope->fields_if_any()))
            chain.append(counter_styles);
    }
    return chain;
}

bool StyleScope::list_style_type_depends_on_counter_value(StyleValueFFI::StyleValueData const* list_style_type) const
{
    Layout::ForcedReadScope read { document() };
    auto scopes = counter_style_lookup_chain(read);
    return Parser::ValueParserFFI::rust_list_style_type_depends_on_counter_value(list_style_type, scopes.span());
}

// Settles every scope a counter style name used in this scope may be looked up in, and publishes what each registers
// to the layout node arena, so that the arena answers every lookup the way counter_style_lookup_chain() does.
void StyleScope::publish_counter_style_lookup_chain(Layout::BegunRead const& read) const
{
    for (Optional<StyleScope> scope = *this; scope.has_value(); scope = scope->parent_style_scope()) {
        scope->build_counter_style_cache_if_needed(read);
        scope->publish_counter_styles_if_changed();
    }
}

void StyleScope::publish_counter_styles_if_changed() const
{
    auto parent = parent_style_scope();
    auto parent_tree_scope = parent.has_value() ? parent->style_engine_tree_scope() : Optional<TreeScopeID> {};
    auto const* existing_fields = fields_if_any();
    auto identity = existing_fields ? existing_fields->counter_style_environment_identity : 0;
    bool const published_identity = has_flag(StyleEngineFFI::STYLE_SCOPE_HAS_PUBLISHED_COUNTER_STYLE_ENVIRONMENT) && existing_fields->published_counter_style_environment_identity == identity;
    bool const published_parent = has_flag(StyleEngineFFI::STYLE_SCOPE_HAS_PUBLISHED_PARENT_COUNTER_STYLE_SCOPE)
        ? parent_tree_scope.has_value() && existing_fields->published_parent_counter_style_scope == parent_tree_scope->value()
        : !parent_tree_scope.has_value();
    if (published_identity && published_parent)
        return;

    Parser::ValueParserFFI::render_state_publish_counter_styles(
        document().layout_node_arena().host(),
        style_engine_tree_scope().value(),
        parent_tree_scope.has_value() ? parent_tree_scope->value() : 0,
        parent_tree_scope.has_value(),
        counter_styles_of(existing_fields));
    auto& fields = this->fields();
    fields.published_counter_style_environment_identity = identity;
    set_flag(StyleEngineFFI::STYLE_SCOPE_HAS_PUBLISHED_COUNTER_STYLE_ENVIRONMENT, true);
    fields.published_parent_counter_style_scope = parent_tree_scope.has_value() ? parent_tree_scope->value() : 0;
    set_flag(StyleEngineFFI::STYLE_SCOPE_HAS_PUBLISHED_PARENT_COUNTER_STYLE_SCOPE, parent_tree_scope.has_value());
}

DOM::Document& StyleScope::document() const
{
    return m_node->document();
}

void StyleScope::for_each_active_css_style_sheet(Function<void(CSS::StyleSheetState&)> const& callback) const
{
    for_each_sheet(m_node, StyleEngineFFI::FfiScopeSheets::Active, callback);
}

}
