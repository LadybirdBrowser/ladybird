/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/StdLibExtras.h>
#include <AK/Vector.h>
#include <LibWeb/CSS/RustImportRule.h>
#include <LibWeb/CSS/RustMediaList.h>
#include <LibWeb/ValueParserRustFFI.h>

namespace Web::CSS {

class RustRule {
public:
    using Type = Parser::ValueParserFFI::NativeRuleType;

    explicit RustRule(Parser::ValueParserFFI::NativeRule const* rule)
        : m_rule(Parser::ValueParserFFI::rust_rule_retain(rule))
    {
    }
    RustRule(RustRule const& other)
        : RustRule(other.m_rule)
    {
    }
    RustRule(RustRule&& other)
        : m_rule(exchange(other.m_rule, nullptr))
    {
    }
    ~RustRule() { Parser::ValueParserFFI::rust_rule_release(m_rule); }

    Parser::ValueParserFFI::NativeRule const* handle() const { return m_rule; }

private:
    Parser::ValueParserFFI::NativeRule const* m_rule;
};

// A callback-scoped view of shared parsed data or an explicitly mutated rule.
class RustRuleView {
public:
    explicit RustRuleView(Parser::ValueParserFFI::NativeRuleView const& view)
        : m_view(view)
    {
    }
    u64 identity() const { return Parser::ValueParserFFI::rust_rule_view_identity(&m_view); }
    RustRule::Type type() const { return Parser::ValueParserFFI::rust_rule_view_type(&m_view); }
    auto* property() const { return Parser::ValueParserFFI::rust_rule_view_property(&m_view); }
    RustImportRule import_rule() const { return RustImportRule { Parser::ValueParserFFI::rust_rule_view_import(&m_view) }; }
    RustMediaList import_media() const { return RustMediaList { Parser::ValueParserFFI::rust_rule_view_import_media(&m_view) }; }
    Parser::ValueParserFFI::NativeRuleView const& ffi_view() const { return m_view; }

private:
    Parser::ValueParserFFI::NativeRuleView const& m_view;
};

class RustNamespaceContext {
public:
    RustNamespaceContext() = default;
    explicit RustNamespaceContext(Parser::ValueParserFFI::NativeNamespaceContext const* context)
        : m_context(context)
    {
    }
    RustNamespaceContext(RustNamespaceContext const& other)
        : m_context(Parser::ValueParserFFI::rust_namespace_context_retain(other.m_context))
    {
    }
    RustNamespaceContext(RustNamespaceContext&& other)
        : m_context(exchange(other.m_context, nullptr))
    {
    }
    RustNamespaceContext& operator=(RustNamespaceContext other)
    {
        swap(m_context, other.m_context);
        return *this;
    }
    ~RustNamespaceContext() { Parser::ValueParserFFI::rust_namespace_context_release(m_context); }
    auto* handle() const { return m_context; }

private:
    Parser::ValueParserFFI::NativeNamespaceContext const* m_context { nullptr };
};

class RustRuleList {
    AK_MAKE_NONCOPYABLE(RustRuleList);

public:
    enum class Ownership {
        Adopt,
        Borrow,
    };

    RustRuleList()
        : m_list(Parser::ValueParserFFI::rust_rule_list_create())
    {
    }
    // Adopt an owned reference returned by Rust.
    explicit RustRuleList(Parser::ValueParserFFI::NativeRuleList const* list, Ownership ownership = Ownership::Adopt)
        : m_list(list)
        , m_ownership(ownership)
    {
    }
    RustRuleList(RustRuleList&& other)
        : m_list(exchange(other.m_list, nullptr))
        , m_ownership(exchange(other.m_ownership, Ownership::Adopt))
    {
    }
    ~RustRuleList()
    {
        if (m_ownership == Ownership::Adopt)
            Parser::ValueParserFFI::rust_rule_list_release(m_list);
    }
    size_t size() const { return Parser::ValueParserFFI::rust_rule_list_count(m_list); }
    bool has_counter_style_rules() const { return Parser::ValueParserFFI::rust_rule_list_has_counter_style_rules(m_list); }
    void for_each_rule(Function<bool(RustRuleView const&)> const& callback) const
    {
        Parser::ValueParserFFI::rust_rule_list_visit_rule_data(m_list, &callback, [](void const* context, Parser::ValueParserFFI::NativeRuleView const* rule) {
            return (*static_cast<Function<bool(RustRuleView const&)> const*>(context))(RustRuleView { *rule });
        });
    }

    RustRule at(size_t index) const { return RustRule { Parser::ValueParserFFI::rust_rule_list_at(m_list, index) }; }
    Parser::ValueParserFFI::NativeRuleList const* handle() const { return m_list; }

private:
    Parser::ValueParserFFI::NativeRuleList const* m_list;
    Ownership m_ownership { Ownership::Adopt };
};

}
