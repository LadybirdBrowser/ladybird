/*
 * Copyright (c) 2021, Max Wipfli <mail@maxwipfli.ch>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/StringView.h>
#include <LibURL/URL.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/Parser/HTMLEncodingDetection.h>
#include <LibWeb/HTML/Parser/RustFFI.h>

namespace Web::HTML {

Optional<StringView> run_prescan_byte_stream_algorithm(ReadonlyBytes input)
{
    u8 const* encoding_name = nullptr;
    size_t encoding_name_length = 0;
    if (!Parser::rust_html_run_prescan_byte_stream_algorithm(input, &encoding_name, &encoding_name_length))
        return {};
    return StringView { encoding_name, encoding_name_length };
}

// What the encoding sniffing algorithm needs to know of a document. An empty span stands for an absent value.
struct FfiDocumentFacts {
    ReadonlyBytes same_origin_container_document_encoding;
    ReadonlyBytes domain;
    bool is_file_url { false };
};

extern "C" {
// Called by Rust/src/encoding_sniffing.rs.
void web_html_encoding_sniffing_document_facts(DOM::Document&, DOM::Document* loading_container_document, void* context, void (*on_facts)(void* context, FfiDocumentFacts const&));
}

void web_html_encoding_sniffing_document_facts(DOM::Document& document, DOM::Document* loading_container_document, void* context, void (*on_facts)(void* context, FfiDocumentFacts const&))
{
    ByteString container_document_encoding;
    GC::Ptr<DOM::Document> container_document = loading_container_document ? loading_container_document : document.container_document();
    if (container_document && container_document->origin().is_same_origin(document.origin()))
        container_document_encoding = container_document->encoding_or_default().to_byte_string();

    ByteString domain;
    if (auto const& host = document.url().host(); host.has_value() && host->is_domain())
        domain = host->serialize().to_byte_string();

    on_facts(context, { container_document_encoding.bytes(), domain.bytes(), document.url().scheme() == "file"sv });
}

}
