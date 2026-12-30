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
#include <LibGfx/Color.h>
#include <LibURL/Forward.h>
#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/DOM/DocumentFragment.h>
#include <LibWeb/DOM/FragmentSerializationMode.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/DocumentReadyState.h>
#include <LibWeb/HTML/Parser/HTMLEncodingDetection.h>
#include <LibWeb/HTML/Parser/ParserScriptingMode.h>
#include <LibWebCommon/MimeSniff/MimeType.h>

enum class RustFfiHtmlNamespace;
struct RustFfiHtmlUtf16View;

namespace Web::HTML {

class HTMLParser;

namespace Parser {

extern "C" {
// Defined in Rust/src/html/the_end.rs.
void rust_html_the_end_schedule_progress_check(DOM::Document&);
}

}

extern "C" {
void web_html_parser_did_create_media_element(HTMLMediaElement&);
}

// An HTML parser, which Rust/src/html/parser.rs lays out and allocates.
class WEB_API HTMLParser final : public GC::ForeignCell {
public:
    static GC::Ref<HTMLParser> create_with_uncertain_encoding(DOM::Document&, ReadonlyBytes input);
    static GC::Ref<HTMLParser> create_from_byte_string(DOM::Document&, StringView input, ParserScriptingMode, StringView encoding, EncodingConfidence = EncodingConfidence::Certain);

    void run();
    void run_and_record_source();

    struct ParserlessCompletionToken {
        u64 parser_generation;
    };
    static ParserlessCompletionToken parserless_completion_token(DOM::Document const&);
    static void the_end(GC::Ref<DOM::Document>, ParserlessCompletionToken);
    static void the_end(GC::Ref<DOM::Document>, GC::Ptr<HTMLParser>);

    enum class AllowDeclarativeShadowRoots {
        No,
        Yes,
    };

    static WebIDL::ExceptionOr<GC::Ref<DOM::DocumentFragment>> parse_html_fragment(Variant<GC::Ref<DOM::Element>, GC::Ref<DOM::DocumentFragment>> target, Utf16View markup,
        AllowDeclarativeShadowRoots = AllowDeclarativeShadowRoots::No, ParserScriptingMode = ParserScriptingMode::Inert, FragmentFastPath = FragmentFastPath::Allow);

    void set_allow_declarative_shadow_roots(AllowDeclarativeShadowRoots);

    enum class UpdateReadiness {
        No,
        Yes,
    };

    // https://html.spec.whatwg.org/multipage/parsing.html#abort-a-parser
    void abort(UpdateReadiness = UpdateReadiness::No);

    bool aborted() const;
    bool stopped() const;

    void schedule_resume_check();
};

Optional<Color> parse_legacy_color_value(Utf16View);

}
