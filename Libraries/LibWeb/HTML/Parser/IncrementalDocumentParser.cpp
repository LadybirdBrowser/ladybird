/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Function.h>
#include <LibGC/Heap.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/Bodies.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/HTMLLinkElement.h>
#include <LibWeb/HTML/Parser/HTMLEncodingDetection.h>
#include <LibWeb/HTML/Parser/IncrementalDocumentParser.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/MIME.h>

namespace Web::HTML {

using Fetch::Infrastructure::ResponseView;

extern "C" {

// Defined in Rust/src/incremental_document_parser.rs.
void rust_html_incremental_document_parser_start(DOM::Document&, ResponseView const&, DOM::Document* container_document);
void rust_html_incremental_document_parser_process_sniff_bytes(IncrementalDocumentParser const&, ReadonlyBytes);
void rust_html_incremental_document_parser_process_body_chunk(IncrementalDocumentParser const&, ReadonlyBytes);
void rust_html_incremental_document_parser_process_end_of_body(IncrementalDocumentParser const&);
void rust_html_incremental_document_parser_process_body_error(IncrementalDocumentParser const&);
void rust_html_incremental_document_parser_run_task_to_feed_parser(IncrementalDocumentParser const&);
void rust_html_incremental_document_parser_run_deferred_start(IncrementalDocumentParser const&);

// Called by Rust/src/incremental_document_parser.rs.
void web_html_incremental_document_parser_wait_for_sniff_bytes(IncrementalDocumentParser&, DOM::Document&, ResponseView const&);
void web_html_incremental_document_parser_start_incremental_read(IncrementalDocumentParser&, DOM::Document&, ResponseView const&);
void web_html_incremental_document_parser_queue_task_to_feed_parser(IncrementalDocumentParser&, DOM::Document&);
void web_html_incremental_document_parser_register_deferred_start(IncrementalDocumentParser&, DOM::Document&);
void web_html_incremental_document_parser_document_facts(DOM::Document&, ResponseView const&, DOM::Document* container_document, void* context, void (*on_facts)(void* context, Parser::RustFfiEncodingSniffingInput const&));
void web_html_incremental_document_parser_sniff_bytes(ResponseView const&, ReadonlyBytes& out_bytes);
void web_html_incremental_document_parser_process_link_headers(DOM::Document&, ResponseView const&);
}

void IncrementalDocumentParser::start(DOM::Document& document, ResponseView const& response, GC::Ptr<DOM::Document> container_document)
{
    rust_html_incremental_document_parser_start(document, response, container_document.ptr());
}

void web_html_incremental_document_parser_wait_for_sniff_bytes(IncrementalDocumentParser& parser, DOM::Document& document, ResponseView const& response)
{
    response.body()->wait_for_sniff_bytes(GC::create_function(GC::Heap::the(), GC::captures(parser, document), [](IncrementalDocumentParser& parser, DOM::Document& document, Fetch::Infrastructure::Body::SniffBytes sniff_bytes) {
        // A failed response initializes the parser too.
        if (!document.navigation_parser_was_aborted())
            rust_html_incremental_document_parser_process_sniff_bytes(parser, sniff_bytes.bytes);
    }));
}

void web_html_incremental_document_parser_start_incremental_read(IncrementalDocumentParser& parser, DOM::Document& document, ResponseView const& response)
{
    auto& settings_object = document.relevant_settings_object();
    response.body()->incrementally_read(
        settings_object,
        GC::create_function(GC::Heap::the(), GC::captures(parser), [](IncrementalDocumentParser& parser, ByteBuffer bytes) {
            rust_html_incremental_document_parser_process_body_chunk(parser, bytes);
        }),
        GC::create_function(GC::Heap::the(), GC::captures(parser), [](IncrementalDocumentParser& parser) {
            rust_html_incremental_document_parser_process_end_of_body(parser);
        }),
        GC::create_function(GC::Heap::the(), GC::captures(parser), [](IncrementalDocumentParser& parser, Streams::StreamError) {
            rust_html_incremental_document_parser_process_body_error(parser);
        }),
        GC::Ref { settings_object });
}

void web_html_incremental_document_parser_queue_task_to_feed_parser(IncrementalDocumentParser& parser, DOM::Document& document)
{
    queue_global_task(Task::Source::Networking, document.relevant_settings_object(), GC::create_function(GC::Heap::the(), GC::captures(parser), [](IncrementalDocumentParser& parser) {
        rust_html_incremental_document_parser_run_task_to_feed_parser(parser);
    }));
}

void web_html_incremental_document_parser_register_deferred_start(IncrementalDocumentParser& parser, DOM::Document& document)
{
    if (document.has_deferred_parser_start())
        return;
    document.set_deferred_parser_start(GC::create_function(GC::Heap::the(), GC::captures(parser), [](IncrementalDocumentParser& parser) {
        rust_html_incremental_document_parser_run_deferred_start(parser);
    }));
}

void web_html_incremental_document_parser_document_facts(DOM::Document& document, ResponseView const& response, DOM::Document* container_document, void* context, void (*on_facts)(void* context, Parser::RustFfiEncodingSniffingInput const&))
{
    EncodingSniffingFacts facts { document, Fetch::Infrastructure::extract_mime_type(response.header_list()), container_document };
    on_facts(context, facts.for_input({}));
}

void web_html_incremental_document_parser_sniff_bytes(ResponseView const& response, ReadonlyBytes& out_bytes)
{
    out_bytes = response.body()->sniff_bytes_if_available()->bytes;
}

void web_html_incremental_document_parser_process_link_headers(DOM::Document& document, ResponseView const& response)
{
    HTMLLinkElement::process_link_headers(document, response.header_list(), response.url().value(), HTMLLinkElement::LinkHeaderPhase::Media);
}

}
