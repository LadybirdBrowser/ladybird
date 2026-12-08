/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <LibGC/Cell.h>
#include <LibHTTP/Forward.h>
#include <LibURL/URL.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/Parser/HTMLEncodingDetection.h>
#include <LibWeb/HTML/Parser/HTMLParser.h>
#include <LibWebCommon/MimeSniff/MimeType.h>

namespace Web::HTML::Parser {

struct IncrementalDocumentParser;

}

namespace Web::HTML {

// Parses a document from the body of its response as the body arrives. The Rust code that this owns does the work,
// and reaches the document, the body and the HTML parser through this.
class WEB_API IncrementalDocumentParser final : public GC::Cell {
    GC_CELL(IncrementalDocumentParser, GC::Cell);
    GC_DECLARE_ALLOCATOR(IncrementalDocumentParser);

public:
    static GC::Ref<IncrementalDocumentParser> create(GC::Ref<DOM::Document>, Fetch::Infrastructure::ResponseView const&, GC::Ptr<DOM::Document> container_document);

    void start();
    void set_allow_declarative_shadow_roots(HTMLParser::AllowDeclarativeShadowRoots);

    // For the Rust code.
    void create_html_parser();
    DOM::Document& document() { return m_document; }
    GC::Ptr<HTMLParser> parser() { return m_parser; }
    Parser::RustFfiEncodingSniffingInput document_facts();
    void set_encoding(StringView, EncodingConfidence);
    void start_incremental_read();
    void queue_task_to_feed_parser();
    void register_deferred_start();
    void did_exhaust_body();
    void process_link_headers();

private:
    IncrementalDocumentParser(GC::Ref<DOM::Document>, Fetch::Infrastructure::ResponseView const&, GC::Ptr<DOM::Document> container_document);

    virtual void visit_edges(Cell::Visitor&) override;
    virtual void finalize() override;

    GC::Ref<DOM::Document> m_document;
    GC::Ptr<DOM::Document> m_container_document;
    GC::Ptr<Fetch::Infrastructure::Body> m_body;
    URL::URL m_url;
    RefPtr<HTTP::HeaderList> m_response_header_list;
    HTMLParser::AllowDeclarativeShadowRoots m_allow_declarative_shadow_roots { HTMLParser::AllowDeclarativeShadowRoots::Yes };
    GC::Ptr<HTMLParser> m_parser;

    Optional<MimeSniff::MimeType> m_mime_type;
    // What document_facts() lends the Rust code.
    Optional<EncodingSniffingFacts> m_document_facts;

    Parser::IncrementalDocumentParser* m_rust_parser { nullptr };
};

}
