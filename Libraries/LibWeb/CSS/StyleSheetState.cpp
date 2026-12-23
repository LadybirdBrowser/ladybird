/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2019-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022-2026, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2024-2025, Tim Ledbetter <tim.ledbetter@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/Runtime/ExternalMemory.h>
#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/CSS/StyleScope.h>
#include <LibWeb/CSS/StyleSheetImport.h>
#include <LibWeb/CSS/StyleSheetState.h>
#include <LibWeb/ContentSecurityPolicy/BlockingAlgorithms.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/DOMURL/DOMURL.h>
#include <LibWeb/HTML/HTMLLinkElement.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/Infra/SerializedURL.h>
#include <LibWeb/Layout/RenderDocument.h>
#include <LibWeb/StyleEngineRustFFI.h>
#include <LibWeb/WebIDL/ExceptionOr.h>

namespace Web::CSS {

// NB: Implemented in Libraries/LibWeb/Bindings/Rust/src/css/exports.rs.
extern "C" {
void* web_css_style_sheet_create(Parser::ValueParserFFI::NativeStyleSheet const* sheet);
void web_css_style_sheet_set_owners(void* sheet, void* parent_style_sheet, void* owner_rule);
void* web_css_style_sheet_rule_list(void* sheet);
}

// NB: What the implementation of the sheets in Rust asks of the C++ code of LibWeb.
extern "C" {
void* web_css_create_constructed_style_sheet(void* document, Parser::ValueParserFFI::MediaList const* media, FlatPtr const* base_url);
size_t web_css_sheet_state_external_memory_size(void const* companion);
bool web_css_sheet_state_location(void const* companion, size_t* location);
Parser::ValueParserFFI::NativeRule const* web_css_sheet_state_parse_rule(void const* companion, FlatPtr rule);
Parser::ValueParserFFI::NativeRuleList const* web_css_sheet_state_parse_rules(void const* companion, FlatPtr text);
void* web_css_sheet_state_import_rule(void const* companion, u64 identity);
void* web_css_sheet_state_cssom_sheet(void const* companion);
}

static StyleSheetState const& state_from_companion(void const* companion)
{
    return *static_cast<StyleSheetState const*>(companion);
}

// Steps 1 to 3, 11 and 12 of https://drafts.csswg.org/cssom/#dom-cssstylesheet-cssstylesheet
void* web_css_create_constructed_style_sheet(void* document_cell, Parser::ValueParserFFI::MediaList const* media, FlatPtr const* base_url)
{
    auto& document = *static_cast<DOM::Document*>(static_cast<GC::Cell*>(document_cell));

    // 1. Construct a new CSSStyleSheet object sheet.
    // 2. Set sheet’s location to the base URL of the associated Document for the current principal global object.
    auto sheet = StyleSheetState::create(RustRuleList {}, &document, RustMediaList { Parser::ValueParserFFI::rust_media_list_retain(media) }, document.base_url());

    // 3. Set sheet’s stylesheet base URL to the baseURL attribute value from options.
    if (base_url) {
        // AD-HOC: This isn't explicitly mentioned in the specification, but multiple modern browsers do this.
        auto base_url_text = Utf16String::from_raw(*base_url);
        auto url = DOMURL::parse(base_url_text.utf16_view(), sheet->location());
        if (!url.has_value())
            return nullptr;

        sheet->set_base_url(url);
    }

    // 11. Set sheet’s Constructor document to the associated Document for the current global object.
    sheet->set_constructor_document(&document);

    return &sheet->cssom_sheet();
}

size_t web_css_sheet_state_external_memory_size(void const* companion)
{
    return state_from_companion(companion).external_memory_size();
}

bool web_css_sheet_state_location(void const* companion, size_t* location)
{
    auto href = state_from_companion(companion).href_for_bindings();
    if (!href.has_value())
        return false;
    *location = href.release_value().into_raw();
    return true;
}

Parser::ValueParserFFI::NativeRule const* web_css_sheet_state_parse_rule(void const* companion, FlatPtr rule)
{
    auto text = Utf16String::adopt_raw(rule);
    auto parsed_rule = state_from_companion(companion).parse_rule(text.utf16_view());
    if (!parsed_rule.has_value())
        return nullptr;
    return Parser::ValueParserFFI::rust_rule_retain(parsed_rule->handle());
}

Parser::ValueParserFFI::NativeRuleList const* web_css_sheet_state_parse_rules(void const* companion, FlatPtr text)
{
    auto source = Utf16String::adopt_raw(text);
    return Parser::ValueParserFFI::rust_rule_list_retain(state_from_companion(companion).parse_rules(source.utf16_view()).handle());
}

void* web_css_sheet_state_import_rule(void const* companion, u64 identity)
{
    return &state_from_companion(companion).import_for_rule(identity)->cssom_rule();
}

void* web_css_sheet_state_cssom_sheet(void const* companion)
{
    return &state_from_companion(companion).cssom_sheet();
}

NonnullRefPtr<StyleSheetState> StyleSheetState::create(RustRuleList rules, GC::Ptr<DOM::Document> document, RustMediaList media, Optional<::URL::URL> location, Optional<ReferrerPolicy::ReferrerPolicy> fetched_referrer_policy, StyleSheetImport const* import)
{
    return adopt_ref(*new StyleSheetState(move(rules), document, move(media), move(location), fetched_referrer_policy, import));
}

StyleSheetState::StyleSheetState(RustRuleList rules, GC::Ptr<DOM::Document> document, RustMediaList media, Optional<::URL::URL> location, Optional<ReferrerPolicy::ReferrerPolicy> fetched_referrer_policy, StyleSheetImport const* import)
    : m_native_sheet(move(rules), move(media), this)
    , m_parent_style_sheet(import ? import->parent_style_sheet() : nullptr)
    , m_fetched_referrer_policy(fetched_referrer_policy)
    , m_parsing_document(document)
{
    // The sheet takes its import's requested URL, but not the import itself: It would report its loading state to the
    // import while its own imports are still being attached.
    if (import)
        m_requested_url = import->requested_url();
    if (location.has_value())
        set_location(move(location));

    recalculate_rule_caches();
}

StyleSheetState::~StyleSheetState() = default;

Optional<Utf16String> StyleSheetState::source_text() const
{
    bool has_text = false;
    auto text = Utf16String::adopt_raw(Parser::ValueParserFFI::rust_rule_list_source_text(m_native_sheet.rules().handle(), &has_text));
    if (!has_text)
        return {};
    return text;
}

CSSRuleList const& StyleSheetState::rules() const
{
    return *static_cast<CSSRuleList const*>(web_css_style_sheet_rule_list(&cssom_sheet()));
}

void StyleSheetState::set_owner_import(RefPtr<StyleSheetImport> import)
{
    m_owner_import = import;
    update_owner_chain();
}

void StyleSheetState::update_owner_chain()
{
    if (!m_cssom_sheet)
        return;
    auto* parent = parent_style_sheet();
    auto* import = owner_import();
    web_css_style_sheet_set_owners(&*m_cssom_sheet, parent ? &parent->cssom_sheet() : nullptr, import ? &import->cssom_rule() : nullptr);
}

StyleSheetImport* StyleSheetState::import_for_rule(u64 identity) const
{
    auto import = m_imports.find(identity);
    return import != m_imports.end() ? import->value.ptr() : nullptr;
}

void StyleSheetState::visit_edges(GC::Cell::Visitor& visitor)
{
    if (m_visiting_edges)
        return;
    m_visiting_edges = true;
    ScopeGuard finish = [&] { m_visiting_edges = false; };
    visitor.visit(m_cssom_sheet.ptr());
    auto& engine = m_native_sheet.engine();
    visitor.visit(engine.owner_node);
    visitor.visit(m_parsing_document);
    visitor.visit(engine.constructor_document);
    for (auto const& import : m_imports)
        import.value->visit_edges(visitor);
    for (auto const& owner : owning_documents_or_shadow_roots())
        visitor.visit(owner);
    // NB: Weak back-references are traced by their owners.
    visitor.ignore(m_parent_style_sheet);
    visitor.ignore(m_owner_import);
    // NB: These imports are aliases of entries in m_imports, traced above.
    visitor.ignore(m_import_rules);
    // Critical subresources are non-owning aliases of the imports traced above.
    // Visiting them again would double the traversal at every import depth.
}

size_t StyleSheetState::external_memory_size() const
{
    size_t size = sizeof(*this);
    size = JS::saturating_add_external_memory_size(size, JS::utf16_string_external_memory_size(title()));
    size = JS::saturating_add_external_memory_size(size, JS::vector_external_memory_size(m_import_rules));
    size = JS::saturating_add_external_memory_size(size, JS::hash_map_external_memory_size(m_imports));
    size = JS::saturating_add_external_memory_size(size, StyleEngineFFI::rust_style_sheet_owners_external_memory_size(m_native_sheet.handle()));
    size = JS::saturating_add_external_memory_size(size, JS::vector_external_memory_size(m_critical_subresources));
    return size;
}

// https://www.w3.org/TR/cssom/#dom-cssstylesheet-insertrule
WebIDL::ExceptionOr<unsigned> StyleSheetState::insert_rule(Utf16View rule, unsigned index)
{
    auto parsed_rule = parse_rule(rule);
    if (!parsed_rule.has_value())
        return WebIDL::SyntaxError::create("Unable to parse CSS rule."_utf16);
    auto result = TRY(CSSRuleList::insert_a_css_rule(m_native_sheet.rules(), *parsed_rule, index, CSSRuleList::Nested::No));
    StyleEngineFFI::rust_sheet_rule_inserted(m_native_sheet.handle(), parsed_rule->handle());
    return result;
}

Optional<RustRule> StyleSheetState::parse_rule(Utf16View rule) const
{
    return parse_css_rule(make_parsing_params(), rule);
}

RustRuleList StyleSheetState::parse_rules(Utf16View text) const
{
    return Parser::Parser { make_parsing_params() }.parse_as_stylesheet_contents(text);
}

void StyleSheetState::for_each_effective_rule_data(TraversalOrder order, Function<void(RustRuleView const&, Utf16View)> const& callback) const
{
    Parser::ValueParserFFI::rust_style_sheet_visit_effective_rule_data(
        m_native_sheet.handle(),
        order == TraversalOrder::Preorder ? Parser::ValueParserFFI::FfiRuleTraversalOrder::Preorder : Parser::ValueParserFFI::FfiRuleTraversalOrder::Postorder,
        &callback,
        [](void const* context, Parser::ValueParserFFI::NativeRuleView const* rule, Parser::ValueParserFFI::FfiUtf16View prefix) {
            (*static_cast<Function<void(RustRuleView const&, Utf16View)> const*>(context))(
                RustRuleView { *rule }, { reinterpret_cast<char16_t const*>(prefix.utf16), prefix.length });
        });
}

void StyleSheetState::set_disabled(bool disabled)
{
    StyleEngineFFI::rust_sheet_set_disabled(m_native_sheet.handle(), disabled);
}

void StyleSheetState::for_each_owning_style_scope(Function<void(StyleScope const&)> const& callback) const
{
    for (auto& document_or_shadow_root : owning_documents_or_shadow_roots()) {
        auto style_scope = document_or_shadow_root->is_shadow_root()
            ? as<DOM::ShadowRoot>(*document_or_shadow_root).style_scope()
            : document_or_shadow_root->document().style_scope();

        callback(style_scope);
    }
}

void StyleSheetState::invalidate_owners()
{
    StyleEngineFFI::rust_sheet_invalidate_owners(m_native_sheet.handle());
}

bool StyleSheetState::has_counter_style_rules() const
{
    if (native_rules().has_counter_style_rules())
        return true;
    for (auto const& import_rule : m_import_rules) {
        auto const* imported_sheet = import_rule->loaded_style_sheet();
        if (imported_sheet && imported_sheet->has_counter_style_rules())
            return true;
    }
    return false;
}

GC::Ptr<DOM::Document> StyleSheetState::owning_document() const
{
    if (auto owners = owning_documents_or_shadow_roots(); !owners.is_empty())
        return owners.first()->document();

    if (auto* element = owner_node())
        return element->document();

    return nullptr;
}

Optional<::URL::URL> StyleSheetState::style_resource_base_url() const
{
    if (auto url = base_url(); url.has_value())
        return url;
    if (auto url = location(); url.has_value())
        return url;
    if (auto document = owning_document())
        return HTML::relevant_settings_object(*document).api_base_url();
    return {};
}

bool StyleSheetState::evaluate_media_queries(DOM::Document const& document)
{
    Parser::ValueParserFFI::NativeStyleSheetMediaEvaluation result {};
    return evaluate_media_queries(document, result);
}

bool StyleSheetState::evaluate_media_queries(DOM::Document const& document, Parser::ValueParserFFI::NativeStyleSheetMediaEvaluation& result)
{
    StyleEngineFFI::rust_sheet_evaluate_media_queries(m_native_sheet.handle(), &document, &result);
    return result.any_changed;
}

Optional<Utf16FlyString> StyleSheetState::default_namespace() const
{
    return namespace_uri(u""sv);
}

RustNamespaceContext StyleSheetState::declared_namespaces() const
{
    return RustNamespaceContext { Parser::ValueParserFFI::rust_rule_list_namespace_context(native_rules().handle()) };
}

Optional<Utf16FlyString> StyleSheetState::namespace_uri(Utf16View namespace_prefix) const
{
    Optional<Utf16FlyString> uri;
    for_each_namespace([&](Utf16View prefix, Utf16View namespace_uri) {
        if (prefix == namespace_prefix)
            uri = Utf16FlyString::from_utf16(namespace_uri);
    });
    return uri;
}

void StyleSheetState::for_each_namespace(Function<void(Utf16View, Utf16View)> const& callback) const
{
    Parser::ValueParserFFI::rust_rule_list_visit_namespaces(native_rules().handle(), &callback, [](void const* context, auto prefix, auto uri) {
        auto const& callback = *static_cast<Function<void(Utf16View, Utf16View)> const*>(context);
        callback({ reinterpret_cast<char16_t const*>(prefix.utf16), prefix.length }, { reinterpret_cast<char16_t const*>(uri.utf16), uri.length });
    });
}

void StyleSheetState::recalculate_rule_caches()
{
    if (auto* cache = exchange(m_native_sheet.engine().rule_cache, nullptr))
        StyleEngineFFI::style_engine_rule_cache_release(cache);

    m_import_rules.clear();
    auto previous_imports = move(m_imports);

    auto document = owning_document();
    if (!document)
        document = m_parsing_document;

    auto const& rules = m_native_sheet.rules();
    Vector<u64> import_identities;
    rules.for_each_rule([&](RustRuleView const& rule) {
        if (rule.type() != RustRule::Type::Import)
            return true;
        auto identity = rule.identity();
        import_identities.append(identity);
        if (auto previous = previous_imports.find(identity); previous != previous_imports.end())
            m_imports.set(identity, previous->value);
        else
            m_imports.set(identity, StyleSheetImport::create(rule, document));
        return true;
    });
    for (auto const& entry : previous_imports) {
        if (!m_imports.contains(entry.key) && entry.value->parent_style_sheet() == this)
            entry.value->set_parent_style_sheet(nullptr);
    }
    for (auto identity : import_identities) {
        if (auto* import = import_for_rule(identity); import && import->parent_style_sheet() != this)
            import->set_parent_style_sheet(this);
    }
    bool seen_namespace = false;
    rules.for_each_rule([&](RustRuleView const& rule) {
        // "Any @import rules must precede all other valid at-rules and style rules in a style sheet
        // (ignoring @charset and @layer statement rules) and must not have any other valid at-rules
        // or style rules between it and previous @import rules, or else the @import rule is invalid."
        // https://drafts.csswg.org/css-cascade-5/#at-import
        //
        // "Any @namespace rules must follow all @charset and @import rules and precede all other
        // non-ignored at-rules and style rules in a style sheet.
        // ...
        // A syntactically invalid @namespace rule (whether malformed or misplaced) must be ignored."
        // https://drafts.csswg.org/css-namespaces/#syntax
        switch (rule.type()) {
        case RustRule::Type::Import: {
            // @import rules must appear before @namespace rules, so skip this if we've seen @namespace.
            if (seen_namespace)
                return true;
            m_import_rules.append(*import_for_rule(rule.identity()));
            break;
        }
        case RustRule::Type::Namespace: {
            seen_namespace = true;
            break;
        }
        default:
            // Any other types mean that further @namespace rules are invalid, so we can stop here.
            return false;
        }
        return true;
    });
    auto& flags = m_native_sheet.engine().flags;
    flags = m_imports.is_empty() ? flags & ~DOM::RustFFI::SHEET_ENGINE_HAS_IMPORTS : flags | DOM::RustFFI::SHEET_ENGINE_HAS_IMPORTS;
}

void StyleSheetState::add_critical_subresource(StyleSheetImport& subresource)
{
    m_critical_subresources.append(subresource);
}

void StyleSheetState::remove_critical_subresource(StyleSheetImport& subresource)
{
    m_critical_subresources.remove_first_matching([&](auto const& it) { return &it == &subresource; });
    check_if_loading_completed();
}

StyleSheetState::LoadingState StyleSheetState::loading_state() const
{
    bool any_loading = false;
    bool any_errors = false;

    for (auto const& subresource : m_critical_subresources) {
        switch (subresource.loading_state()) {
        case LoadingState::Unloaded:
        case LoadingState::Loading:
            any_loading = true;
            break;
        case LoadingState::Loaded:
            break;
        case LoadingState::Error:
            any_errors = true;
            break;
        }
    }

    if (any_loading)
        return LoadingState::Loading;

    if (any_errors)
        return LoadingState::Error;

    return LoadingState::Loaded;
}

void StyleSheetState::check_if_loading_completed()
{
    auto state = loading_state();
    if (state == LoadingState::Loaded || state == LoadingState::Error) {
        // We're finished loading, so propagate that to our owner.
        if (auto* owner = owner_node(); owner && (owner->is_html_style_element() || owner->is_svg_style_element())) {
            DOM::RustFFI::rust_html_style_element_finished_loading_critical_subresources(owner, state == LoadingState::Error);
        } else if (auto* link_element = as_if<HTML::HTMLLinkElement>(owner_node())) {
            link_element->finished_loading_critical_style_subresources(state == LoadingState::Error ? HTML::HTMLLinkElement::AnyFailed::Yes : HTML::HTMLLinkElement::AnyFailed::No);
        } else if (auto* import_rule = owner_import()) {
            import_rule->set_loading_state(state);
        }
    }
}

Parser::ParsingParams StyleSheetState::make_parsing_params() const
{
    Parser::ParsingParams parsing_params;
    if (auto document = owning_document())
        parsing_params = Parser::ParsingParams { *document };

    parsing_params.declared_namespaces = declared_namespaces();
    return parsing_params;
}

Bindings::RustInterfaceCell& StyleSheetState::cssom_sheet() const
{
    if (!m_cssom_sheet) {
        m_cssom_sheet = static_cast<Bindings::RustInterfaceCell*>(web_css_style_sheet_create(m_native_sheet.handle()));
        const_cast<StyleSheetState&>(*this).update_owner_chain();
    }
    return *m_cssom_sheet;
}

void StyleSheetState::set_media(Utf16View text)
{
    native_media_list().set_text(text);
    StyleEngineFFI::rust_sheet_media_changed(m_native_sheet.handle());
}

Optional<String> StyleSheetState::href() const
{
    if (m_location.has_value())
        return m_location->to_string();
    return {};
}

Optional<Utf16String> StyleSheetState::href_for_bindings() const
{
    if (auto href = this->href(); href.has_value())
        return utf16_string_from_url_ascii(*href);
    return {};
}

ReadonlySpan<GC::Member<DOM::Node>> StyleSheetState::owning_documents_or_shadow_roots() const
{
    auto const& owners = m_native_sheet.engine().owners;
    return { owners.items, owners.size };
}

void StyleSheetState::set_constructor_document(GC::Ptr<DOM::Document const> document)
{
    m_native_sheet.engine().constructor_document = const_cast<DOM::Document*>(document.ptr());
}

SheetID StyleSheetState::style_engine_sheet_id() const
{
    return m_native_sheet.engine().engine_sheet_id;
}

bool StyleSheetState::shares_compiled_style_sheet() const
{
    return m_native_sheet.engine().flags & DOM::RustFFI::SHEET_ENGINE_SHARES_COMPILED_STYLE_SHEET;
}

DOM::Element* StyleSheetState::owner_node() const
{
    return static_cast<DOM::Element*>(m_native_sheet.engine().owner_node.ptr());
}

void StyleSheetState::set_owner_node(DOM::Element* element)
{
    m_native_sheet.engine().owner_node = element;
}

Utf16String const& StyleSheetState::title() const
{
    return m_native_sheet.engine().title;
}

void StyleSheetState::set_title(Utf16String title)
{
    m_native_sheet.engine().title = move(title);
}

void StyleSheetState::set_parent_css_style_sheet(StyleSheetState* parent)
{
    m_parent_style_sheet = parent;
    update_owner_chain();
}

}

namespace Web {

// NB: What the style elements ask of C++, see Rust/src/html/style_element.rs.
bool DOM::RustFFI::web_html_style_element_inline_behavior_is_blocked_by_csp(DOM::Node* element, size_t source_text)
{
    using ContentSecurityPolicy::Directives::Directive;
    auto source = Utf16String::from_raw(source_text);
    return ContentSecurityPolicy::should_elements_inline_type_behavior_be_blocked_by_content_security_policy(as<DOM::Element>(*element), Directive::InlineType::Style, source.utf16_view()) == Directive::Result::Blocked;
}

void* DOM::RustFFI::web_html_style_element_parse_a_style_sheet(DOM::Node* element, size_t text)
{
    auto source = Utf16String::from_raw(text);
    auto sheet = parse_css_stylesheet(CSS::Parser::ParsingParams { element->document() }, source.utf16_view(), {});
    return const_cast<CSS::Parser::ValueParserFFI::NativeStyleSheet*>(sheet.leak_ref().native_sheet().handle());
}

u8 DOM::RustFFI::web_html_style_element_sheet_loading_state(void const* companion)
{
    return to_underlying(static_cast<CSS::StyleSheetState const*>(companion)->loading_state());
}

void DOM::RustFFI::web_html_style_element_queue_critical_subresources_task(DOM::Node* node, bool success, u64 generation)
{
    auto& element = as<DOM::Element>(*node);
    element.queue_an_element_task(HTML::Task::Source::Networking, GC::create_function<void()>(GC::Heap::the(), GC::captures(element, success, generation), [](DOM::Element& element, auto& success, auto& generation) {
        DOM::RustFFI::rust_html_style_element_critical_subresources_task(&element, success, generation);
    }));
}

}
