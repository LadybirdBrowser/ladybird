/*
 * Copyright (c) 2020-2021, the SerenityOS developers.
 * Copyright (c) 2021-2026, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/RefPtr.h>
#include <AK/Utf16String.h>
#include <AK/Vector.h>
#include <LibGC/Ptr.h>
#include <LibURL/URL.h>
#include <LibWeb/CSS/DescriptorID.h>
#include <LibWeb/CSS/Parser/RuleContext.h>
#include <LibWeb/CSS/Parser/RustSyntaxParsing.h>
#include <LibWeb/CSS/RustMediaList.h>
#include <LibWeb/CSS/URL.h>
#include <LibWeb/ComputedValuesRustFFI.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::CSS::Parser {

enum class ParsingMode {
    Normal,
    ContentBlocker,
};

struct WEB_API ParsingParams {
    explicit ParsingParams(ParsingMode = ParsingMode::Normal);
    explicit ParsingParams(DOM::Document const&, ParsingMode = ParsingMode::Normal);

    GC::Ptr<DOM::Document const> document;
    ParsingMode mode { ParsingMode::Normal };

    Vector<RuleContext> rule_context;
    RustNamespaceContext declared_namespaces;
};

// Main-thread context extraction and result wrapping for the Rust CSS parser.
class Parser {
    AK_MAKE_NONCOPYABLE(Parser);
    AK_MAKE_NONMOVABLE(Parser);

public:
    AK_ALLOC_WITH_KMALLOC;

    explicit Parser(ParsingParams);
    static void parse_stylesheet_off_thread(ParsingParams const&, Utf16String, Function<void(RustStyleSheetParse)>);

    NonnullRefPtr<CSS::StyleSheetState> parse_as_css_stylesheet(Utf16View, Optional<::URL::URL> location, RustMediaList = {});
    NonnullRefPtr<StyleSheetState> create_css_stylesheet(RustStyleSheetParse const&, Optional<::URL::URL> location, RustMediaList = {});

    Optional<RustRule> parse_as_css_rule(Utf16View);
    RustRuleList parse_as_stylesheet_contents(Utf16View);

private:
    RustStyleSheetParse parse_stylesheet(Utf16View);
    // Self-referential: `context` points into this object's storage.
    struct ParseContextStorage {
        AK_ALLOC_WITH_KMALLOC;

        AK_MAKE_NONCOPYABLE(ParseContextStorage);
        AK_MAKE_NONMOVABLE(ParseContextStorage);

    public:
        explicit ParseContextStorage(Parser&);

        Optional<ValueParserFFI::FfiViewportSize> viewport_size;
        StringView document_url;
        ValueParserFFI::ParseContext context {};
    };

    // The rule contexts as the bytes the Rust parser reads them as.
    ReadonlyBytes rule_context_bytes() const
    {
        static_assert(sizeof(RuleContext) == sizeof(u8));
        return { reinterpret_cast<u8 const*>(m_rule_context.data()), m_rule_context.size() };
    }

    GC::Ptr<DOM::Document const> m_document;
    ParsingMode m_parsing_mode { ParsingMode::Normal };

    size_t m_random_function_index = 0;
    Vector<RuleContext> m_rule_context;
    RustNamespaceContext m_declared_namespaces;
};

}

namespace Web {

NonnullRefPtr<CSS::StyleSheetState> parse_css_stylesheet(CSS::Parser::ParsingParams const&, StringView, Optional<::URL::URL> location = {}, CSS::RustMediaList media_list = {});
NonnullRefPtr<CSS::StyleSheetState> parse_css_stylesheet(CSS::Parser::ParsingParams const&, Utf16View, Optional<::URL::URL> location = {}, CSS::RustMediaList media_list = {});
Optional<CSS::RustRule> parse_css_rule(CSS::Parser::ParsingParams const&, Utf16View);
WEB_API ErrorOr<Utf16String> css_decode_bytes(Optional<StringView> const& environment_encoding, Optional<StringView> mime_type_charset, ReadonlyBytes encoded_string);

}
