/*
 * Copyright (c) 2025, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashMap.h>
#include <AK/HashTable.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/RefPtr.h>
#include <AK/Utf16FlyString.h>
#include <AK/Utf16String.h>
#include <AK/Vector.h>
#include <LibGC/Cell.h>
#include <LibGC/Ptr.h>
#include <LibWeb/CSS/CascadeOrigin.h>
#include <LibWeb/CSS/RustDeclarationBlock.h>
#include <LibWeb/CSS/RustRule.h>
#include <LibWeb/CSS/Selector.h>
#include <LibWeb/CSS/StyleSheetIdentifier.h>
#include <LibWeb/Forward.h>

namespace Web::CSS::Parser::ValueParserFFI {

struct RegisteredCounterStyles;

}

namespace Web::CSS::StyleEngineFFI {

struct PublishedPositionTryRules;
struct StyleRuleCache;

}

namespace Web::CSS::StyleValueFFI {

union StyleValueData;

}

namespace Web::CSS {

class StyleScope;

// What a StyleEngine rule identity has to be turned back into before it can decide anything: the
// declaration it carries and where that declaration sits in the cascade.
struct StyleEngineRuleTarget {
    u64 rule_identity;
    u32 declaration_version;
    RustDeclarationBlockSnapshot declaration;
    RefPtr<StyleSheetState const> source_style_sheet;
    bool has_container_conditions { false };
    Utf16FlyString qualified_layer_name;
    CascadeOrigin cascade_origin { CascadeOrigin::Author };
};

// The precedence of a cascade origin among rules that are not cascaded: user agent, then user, then author.
u8 cascade_origin_precedence(CascadeOrigin);

// What one style scope holds that is about the program rather than about any element, which Rust collects and keeps.
class StyleRuleCache {
    AK_MAKE_NONCOPYABLE(StyleRuleCache);
    AK_MAKE_NONMOVABLE(StyleRuleCache);

public:
    AK_ALLOC_WITH_KMALLOC;

    StyleRuleCache();
    ~StyleRuleCache();

    // Take in what the effective rules of a later sheet define.
    void add_rules_from_sheet(StyleSheetState& sheet, CascadeOrigin cascade_origin) { add_rules_from_sheet(*m_cache, sheet, cascade_origin); }
    static void add_rules_from_sheet(StyleEngineFFI::StyleRuleCache&, StyleSheetState&, CascadeOrigin);
    // Take in what another cache collected, as if from a later sheet.
    void add_rules_from_cache(StyleEngineFFI::StyleRuleCache const&);

    bool has_functions() const;
    bool has_starting_style_rules() const;

    StyleEngineFFI::StyleRuleCache const* handle() const { return m_cache; }

private:
    StyleEngineFFI::StyleRuleCache* m_cache;
};

class StyleScope {
    AK_MAKE_NONCOPYABLE(StyleScope);
    AK_MAKE_NONMOVABLE(StyleScope);

public:
    explicit StyleScope(GC::Ref<DOM::Node>);
    ~StyleScope();

    DOM::Node& node() const { return m_node; }
    DOM::Document& document() const;

    Vector<NonnullRefPtr<StyleSheetState>> const& style_sheets() const { return m_style_sheets; }

    enum class StyleEngineUpdate : u8 {
        Record,
        Defer,
    };
    void add_a_css_style_sheet(StyleSheetState&, StyleEngineUpdate = StyleEngineUpdate::Record);
    void remove_a_css_style_sheet(StyleSheetState&, StyleEngineUpdate = StyleEngineUpdate::Record);
    void move_sheet(StyleSheetState&, StyleScope& destination);
    void attach_sheet_to_style_engine(StyleSheetState&);
    // The sheet that follows the sheet in cascade order, or null.
    StyleSheetState* following_sheet(StyleSheetState&);
    enum class Alternate : u8 {
        No,
        Yes,
    };
    enum class OriginClean : u8 {
        No,
        Yes,
    };
    NonnullRefPtr<StyleSheetState> create_a_css_style_sheet(Utf16View css_text, DOM::Element* owner_node, Utf16View media, Utf16String title, Alternate, OriginClean, Optional<::URL::URL> location, StyleSheetState* parent_style_sheet, StyleSheetImport* owner_import, StyleEngineUpdate = StyleEngineUpdate::Record);
    void initialize_a_css_style_sheet(StyleSheetState&, DOM::Element* owner_node, Utf16View media, Utf16String title, Alternate, OriginClean, StyleSheetState* parent_style_sheet, StyleSheetImport* owner_import, StyleEngineUpdate = StyleEngineUpdate::Record);

    [[nodiscard]] StyleRuleCache const& rule_cache() const;
    void invalidate_style_cache();
    void publish_cascade_layer_order(StyleSheetState* pending_attachment = nullptr);
    void publish_animation_keyframes();
    void publish_position_try_rules();
    void invalidate_user_style_sheet();

    // Style sheets that are added to a document from outside of it, such as by a WebExtension. They take part in the
    // cascade with their origin, but are not in any StyleSheetList and no script of the document can reach them. Those
    // of the user origin follow the user style sheet, and apply in shadow trees as it does. Those of the author origin
    // follow every author style sheet of the document, the adopted ones included, and apply to the document tree only.
    // Only a document's scope holds them.
    struct InjectedStyleSheet {
        u64 handle { 0 };
        CascadeOrigin origin { CascadeOrigin::Author };
        Utf16String text;
        NonnullRefPtr<StyleSheetState> sheet;
    };
    // Parses and adds a sheet, and returns the handle that removes it, which no other sheet of the process has.
    u64 add_injected_style_sheet(Utf16String text, CascadeOrigin);
    // Removes the sheet with the handle, and returns whether there was one.
    bool remove_injected_style_sheet(u64 handle);
    // Removes every sheet added with the text and origin, and returns whether there was one.
    bool remove_injected_style_sheets(Utf16View text, CascadeOrigin);
    void for_each_injected_style_sheet(CascadeOrigin, Function<void(StyleSheetState&)> const&) const;
    [[nodiscard]] StyleSheetState* first_injected_author_style_sheet() const;
    // Changes whenever the injected sheets of the user origin do.
    [[nodiscard]] u64 injected_user_style_sheets_version() const { return m_injected_user_style_sheets_version; }

    // The rows a shadow root's scope published to the style engine, taken from the scope as the root leaves its
    // document, to be given up before the next style update.
    struct DepartedAnimationKeyframes {
        TreeScopeID tree_scope;
        // NB: Whether the scope published a `@keyframes` row.
        bool has_animation_keyframes { false };
        // NB: Whether the scope published a `@position-try` row too, which is given up along with this one.
        bool has_position_try_rules { false };
    };
    [[nodiscard]] Optional<DepartedAnimationKeyframes> take_published_animation_keyframes();

    void for_each_stylesheet(CascadeOrigin, Function<void(CSS::StyleSheetState&)> const&) const;
    // Has the process keep the rules of the default user agent sheet and index them on a thread of their own, before the
    // first document needing them does, once a task after this one runs.
    static void prepare_user_agent_rules(DOM::Document&);
    // Lets go of the parsed sheets and sheet segments only the process keeps, past the documents that used them.
    static WEB_API void release_kept_data();
    // Lets go of the shaped texts that this thread and the style and layout threads keep, for a process short of memory.
    static WEB_API void release_shaped_texts();
    static WEB_API void for_each_user_agent_stylesheet(bool include_quirks_mode_stylesheet, bool include_mathml_and_svg_stylesheets, Function<void(CSS::StyleSheetState&, StyleSheetIdentifier const&)> const&);
    void build_user_style_sheet_if_needed();

    void build_rule_cache_if_needed() const;

    [[nodiscard]] TreeScopeID style_engine_tree_scope() const;

    void for_each_active_css_style_sheet(Function<void(CSS::StyleSheetState&)> const& callback) const;

    void invalidate_counter_style_cache();
    [[nodiscard]] bool sheets_define_counter_styles() const { return m_sheets_define_counter_styles; }
    void build_counter_style_cache(Layout::BegunRead const& read);
    u64 counter_style_environment_identity(Layout::BegunRead const& read) const;
    void publish_counter_style_lookup_chain(Layout::BegunRead const& read) const;
    // Whether the marker text of a list item with this `list-style-type` value differs between counter values.
    bool list_style_type_depends_on_counter_value(StyleValueFFI::StyleValueData const* list_style_type) const;

    // https://drafts.csswg.org/css-shadow-1/#tree-scoped-name-global
    // The scope a global tree-scoped name this scope does not define is looked up in next, if any.
    [[nodiscard]] StyleScope* parent_style_scope() const;

    void visit_edges(GC::Cell::Visitor&);

    // Whether the style engine holds a `@keyframes` row this scope published.
    bool m_has_published_animation_keyframes { false };

    // The @position-try rules the style engine holds of this scope; null when it holds none.
    StyleEngineFFI::PublishedPositionTryRules* m_published_position_try_rules { nullptr };

    RefPtr<StyleSheetState> m_user_style_sheet;
    bool m_user_style_sheet_needs_update { true };

    bool m_needs_counter_style_cache_update : 1 { true };
    bool m_is_doing_counter_style_cache_update : 1 { false };
    bool m_sheets_define_counter_styles : 1 { false };
    bool m_has_built_counter_style_cache : 1 { false };
    bool m_has_published_named_layer_order : 1 { false };
    // Whether the style engine holds this scope's layer order and keyframes as the rule cache resolved them.
    bool m_has_published_rule_cache : 1 { false };
    u64 m_counter_style_environment_identity { 0 };
    // What the layout node arena last received from this scope: the counter style environment it registered, and the
    // scope a name it does not register is looked for in next.
    mutable Optional<u64> m_published_counter_style_environment_identity;
    mutable Optional<TreeScopeID> m_published_parent_counter_style_scope;
    // The counter styles this scope registers, which Rust holds; null when it registers none.
    Parser::ValueParserFFI::RegisteredCounterStyles const* m_counter_styles { nullptr };

    GC::Ref<DOM::Node> m_node;

private:
    void build_rule_cache();
    [[nodiscard]] bool has_active_author_sheets() const;
    void add_rules_to_rule_cache(CascadeOrigin);

    Optional<StyleRuleCache> m_rule_cache;

    using CounterStyleLookupChain = Vector<Parser::ValueParserFFI::RegisteredCounterStyles const*, 4>;
    [[nodiscard]] CounterStyleLookupChain counter_style_lookup_chain(Layout::BegunRead const& read) const;
    void publish_counter_styles_if_changed() const;

    void injected_user_style_sheets_did_change();

    void add_sheet(StyleSheetState&, StyleEngineUpdate);
    void remove_sheet(StyleSheetState&, StyleEngineUpdate);
    void insert_sheet_in_tree_order(StyleSheetState&);

    Vector<NonnullRefPtr<StyleSheetState>> m_style_sheets;
    Vector<InjectedStyleSheet> m_injected_style_sheets;
    u64 m_injected_user_style_sheets_version { 0 };
    // https://www.w3.org/TR/cssom/#preferred-css-style-sheet-set-name
    Utf16String m_preferred_css_style_sheet_set_name;
    // https://www.w3.org/TR/cssom/#last-css-style-sheet-set-name
    Optional<Utf16String> m_last_css_style_sheet_set_name;
};

}
