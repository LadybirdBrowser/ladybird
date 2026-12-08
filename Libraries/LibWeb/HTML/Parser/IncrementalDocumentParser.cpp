/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Infrastructure/HTTP/MIME.h>
#include <LibGC/Function.h>
#include <LibGC/Heap.h>
#include <LibTextCodec/Decoder.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/Bodies.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/HTMLLinkElement.h>
#include <LibWeb/HTML/Parser/IncrementalDocumentParser.h>
#include <LibWeb/HTML/Parser/RustUtf16View.h>

namespace Web::HTML {

namespace Parser {

extern "C" {

// Defined in Rust/src/incremental_document_parser.rs.
IncrementalDocumentParser* rust_html_incremental_document_parser_create(HTML::IncrementalDocumentParser*);
void rust_html_incremental_document_parser_destroy(IncrementalDocumentParser*);
void rust_html_incremental_document_parser_process_sniff_bytes(IncrementalDocumentParser*, ReadonlyBytes);
void rust_html_incremental_document_parser_process_body_chunk(IncrementalDocumentParser*, ReadonlyBytes);
void rust_html_incremental_document_parser_process_end_of_body(IncrementalDocumentParser*);
void rust_html_incremental_document_parser_process_body_error(IncrementalDocumentParser*, ReadonlyBytes sniff_bytes);
void rust_html_incremental_document_parser_run_task_to_feed_parser(IncrementalDocumentParser*);
void rust_html_incremental_document_parser_feed_parser(IncrementalDocumentParser*);
void rust_html_incremental_document_parser_run_deferred_start(IncrementalDocumentParser*);
bool rust_html_incremental_document_parser_change_encoding(IncrementalDocumentParser*, ReadonlyBytes encoding_name);
void rust_html_incremental_document_parser_parsing_complete(IncrementalDocumentParser*);
}

}

GC_DEFINE_ALLOCATOR(IncrementalDocumentParser);

GC::Ref<IncrementalDocumentParser> IncrementalDocumentParser::create(GC::Ref<DOM::Document> document, Fetch::Infrastructure::ResponseView const& response, GC::Ptr<DOM::Document> container_document)
{
    return GC::Heap::the().allocate<IncrementalDocumentParser>(document, response, container_document);
}

IncrementalDocumentParser::IncrementalDocumentParser(GC::Ref<DOM::Document> document, Fetch::Infrastructure::ResponseView const& response, GC::Ptr<DOM::Document> container_document)
    : m_document(document)
    , m_container_document(container_document)
    , m_body(response.body())
    , m_url(response.url().value())
    , m_response_header_list(response.header_list())
    , m_mime_type(Fetch::Infrastructure::extract_mime_type(response.header_list()))
    , m_rust_parser(Parser::rust_html_incremental_document_parser_create(this))
{
}

void IncrementalDocumentParser::finalize()
{
    Base::finalize();
    Parser::rust_html_incremental_document_parser_destroy(m_rust_parser);
    m_rust_parser = nullptr;
}

void IncrementalDocumentParser::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_document);
    visitor.visit(m_container_document);
    visitor.visit(m_body);
    visitor.visit(m_parser);
}

void IncrementalDocumentParser::start()
{
    // https://html.spec.whatwg.org/multipage/document-lifecycle.html#read-html
    // The user agent may wait for more bytes of the resource to be available while determining the
    // encoding. Body::wait_for_sniff_bytes waits until its sniff-byte threshold is available, or
    // until the stream closes.
    //
    // FIXME: The spec allows starting the parse after 500 ms or 1024 bytes, whichever comes first.
    // We only honor the byte threshold.
    m_body->wait_for_sniff_bytes(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *this }), [](auto& parser, Fetch::Infrastructure::Body::SniffBytes sniff_bytes) {
        // A failed response initializes the parser too.
        if (!parser->m_parser)
            Parser::rust_html_incremental_document_parser_process_sniff_bytes(parser->m_rust_parser, sniff_bytes.bytes);
    }));
}

void IncrementalDocumentParser::set_allow_declarative_shadow_roots(HTMLParser::AllowDeclarativeShadowRoots allow_declarative_shadow_roots)
{
    m_allow_declarative_shadow_roots = allow_declarative_shadow_roots;
    if (m_parser)
        m_parser->set_allow_declarative_shadow_roots(allow_declarative_shadow_roots);
}

void IncrementalDocumentParser::create_html_parser()
{
    m_document->set_url(m_url);
    m_parser = HTMLParser::create_with_open_input_stream(m_document, EncodingConfidence::Tentative);
    m_parser->set_change_encoding_callback(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *this }), [](auto& self, StringView encoding) {
        return Parser::rust_html_incremental_document_parser_change_encoding(self->m_rust_parser, encoding.bytes());
    }));
    m_parser->set_parsing_complete_callback(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *this }), [](auto& self) {
        Parser::rust_html_incremental_document_parser_parsing_complete(self->m_rust_parser);
    }));
    m_parser->set_ready_for_more_input_callback(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *this }), [](auto& self) {
        Parser::rust_html_incremental_document_parser_feed_parser(self->m_rust_parser);
    }));
    m_parser->set_allow_declarative_shadow_roots(m_allow_declarative_shadow_roots);
}

Parser::RustFfiEncodingSniffingInput IncrementalDocumentParser::document_facts()
{
    m_document_facts = EncodingSniffingFacts { m_document, m_mime_type, m_container_document };
    return m_document_facts->for_input({});
}

void IncrementalDocumentParser::start_incremental_read()
{
    auto parser = GC::Ref { *this };
    m_body->incrementally_read(
        m_document->relevant_settings_object(),
        GC::create_function(GC::Heap::the(), GC::captures(parser), [](auto& parser, ByteBuffer bytes) {
            Parser::rust_html_incremental_document_parser_process_body_chunk(parser->m_rust_parser, bytes);
        }),
        GC::create_function(GC::Heap::the(), GC::captures(parser), [](auto& parser) {
            Parser::rust_html_incremental_document_parser_process_end_of_body(parser->m_rust_parser);
        }),
        GC::create_function(GC::Heap::the(), GC::captures(parser), [](auto& parser, Streams::StreamError) {
            ReadonlyBytes sniff_bytes;
            if (parser->m_body)
                sniff_bytes = parser->m_body->sniff_bytes_if_available()->bytes;
            Parser::rust_html_incremental_document_parser_process_body_error(parser->m_rust_parser, sniff_bytes);
        }),
        GC::Ref { m_document->relevant_settings_object() });
}

void IncrementalDocumentParser::queue_task_to_feed_parser()
{
    queue_global_task(Task::Source::Networking, m_document->relevant_settings_object(), GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *this }), [](auto& parser) {
        Parser::rust_html_incremental_document_parser_run_task_to_feed_parser(parser->m_rust_parser);
    }));
}

void IncrementalDocumentParser::register_deferred_start()
{
    if (m_document->has_deferred_parser_start())
        return;
    m_document->set_deferred_parser_start(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *this }), [](auto& parser) {
        Parser::rust_html_incremental_document_parser_run_deferred_start(parser->m_rust_parser);
    }));
}

void IncrementalDocumentParser::set_encoding(StringView encoding, EncodingConfidence confidence)
{
    m_document->set_encoding(Utf16String::from_ascii_without_validation(encoding.bytes()));
    m_parser->set_encoding_confidence({}, confidence);
}

void IncrementalDocumentParser::did_exhaust_body()
{
    m_body = nullptr;
    if (m_parser)
        m_parser->did_exhaust_streaming_body({});
}

void IncrementalDocumentParser::process_link_headers()
{
    if (auto response_header_list = move(m_response_header_list))
        HTMLLinkElement::process_link_headers(m_document, *response_header_list, m_url, HTMLLinkElement::LinkHeaderPhase::Media);
}

extern "C" {

// Called by Rust/src/incremental_document_parser.rs.
void web_html_incremental_document_parser_create_html_parser(IncrementalDocumentParser&);
void web_html_incremental_document_parser_document_encoding(IncrementalDocumentParser&, ReadonlyBytes*);
void web_html_incremental_document_parser_document_facts(IncrementalDocumentParser&, Parser::RustFfiEncodingSniffingInput*);
void web_html_incremental_document_parser_set_encoding(IncrementalDocumentParser&, u8 const*, size_t, bool);
void web_html_incremental_document_parser_start_incremental_read(IncrementalDocumentParser&);
bool web_html_incremental_document_parser_parser_is_active(IncrementalDocumentParser&);
bool web_html_incremental_document_parser_encoding_is_tentative(IncrementalDocumentParser&);
bool web_html_incremental_document_parser_ready_to_run_scripts(IncrementalDocumentParser&);
bool web_html_incremental_document_parser_parser_is_paused(IncrementalDocumentParser&);
bool web_html_incremental_document_parser_parser_is_stopped(IncrementalDocumentParser&);
bool web_html_incremental_document_parser_input_stream_is_closed(IncrementalDocumentParser&);
void web_html_incremental_document_parser_append_to_input_stream(IncrementalDocumentParser&, RustFfiHtmlUtf16View);
void web_html_incremental_document_parser_close_input_stream(IncrementalDocumentParser&);
void web_html_incremental_document_parser_run_parser(IncrementalDocumentParser&);
void web_html_incremental_document_parser_run_parser_until_completion(IncrementalDocumentParser&);
void web_html_incremental_document_parser_set_document_source(IncrementalDocumentParser&, RustFfiHtmlUtf16View);
void web_html_incremental_document_parser_queue_task_to_feed_parser(IncrementalDocumentParser&);
void web_html_incremental_document_parser_register_deferred_start(IncrementalDocumentParser&);
void web_html_incremental_document_parser_did_exhaust_body(IncrementalDocumentParser&);
void web_html_incremental_document_parser_process_link_headers(IncrementalDocumentParser&);

void web_html_incremental_document_parser_create_html_parser(IncrementalDocumentParser& parser)
{
    parser.create_html_parser();
}

void web_html_incremental_document_parser_document_encoding(IncrementalDocumentParser& parser, ReadonlyBytes* encoding)
{
    auto& document = parser.document();
    *encoding = document.has_encoding() ? TextCodec::get_standardized_encoding(document.encoding().value()).value().bytes() : ReadonlyBytes {};
}

void web_html_incremental_document_parser_document_facts(IncrementalDocumentParser& parser, Parser::RustFfiEncodingSniffingInput* facts)
{
    *facts = parser.document_facts();
}

void web_html_incremental_document_parser_set_encoding(IncrementalDocumentParser& parser, u8 const* encoding_name, size_t encoding_name_length, bool certain)
{
    parser.set_encoding({ encoding_name, encoding_name_length }, certain ? EncodingConfidence::Certain : EncodingConfidence::Tentative);
}

void web_html_incremental_document_parser_start_incremental_read(IncrementalDocumentParser& parser)
{
    parser.start_incremental_read();
}

bool web_html_incremental_document_parser_parser_is_active(IncrementalDocumentParser& parser)
{
    return parser.parser() && !parser.parser()->aborted();
}

bool web_html_incremental_document_parser_encoding_is_tentative(IncrementalDocumentParser& parser)
{
    return parser.parser()->encoding_confidence() == EncodingConfidence::Tentative;
}

bool web_html_incremental_document_parser_ready_to_run_scripts(IncrementalDocumentParser& parser)
{
    return parser.document().ready_to_run_scripts();
}

bool web_html_incremental_document_parser_parser_is_paused(IncrementalDocumentParser& parser)
{
    return parser.parser()->is_paused();
}

bool web_html_incremental_document_parser_parser_is_stopped(IncrementalDocumentParser& parser)
{
    return parser.parser()->stopped();
}

bool web_html_incremental_document_parser_input_stream_is_closed(IncrementalDocumentParser& parser)
{
    return parser.parser()->is_input_stream_closed();
}

void web_html_incremental_document_parser_append_to_input_stream(IncrementalDocumentParser& parser, RustFfiHtmlUtf16View input)
{
    parser.parser()->append_to_input_stream(utf16_view_from_ffi(input));
}

void web_html_incremental_document_parser_close_input_stream(IncrementalDocumentParser& parser)
{
    parser.parser()->close_input_stream();
}

void web_html_incremental_document_parser_run_parser(IncrementalDocumentParser& parser)
{
    parser.parser()->run();
}

void web_html_incremental_document_parser_run_parser_until_completion(IncrementalDocumentParser& parser)
{
    parser.parser()->run_until_completion();
}

void web_html_incremental_document_parser_set_document_source(IncrementalDocumentParser& parser, RustFfiHtmlUtf16View source)
{
    parser.document().set_source(Utf16String::from_utf16(utf16_view_from_ffi(source)));
}

void web_html_incremental_document_parser_queue_task_to_feed_parser(IncrementalDocumentParser& parser)
{
    parser.queue_task_to_feed_parser();
}

void web_html_incremental_document_parser_register_deferred_start(IncrementalDocumentParser& parser)
{
    parser.register_deferred_start();
}

void web_html_incremental_document_parser_did_exhaust_body(IncrementalDocumentParser& parser)
{
    parser.did_exhaust_body();
}

void web_html_incremental_document_parser_process_link_headers(IncrementalDocumentParser& parser)
{
    parser.process_link_headers();
}
}

}
