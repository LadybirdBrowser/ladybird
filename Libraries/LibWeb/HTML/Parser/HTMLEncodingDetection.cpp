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

template<typename Callback>
static Optional<StringView> encoding_name_from_rust(Callback callback)
{
    u8 const* encoding_name = nullptr;
    size_t encoding_name_length = 0;
    if (!callback(&encoding_name, &encoding_name_length))
        return {};
    return StringView { encoding_name, encoding_name_length };
}

Optional<StringView> extract_character_encoding_from_meta_element(StringView string)
{
    return encoding_name_from_rust([&](auto name, auto length) {
        return Parser::rust_html_extract_character_encoding_from_meta_element(string.bytes(), name, length);
    });
}

Optional<StringView> run_prescan_byte_stream_algorithm(ReadonlyBytes input)
{
    return encoding_name_from_rust([&](auto name, auto length) {
        return Parser::rust_html_run_prescan_byte_stream_algorithm(input, name, length);
    });
}

Optional<StringView> run_bom_sniff(ReadonlyBytes input)
{
    return encoding_name_from_rust([&](auto name, auto length) {
        return Parser::rust_html_run_bom_sniff(input, name, length);
    });
}

Optional<StringView> get_an_xml_encoding(ReadonlyBytes input)
{
    return encoding_name_from_rust([&](auto name, auto length) {
        return Parser::rust_html_get_an_xml_encoding(input, name, length);
    });
}

EncodingSniffingFacts::EncodingSniffingFacts(DOM::Document& document, Optional<MimeSniff::MimeType> const& maybe_mime_type, GC::Ptr<DOM::Document> loading_container_document)
    : m_scripting_enabled(document.is_scripting_enabled())
    , m_is_file_url(document.url().scheme() == "file"sv)
{
    if (maybe_mime_type.has_value()) {
        if (auto charset = maybe_mime_type->parameters().get("charset"sv); charset.has_value())
            m_transport_layer_charset = charset->to_byte_string();
    }
    auto container_document = loading_container_document ? loading_container_document : document.container_document();
    if (container_document && container_document->origin().is_same_origin(document.origin()))
        m_container_document_encoding = container_document->character_set().to_byte_string();
    if (auto const& host = document.url().host(); host.has_value() && host->is_domain())
        m_domain = host->serialize().to_byte_string();
}

Parser::RustFfiEncodingSniffingInput EncodingSniffingFacts::for_input(ReadonlyBytes input) const
{
    return {
        .input = input,
        .transport_layer_charset = m_transport_layer_charset.bytes(),
        .scripting_enabled = m_scripting_enabled,
        .same_origin_container_document_encoding = m_container_document_encoding.bytes(),
        .domain = m_domain.bytes(),
        .is_file_url = m_is_file_url,
    };
}

// https://html.spec.whatwg.org/multipage/parsing.html#determining-the-character-encoding
EncodingSniffingResult run_encoding_sniffing_algorithm(DOM::Document& document, ReadonlyBytes input, Optional<MimeSniff::MimeType> maybe_mime_type, GC::Ptr<DOM::Document> loading_container_document)
{
    EncodingSniffingFacts facts { document, maybe_mime_type, loading_container_document };
    auto sniffing_input = facts.for_input(input);
    u8 const* encoding_name = nullptr;
    size_t encoding_name_length = 0;
    bool certain = Parser::rust_html_run_encoding_sniffing_algorithm(&sniffing_input, &encoding_name, &encoding_name_length);
    return { StringView { encoding_name, encoding_name_length }, certain ? EncodingConfidence::Certain : EncodingConfidence::Tentative };
}

}
