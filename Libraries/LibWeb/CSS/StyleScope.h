/*
 * Copyright (c) 2025, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/EnumBits.h>
#include <AK/HashMap.h>
#include <AK/HashTable.h>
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

namespace Web::CSS::StyleEngineFFI {

struct StyleRuleCache;
struct StyleScopeFields;

}

namespace Web::CSS::StyleValueFFI {

union StyleValueData;

}

namespace Web::CSS {

class StyleScope;

enum class NamespaceStyleSheets : u8 {
    None = 0,
    SVG = 1 << 0,
    MathML = 1 << 1,
    All = SVG | MathML,
};
AK_ENUM_BITWISE_OPERATORS(NamespaceStyleSheets);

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

// The style sheets and what is collected from them of a document or shadow root, which the node keeps in Rust. This is
// a handle to that state, made on demand.
class StyleScope {
public:
    explicit StyleScope(GC::Ref<DOM::Node> node)
        : m_node(node)
    {
    }

    DOM::Node& node() const { return m_node; }
    DOM::Document& document() const;

    // Calls the callback with each sheet of the list of document or shadow root CSS style sheets.
    WEB_API void for_each_css_style_sheet(Function<void(StyleSheetState&)> const&) const;
    // Calls the callback with each of those sheets, then with each adopted sheet.
    WEB_API void for_each_css_and_adopted_style_sheet(Function<void(StyleSheetState&)> const&) const;

    enum class OriginClean : u8 {
        No,
        Yes,
    };

    // What the scope holds that is about the program rather than about any element, which Rust collects and keeps, or
    // null for nothing.
    [[nodiscard]] StyleEngineFFI::StyleRuleCache const* rule_cache() const;

    void invalidate_style_cache() const;

    void invalidate_user_style_sheet() const;
    [[nodiscard]] StyleSheetState* user_style_sheet() const;

    // Style sheets that are added to a document from outside of it, such as by a WebExtension. They take part in the
    // cascade with their origin, but are not in any StyleSheetList and no script of the document can reach them. Those
    // of the user origin follow the user style sheet, and apply in shadow trees as it does. Those of the author origin
    // follow every author style sheet of the document, the adopted ones included, and apply to the document tree only.
    // Only a document's scope holds them, in Rust.
    // Parses and adds a sheet, and returns the handle that removes it, which no other sheet of the process has.
    u64 add_injected_style_sheet(Utf16String text, CascadeOrigin) const;
    // Removes the sheet with the handle, and returns whether there was one.
    bool remove_injected_style_sheet(u64 handle) const;
    // Removes every sheet added with the text and origin, and returns whether there was one.
    bool remove_injected_style_sheets(Utf16View text, CascadeOrigin) const;
    // Changes whenever the injected sheets of the user origin do.
    [[nodiscard]] u64 injected_user_style_sheets_version() const;

    void for_each_stylesheet(CascadeOrigin, Function<void(CSS::StyleSheetState&)> const&) const;

    // Has the process keep the rules of the default user agent sheet and index them on a thread of their own, before the
    // first document needing them does, once a task after this one runs.
    static void prepare_user_agent_rules(DOM::Document&);
    // The same, at once and on the calling thread, for a process that has no document yet and must not start a thread:
    // one whose copies are to share the rules and their index. The index is that of a page with scripting.
    static WEB_API void prepare_user_agent_rules_before_any_document();
    // Lets go of the parsed sheets and sheet segments only the process keeps, past the documents that used them.
    static WEB_API void release_kept_data();
    // Lets go of the shaped texts that this thread and the style and layout threads keep, for a process short of memory.
    static WEB_API void release_shaped_texts();
    static WEB_API void for_each_user_agent_stylesheet(bool include_quirks_mode_stylesheet, NamespaceStyleSheets, Function<void(CSS::StyleSheetState&, StyleSheetIdentifier const&)> const&);

    void build_user_style_sheet_if_needed() const;
    void build_rule_cache_if_needed() const;

    [[nodiscard]] TreeScopeID style_engine_tree_scope() const;

    void for_each_active_css_style_sheet(Function<void(CSS::StyleSheetState&)> const& callback) const;

    void invalidate_counter_style_cache() const;
    u64 counter_style_environment_identity(Layout::BegunRead const& read) const;
    // Whether the marker text of a list item with this `list-style-type` value differs between counter values.
    bool list_style_type_depends_on_counter_value(StyleValueFFI::StyleValueData const* list_style_type) const;

private:
    void injected_user_style_sheets_did_change() const;

    // The STYLE_SCOPE_* flags of the scope, which every scope has.
    [[nodiscard]] u16& flags() const;
    [[nodiscard]] bool has_flag(u16) const;
    void set_flag(u16, bool) const;
    // The rest of what the scope keeps, which it makes on first write; null for a scope that has not made it yet.
    [[nodiscard]] StyleEngineFFI::StyleScopeFields const* fields_if_any() const;
    [[nodiscard]] StyleEngineFFI::StyleScopeFields& fields() const;

    GC::Ref<DOM::Node> m_node;
};

}
