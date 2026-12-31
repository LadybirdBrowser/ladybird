/*
 * Copyright (c) 2020-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2023-2024, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2025, Lorenz Ackermann <me@lorenzackermann.xyz>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/StatsLog.h>
#include <LibGC/Heap.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentFragment.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/NavigableContainer.h>
#include <LibWeb/HTML/Parser/HTMLParser.h>
#include <LibWeb/HTML/Parser/ParserScriptingMode.h>
#include <LibWeb/HTML/Parser/RustUtf16View.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/SimilarOriginWindowAgent.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTMLTokenizerRustFFI.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Platform/EventLoopPlugin.h>
#include <LibWeb/WebDriver/BiDi/BiDi.h>
#include <LibWeb/WebExtensions/ContentScripts.h>
#include <LibWebCommon/HTML/BrowsingContext.h>
#include <LibWebCommon/HTML/PolicyContainers.h>

namespace Web::HTML {

namespace Parser {

extern "C" {

// Defined in Rust/src/html/parser.rs.
HTMLParser* rust_html_parser_create_with_uncertain_encoding(DOM::Document&, ReadonlyBytes input);
DOM::DocumentFragment* rust_html_parse_html_fragment(DOM::Node& target, RustFfiHtmlUtf16View input, bool allow_declarative_shadow_roots, ParserScriptingMode, bool allow_fast_path);
void rust_html_parser_run(HTMLParser const*);
void rust_html_parser_run_and_record_source(HTMLParser const*);
void rust_html_parser_schedule_resume_check(HTMLParser const*);
void rust_html_parser_run_resume_check(HTMLParser const*);
void rust_html_parser_abort(HTMLParser const*, bool update_readiness);
// NB: Matches HtmlParserFlag in Rust/src/html/parser.rs.
enum class HtmlParserFlag : u8 {
    Aborted,
    Stopped,
};
bool rust_html_parser_flag(HTMLParser const*, HtmlParserFlag);
}

}

void HTMLParser::run()
{
    Parser::rust_html_parser_run(this);
}

void HTMLParser::run_and_record_source()
{
    Parser::rust_html_parser_run_and_record_source(this);
}

bool HTMLParser::aborted() const
{
    return Parser::rust_html_parser_flag(this, Parser::HtmlParserFlag::Aborted);
}

bool HTMLParser::stopped() const
{
    return Parser::rust_html_parser_flag(this, Parser::HtmlParserFlag::Stopped);
}

void HTMLParser::schedule_resume_check()
{
    Parser::rust_html_parser_schedule_resume_check(this);
}

// https://html.spec.whatwg.org/multipage/parsing.html#abort-a-parser
void HTMLParser::abort(UpdateReadiness update_readiness)
{
    Parser::rust_html_parser_abort(this, update_readiness == UpdateReadiness::Yes);
}

// The Document operations of "the end", which Rust/src/html/the_end.rs runs in the order the spec gives.
enum class TheEndOperation : u8 {
    UpdateRenderingForReadiness,
    ReportFinishedLoading,
    NotifyOfReadiness,
    LogDOMContentLoadedStatsEvent,
    QueueIdleContentScripts,
    ReleaseServiceWorkerJobs,
    InvokeWebDriverBiDiDOMContentLoaded,
    LogLoadStatsEvent,
    InvokeWebDriverBiDiLoadComplete,
};

extern "C" {
// Defined in Rust/src/html/the_end.rs.
void rust_html_the_end(DOM::Document&, HTMLParser const*, u64 parser_generation);

bool web_html_the_end_force_load_at_top(DOM::Document&);
void web_html_the_end_run(DOM::Document&, TheEndOperation);
}

HTMLParser::ParserlessCompletionToken HTMLParser::parserless_completion_token(DOM::Document const& document)
{
    return { document.parser_generation() };
}

void HTMLParser::the_end(GC::Ref<DOM::Document> document, ParserlessCompletionToken token)
{
    rust_html_the_end(document, nullptr, token.parser_generation);
}

void HTMLParser::the_end(GC::Ref<DOM::Document> document, GC::Ptr<HTMLParser> parser)
{
    rust_html_the_end(document, parser.ptr(), document->parser_generation());
}

bool web_html_the_end_force_load_at_top(DOM::Document& document)
{
    return document.policy_container()->force_load_at_top;
}

static void log_document_stats_event(DOM::Document const& document, StringView name)
{
    auto* log = Core::StatsLog::the();
    if (!log || document.is_decoded_svg() || !document.is_active())
        return;
    auto navigable = document.navigable();
    if (!navigable || !navigable->is_top_level_traversable())
        return;
    JsonObject data;
    data.set("page_id"sv, document.page().client().id().value());
    data.set("navigable_id"sv, MUST(String::formatted("{}", navigable->id())));
    data.set("document_id"sv, MUST(String::formatted("{}", document.id())));
    data.set("url"sv, document.url().serialize());
    log->event(name, move(data));
}

static void invoke_webdriver_bidi_navigation_event(DOM::Document& document, StringView event)
{
    if (!WebDriver::BiDi::is_active())
        return;
    if (auto navigable = document.navigable())
        WebDriver::BiDi::navigation_event(*navigable, event, document.during_loading_navigation_id_for_webdriver_bidi(), document.url());
}

void web_html_the_end_run(DOM::Document& document, TheEndOperation operation)
{
    switch (operation) {
    case TheEndOperation::UpdateRenderingForReadiness:
        document.update_rendering_for_readiness();
        return;
    case TheEndOperation::ReportFinishedLoading:
        document.report_finished_loading();
        return;
    case TheEndOperation::NotifyOfReadiness:
        document.notify_of_readiness();
        return;
    case TheEndOperation::LogDOMContentLoadedStatsEvent:
        log_document_stats_event(document, "DOMContentLoaded"sv);
        return;
    case TheEndOperation::QueueIdleContentScripts:
        WebExtensions::queue_idle_content_scripts(document);
        return;
    case TheEndOperation::ReleaseServiceWorkerJobs:
        document.page().client().page_did_dispatch_dom_content_loaded_for_service_worker_jobs(relevant_settings_object(document).id());
        return;
    case TheEndOperation::InvokeWebDriverBiDiDOMContentLoaded:
        // NB: The browsing context's active document's node navigable is the navigable the steps report on.
        invoke_webdriver_bidi_navigation_event(document, "browsingContext.domContentLoaded"sv);
        // AD-HOC: The browser tells extensions that the document fired DOMContentLoaded.
        if (auto navigable = document.navigable())
            navigable->page().client().page_did_dispatch_dom_content_loaded(navigable->id(), document);
        return;
    case TheEndOperation::LogLoadStatsEvent:
        log_document_stats_event(document, "load"sv);
        return;
    case TheEndOperation::InvokeWebDriverBiDiLoadComplete:
        invoke_webdriver_bidi_navigation_event(document, "browsingContext.load"sv);
        return;
    }
    VERIFY_NOT_REACHED();
}

// https://html.spec.whatwg.org/multipage/parsing.html#parsing-html-fragments
// NB: Rust/src/html/parser.rs runs the algorithm.
WebIDL::ExceptionOr<GC::Ref<DOM::DocumentFragment>> HTMLParser::parse_html_fragment(Variant<GC::Ref<DOM::Element>, GC::Ref<DOM::DocumentFragment>> target, Utf16View input, AllowDeclarativeShadowRoots allow_declarative_shadow_roots, ParserScriptingMode scripting_mode, FragmentFastPath fast_path)
{
    auto target_node = target.visit([](auto node) -> GC::Ref<DOM::Node> { return node; });
    return GC::Ref { *Parser::rust_html_parse_html_fragment(target_node, utf16_view_to_ffi(input), allow_declarative_shadow_roots == AllowDeclarativeShadowRoots::Yes, scripting_mode, fast_path == FragmentFastPath::Allow) };
}

GC::Ref<HTMLParser> HTMLParser::create_with_uncertain_encoding(DOM::Document& document, ReadonlyBytes input)
{
    return *Parser::rust_html_parser_create_with_uncertain_encoding(document, input);
}

// Called by Rust/src/html/parser.rs.
extern "C" {
void web_html_parser_set_document_source(DOM::Document&, FlatPtr source);
void web_html_parser_defer_resume_check(HTMLParser&);
}

// Called by Rust/src/html/xml_parser.rs.
extern "C" void web_xml_parser_spin_the_event_loop_until_script_is_ready(DOM::Document&, DOM::Element& script);
void web_xml_parser_spin_the_event_loop_until_script_is_ready(DOM::Document& document, DOM::Element& script)
{
    main_thread_event_loop().spin_until(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { document }, script), [](GC::Ref<DOM::Document>& document, DOM::Element& script) {
        return document->active_parser_was_aborted()
            || (!DOM::RustFFI::rust_html_has_a_style_sheet_that_is_blocking_scripts(document.ptr()) && DOM::RustFFI::rust_html_script_element_is_ready_to_be_parser_executed(&script));
    }));
}

extern "C" void web_html_parser_defer_resume_check(HTMLParser& parser)
{
    Platform::EventLoopPlugin::the().deferred_invoke(GC::create_function(GC::Heap::the(), GC::captures(parser), [](HTMLParser& self) {
        Parser::rust_html_parser_run_resume_check(&self);
    }));
}

extern "C" void web_html_parser_set_document_source(DOM::Document& document, FlatPtr source)
{
    document.set_source(Utf16String::from_raw(source));
}

}
