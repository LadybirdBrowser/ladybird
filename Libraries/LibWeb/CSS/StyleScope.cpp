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
#include <LibWeb/CSS/StyleSheetInvalidation.h>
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

void StyleScope::initialize_a_css_style_sheet(StyleSheetState& sheet, DOM::Element& owner_node, Utf16View media, Utf16String title, Alternate alternate, OriginClean origin_clean, StyleEngineFFI::RecordInEngine record)
{
    sheet.set_owner_node(&owner_node);
    sheet.set_media(media);
    sheet.set_title(move(title));
    sheet.set_alternate(alternate == Alternate::Yes);
    sheet.set_origin_clean(origin_clean == OriginClean::Yes);

    // 2. Then run the add a CSS style sheet steps for the newly created CSS style sheet.
    StyleEngineFFI::rust_style_scope_add_a_css_style_sheet(m_node.ptr(), sheet.native_sheet().handle(), record);
}

void StyleScope::visit_edges(GC::Cell::Visitor& visitor)
{
    visitor.visit(m_node);
    visitor.visit(m_user_style_sheet);
}

StyleScope::StyleScope(GC::Ref<DOM::Node> node)
    : m_node(node)
{
}

StyleScope::~StyleScope()
{
    Parser::ValueParserFFI::rust_counter_styles_release(m_counter_styles);
    StyleEngineFFI::style_engine_published_position_try_rules_release(m_published_position_try_rules);
}

// The rule cache of every scope that defines no rule.
static StyleRuleCache const& empty_rule_cache()
{
    static auto& cache = *new StyleRuleCache;
    return cache;
}

bool StyleScope::has_active_author_sheets() const
{
    bool has_active_author_sheets = false;
    for_each_active_css_style_sheet([&](auto&) { has_active_author_sheets = true; });
    return has_active_author_sheets;
}

void StyleScope::build_rule_cache()
{
    // OPTIMIZATION: A shadow root's scope holds only its own sheets, so one with no active sheet defines no rule, and
    //               has nothing to publish where it never published anything. That spares a rule cache for every shadow
    //               root without sheets, such as the user-agent shadow tree of each form control. rule_cache() answers
    //               with an empty one, shared by all of them, until a sheet change invalidates this scope's.
    if (!m_rule_cache.has_value() && !m_node->is_document() && !StyleEngineFFI::rust_style_scope_has_published_named_layer_order(m_node.ptr()) && !m_has_published_animation_keyframes
        && !m_published_position_try_rules && !has_active_author_sheets()) {
        m_has_published_rule_cache = true;
        return;
    }

    if (!m_rule_cache.has_value()) {
        m_rule_cache.emplace();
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

    if (!m_has_published_rule_cache) {
        publish_cascade_layer_order();
        publish_animation_keyframes();
        publish_position_try_rules();
        m_has_published_rule_cache = true;
    }
}

void StyleScope::invalidate_style_cache()
{
    document().note_style_sheet_set_change();
    m_rule_cache.clear();
    m_has_published_rule_cache = false;
    // The registered custom properties cache is built from the document's active stylesheets, so it only needs a
    // rebuild when the document scope's rule set changes.
    if (m_node->is_document())
        document().set_needs_registered_properties_cache_update();
}

void StyleScope::invalidate_user_style_sheet()
{
    m_user_style_sheet_needs_update = true;
    m_user_style_sheet = nullptr;
    invalidate_style_cache();
    invalidate_counter_style_cache();
}

u64 StyleScope::add_injected_style_sheet(Utf16String text, CascadeOrigin origin)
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

bool StyleScope::remove_injected_style_sheet(u64 handle)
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

bool StyleScope::remove_injected_style_sheets(Utf16View text, CascadeOrigin origin)
{
    Vector<u64> handles;
    StyleEngineFFI::rust_style_scope_for_each_injected_sheet_handle(m_node.ptr(), Utf16String::from_utf16(text).into_raw(),
        origin == CascadeOrigin::User ? StyleEngineFFI::FfiInjectedOrigin::User : StyleEngineFFI::FfiInjectedOrigin::Author,
        &handles, [](void* handles, u64 handle) { static_cast<Vector<u64>*>(handles)->append(handle); });
    for (auto handle : handles)
        remove_injected_style_sheet(handle);
    return !handles.is_empty();
}

void StyleScope::injected_user_style_sheets_did_change()
{
    // NB: As with a new user style sheet, the style engine takes the change in when the document's user-agent and user
    //     sheets are recorded, which happens now if the document has a style computer yet.
    ++m_injected_user_style_sheets_version;
    invalidate_style_cache();
    invalidate_counter_style_cache();
    if (document().style_computer_if_created())
        record_non_author_stylesheets(document());
}

void StyleScope::build_user_style_sheet_if_needed()
{
    if (!m_user_style_sheet_needs_update || !is<DOM::Document>(*m_node))
        return;

    m_user_style_sheet_needs_update = false;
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
    if (!source.is_empty())
        m_user_style_sheet = parse_css_stylesheet(params, source.view());
}

void StyleScope::build_rule_cache_if_needed() const
{
    // NB: Only build_rule_cache() sets this, and whatever makes what it built stale clears it.
    if (m_has_published_rule_cache)
        return;
    const_cast<StyleScope&>(*this).build_rule_cache();
}

StyleRuleCache const& StyleScope::rule_cache() const
{
    build_rule_cache_if_needed();
    return m_rule_cache.has_value() ? *m_rule_cache : empty_rule_cache();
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
        publish_user_agent_sheet(sheet, document);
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
        auto& style_scope = const_cast<StyleScope&>(*this);
        style_scope.build_user_style_sheet_if_needed();
        if (style_scope.m_user_style_sheet)
            callback(*style_scope.m_user_style_sheet);
        for_each_sheet(m_node, StyleEngineFFI::FfiScopeSheets::InjectedUser, callback);
    }
    if (cascade_origin == CascadeOrigin::Author) {
        for_each_active_css_style_sheet(move(callback));
    }
}

void StyleScope::add_rules_to_rule_cache(CascadeOrigin cascade_origin)
{
    for_each_stylesheet(cascade_origin, [&](auto& sheet) {
        if (!sheet.native_media_list().matches())
            return;
        // OPTIMIZATION: A constructed sheet may be adopted by many shadow roots, and a user-agent sheet is one for every
        //               document of the process. What it defines is collected once, on the sheet, and every scope that
        //               takes it takes that in.
        // NB: This holds for a user-agent sheet because no @media in one holds what this collects.
        if (sheet.constructed() || cascade_origin == CascadeOrigin::UserAgent)
            m_rule_cache->add_rules_from_cache(*sheet.rule_cache());
        else
            m_rule_cache->add_rules_from_sheet(sheet, cascade_origin);
    });
}

StyleRuleCache::StyleRuleCache()
    : m_cache(StyleEngineFFI::style_engine_rule_cache_create())
{
}

StyleRuleCache::~StyleRuleCache()
{
    StyleEngineFFI::style_engine_rule_cache_release(m_cache);
}

void StyleRuleCache::add_rules_from_cache(StyleEngineFFI::StyleRuleCache const& other)
{
    StyleEngineFFI::style_engine_rule_cache_add_rules_from_cache(m_cache, &other);
}

void StyleRuleCache::add_rules_from_sheet(StyleEngineFFI::StyleRuleCache& cache, StyleSheetState& sheet, CascadeOrigin cascade_origin)
{
    auto base_url = sheet.style_resource_base_url();
    auto base_url_string = base_url.has_value() ? base_url->to_string() : String {};
    StyleEngineFFI::style_engine_rule_cache_add_rules_from_sheet(
        &cache, sheet.native_sheet().handle(), cascade_origin_precedence(cascade_origin), base_url_string.bytes(), sheet.is_origin_clean());
}

bool StyleRuleCache::has_functions() const
{
    return StyleEngineFFI::style_engine_rule_cache_has_functions(m_cache);
}

bool StyleRuleCache::has_starting_style_rules() const
{
    return StyleEngineFFI::style_engine_rule_cache_has_starting_style_rules(m_cache);
}

void StyleScope::publish_cascade_layer_order()
{
    StyleEngineFFI::rust_style_scope_publish_cascade_layer_order(m_node.ptr());
}

void StyleScope::publish_animation_keyframes()
{
    m_has_published_animation_keyframes = StyleEngineFFI::style_engine_rule_cache_publish_animation_keyframes(
        m_rule_cache->handle(), document().style_computer().style_engine().host(), style_engine_tree_scope().value(), m_has_published_animation_keyframes);
}

void StyleScope::publish_position_try_rules()
{
    auto* published = StyleEngineFFI::style_engine_rule_cache_publish_position_try_rules(
        m_rule_cache->handle(), document().style_computer().style_engine().host(), style_engine_tree_scope().value(), m_published_position_try_rules);
    if (published == m_published_position_try_rules)
        return;
    StyleEngineFFI::style_engine_published_position_try_rules_release(exchange(m_published_position_try_rules, published));

    // NB: The position options of a box are made from these rules as it is laid out, so a box whose options they
    //     moved must be laid out again.
    document().set_needs_full_layout_tree_update();
}

Optional<StyleScope::DepartedAnimationKeyframes> StyleScope::take_published_animation_keyframes()
{
    // The scope publishes again in the document it joins, if it joins one, under the tree scope that document gives it.
    m_has_published_rule_cache = false;
    bool const has_position_try_rules = m_published_position_try_rules != nullptr;
    StyleEngineFFI::style_engine_published_position_try_rules_release(exchange(m_published_position_try_rules, nullptr));
    auto* shadow_root = as_if<DOM::ShadowRoot>(*m_node);
    bool const has_animation_keyframes = exchange(m_has_published_animation_keyframes, false);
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

void StyleScope::invalidate_counter_style_cache()
{
    m_needs_counter_style_cache_update = true;
    if (auto* shadow_root = as_if<DOM::ShadowRoot>(*m_node))
        document().note_counter_style_scope_to_settle(*shadow_root);
    else
        document().set_counter_style_scopes_need_update(true);

    // Only this style scope and those whose counter style names pass on to it, which may include counter styles that
    // extend the ones defined in this scope, can resolve differently.
    m_node->document().for_each_shadow_root([&](DOM::ShadowRoot& shadow_root) {
        auto& scope = shadow_root.style_scope();
        for (auto const* ancestor = scope.parent_style_scope(); ancestor; ancestor = ancestor->parent_style_scope()) {
            if (ancestor == this) {
                scope.m_needs_counter_style_cache_update = true;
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

void StyleScope::build_counter_style_cache(Layout::BegunRead const& read)
{
    m_is_doing_counter_style_cache_update = true;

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
    m_sheets_define_counter_styles = rules && !Parser::ValueParserFFI::rust_counter_style_rules_is_empty(rules);
    bool const registers_only_user_agent_counter_styles = is_document && !m_sheets_define_counter_styles;
    // OPTIMIZATION: A shadow root's scope registers only the counter styles its own sheets define, and leaves every other
    //               name to the outer scopes, so one whose sheets define none registers nothing. That spares asking the
    //               style engine for the layers of no rules, which waits on it, for every new shadow root, such as the
    //               user-agent shadow tree of each form control.
    bool const registers_no_counter_styles = !is_document && !m_sheets_define_counter_styles;
    Parser::ValueParserFFI::RegisteredCounterStyles const* counter_styles = nullptr;
    if (registers_only_user_agent_counter_styles && user_agent_counter_styles) {
        counter_styles = Parser::ValueParserFFI::rust_counter_styles_retain(user_agent_counter_styles);
    } else if (!registers_no_counter_styles) {
        // NB: Only the document's style scope registers the predefined counter styles, so that overrides of them are
        //     inherited by shadow roots.
        if (is_document)
            for_each_stylesheet(CSS::CascadeOrigin::UserAgent, [&](auto& sheet) { collect_counter_style_rules(CSS::CascadeOrigin::UserAgent, sheet); });
        auto const* parent = parent_style_scope();
        auto outer_scopes = parent ? parent->counter_style_lookup_chain(read) : CounterStyleLookupChain {};
        auto length_resolution_context = to_ffi_length_resolution_context(CSS::Length::ResolutionContext::for_document(document()));
        counter_styles = Parser::ValueParserFFI::rust_counter_styles_resolve(rules, style_engine.host(), &read, tree_scope.value(), is_document, outer_scopes.data(), outer_scopes.size(), m_counter_styles, &length_resolution_context);
        if (registers_only_user_agent_counter_styles)
            user_agent_counter_styles = Parser::ValueParserFFI::rust_counter_styles_retain(counter_styles);
    }

    // NB: A scope that registers nothing resolves every name in the outer scopes, which may have changed, as they are what
    //     rebuilds it then, so it takes a new identity every time but the first, before which no style can have read
    //     its environment.
    bool const outer_scopes_may_have_changed = registers_no_counter_styles && m_has_built_counter_style_cache;
    m_has_built_counter_style_cache = true;
    if (counter_styles != m_counter_styles || outer_scopes_may_have_changed) {
        m_counter_style_environment_identity = document().next_counter_style_environment_identity();
        // The style engine names the same registry on every record it computes against it.
        StyleEngineFFI::style_engine_set_counter_style_environment_identity(style_engine.host(), tree_scope, m_counter_style_environment_identity);
    }
    Parser::ValueParserFFI::rust_counter_styles_release(m_counter_styles);
    m_counter_styles = counter_styles;

    m_is_doing_counter_style_cache_update = false;
    m_needs_counter_style_cache_update = false;
}

u64 StyleScope::counter_style_environment_identity(Layout::BegunRead const& read) const
{
    if (m_needs_counter_style_cache_update && !m_is_doing_counter_style_cache_update)
        const_cast<StyleScope*>(this)->build_counter_style_cache(read);
    // NB: This is asked for whenever a style that depends on the counter style environment is published, which is
    //     what the layout tree build and the generated content counter style comparison resolve counter styles
    //     for, against the published registry.
    if (!m_is_doing_counter_style_cache_update)
        publish_counter_style_lookup_chain(read);
    return m_counter_style_environment_identity;
}

StyleScope* StyleScope::parent_style_scope() const
{
    auto* shadow_root = as_if<DOM::ShadowRoot>(*m_node);
    if (!shadow_root)
        return nullptr;
    auto* host = shadow_root->host();
    if (!host)
        return nullptr;
    auto& root = host->root();
    if (auto* host_shadow_root = as_if<DOM::ShadowRoot>(root)) {
        if (host_shadow_root->uses_document_style_sheets())
            return &root.document().style_scope();
        return &host_shadow_root->style_scope();
    }
    if (auto* document = as_if<DOM::Document>(root))
        return &document->style_scope();
    // A detached host's node tree is rooted at an ordinary element, which carries no tree-scoped names of its own.
    return nullptr;
}

// The counter styles of every scope a counter style name used in this scope is looked up in, nearest first.
StyleScope::CounterStyleLookupChain StyleScope::counter_style_lookup_chain(Layout::BegunRead const& read) const
{
    CounterStyleLookupChain chain;
    for (auto const* scope = this; scope; scope = scope->parent_style_scope()) {
        if (scope->m_needs_counter_style_cache_update && !scope->m_is_doing_counter_style_cache_update)
            const_cast<StyleScope*>(scope)->build_counter_style_cache(read);
        if (scope->m_counter_styles)
            chain.append(scope->m_counter_styles);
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
    for (auto const* scope = this; scope; scope = scope->parent_style_scope()) {
        if (scope->m_needs_counter_style_cache_update && !scope->m_is_doing_counter_style_cache_update)
            const_cast<StyleScope*>(scope)->build_counter_style_cache(read);
        scope->publish_counter_styles_if_changed();
    }
}

void StyleScope::publish_counter_styles_if_changed() const
{
    auto const* parent = parent_style_scope();
    auto parent_tree_scope = parent ? parent->style_engine_tree_scope() : Optional<TreeScopeID> {};
    if (m_published_counter_style_environment_identity == m_counter_style_environment_identity && m_published_parent_counter_style_scope == parent_tree_scope)
        return;

    Parser::ValueParserFFI::render_state_publish_counter_styles(
        document().layout_node_arena().host(),
        style_engine_tree_scope().value(),
        parent_tree_scope.has_value() ? parent_tree_scope->value() : 0,
        parent_tree_scope.has_value(),
        m_counter_styles);
    m_published_counter_style_environment_identity = m_counter_style_environment_identity;
    m_published_parent_counter_style_scope = parent_tree_scope;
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
