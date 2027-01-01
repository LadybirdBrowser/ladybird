/*
 * Copyright (c) 2020-2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16String.h>
#include <AK/Utf16View.h>
#include <LibGC/Cell.h>
#include <LibGC/Function.h>
#include <LibURL/Forward.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/DocumentReadyState.h>
#include <LibWebCommon/MimeSniff/MimeType.h>

namespace Web::HTML {

class HTMLParser;

// An HTML parser, which Rust/src/html/parser.rs lays out and allocates.
class WEB_API HTMLParser final : public GC::ForeignCell {
public:
    static GC::Ref<HTMLParser> create_with_uncertain_encoding(DOM::Document&, ReadonlyBytes input);

    void run();

    struct ParserlessCompletionToken {
        u64 parser_generation;
    };
    static ParserlessCompletionToken parserless_completion_token(DOM::Document const&);
    static void the_end(GC::Ref<DOM::Document>, ParserlessCompletionToken);
    static void the_end(GC::Ref<DOM::Document>, GC::Ptr<HTMLParser>);
};

}
