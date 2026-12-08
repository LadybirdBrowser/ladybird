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

EncodingDeclarationPrescan::EncodingDeclarationPrescan(bool scripting_enabled)
    : m_prescan(Parser::rust_html_encoding_declaration_prescan_create(scripting_enabled))
{
}

EncodingDeclarationPrescan::~EncodingDeclarationPrescan()
{
    Parser::rust_html_encoding_declaration_prescan_destroy(m_prescan);
}

EncodingDeclarationPrescan::Result EncodingDeclarationPrescan::scan(ReadonlyBytes bytes, bool input_complete)
{
    u8 const* encoding_name = nullptr;
    size_t encoding_name_length = 0;
    switch (Parser::rust_html_encoding_declaration_prescan_scan(m_prescan, bytes, input_complete, &encoding_name, &encoding_name_length)) {
    case Parser::RustFfiEncodingDeclarationScanResult::NeedMoreInput:
        return Result::NeedMoreInput;
    case Parser::RustFfiEncodingDeclarationScanResult::Found:
        m_encoding = StringView { encoding_name, encoding_name_length };
        return Result::Found;
    case Parser::RustFfiEncodingDeclarationScanResult::NotFound:
        return Result::NotFound;
    }
    VERIFY_NOT_REACHED();
}

// The facts of the document that the encoding sniffing algorithm needs, for the Rust code that runs it.
class EncodingSniffingInput {
public:
    EncodingSniffingInput(ReadonlyBytes input, Optional<MimeSniff::MimeType> const& maybe_mime_type, DOM::Document* document, GC::Ptr<DOM::Document> loading_container_document)
    {
        m_input.input = input;
        if (maybe_mime_type.has_value()) {
            if (auto charset = maybe_mime_type->parameters().get("charset"sv); charset.has_value()) {
                m_charset = charset->to_byte_string();
                m_input.transport_layer_charset = m_charset.bytes();
            }
        }
        if (!document)
            return;
        m_input.scripting_enabled = document->is_scripting_enabled();
        auto container_document = loading_container_document ? loading_container_document : document->container_document();
        if (container_document && container_document->origin().is_same_origin(document->origin())) {
            m_container_document_encoding = container_document->character_set().to_byte_string();
            m_input.same_origin_container_document_encoding = m_container_document_encoding.bytes();
        }
        if (auto const& host = document->url().host(); host.has_value() && host->is_domain()) {
            m_domain = host->serialize().to_byte_string();
            m_input.domain = m_domain.bytes();
        }
        m_input.is_file_url = document->url().scheme() == "file"sv;
    }

    Parser::RustFfiEncodingSniffingInput const* operator->() const { return &m_input; }
    Parser::RustFfiEncodingSniffingInput const& operator*() const { return m_input; }

private:
    Parser::RustFfiEncodingSniffingInput m_input {};
    ByteString m_charset;
    ByteString m_container_document_encoding;
    ByteString m_domain;
};

Optional<EncodingSniffingResult> sniff_encoding_before_prescan(ReadonlyBytes input, Optional<MimeSniff::MimeType> const& maybe_mime_type)
{
    EncodingSniffingInput sniffing_input { input, maybe_mime_type, nullptr, nullptr };
    u8 const* encoding_name = nullptr;
    size_t encoding_name_length = 0;
    bool certain = false;
    if (!Parser::rust_html_sniff_encoding_before_prescan(&*sniffing_input, &encoding_name, &encoding_name_length, &certain))
        return {};
    return EncodingSniffingResult { StringView { encoding_name, encoding_name_length }, certain ? EncodingConfidence::Certain : EncodingConfidence::Tentative };
}

EncodingSniffingResult run_encoding_sniffing_algorithm(DOM::Document& document, ReadonlyBytes input, Optional<MimeSniff::MimeType> maybe_mime_type, GC::Ptr<DOM::Document> loading_container_document)
{
    EncodingSniffingInput sniffing_input { input, maybe_mime_type, &document, loading_container_document };
    u8 const* encoding_name = nullptr;
    size_t encoding_name_length = 0;
    bool certain = Parser::rust_html_run_encoding_sniffing_algorithm(&*sniffing_input, &encoding_name, &encoding_name_length);
    return { StringView { encoding_name, encoding_name_length }, certain ? EncodingConfidence::Certain : EncodingConfidence::Tentative };
}

EncodingSniffingResult sniff_encoding_after_prescan(DOM::Document& document, ReadonlyBytes input, GC::Ptr<DOM::Document> loading_container_document)
{
    EncodingSniffingInput sniffing_input { input, {}, &document, loading_container_document };
    u8 const* encoding_name = nullptr;
    size_t encoding_name_length = 0;
    Parser::rust_html_sniff_encoding_after_prescan(&*sniffing_input, &encoding_name, &encoding_name_length);
    return { StringView { encoding_name, encoding_name_length }, EncodingConfidence::Tentative };
}

}
