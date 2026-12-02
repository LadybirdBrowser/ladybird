/*
 * Copyright (c) 2021, Max Wipfli <mail@maxwipfli.ch>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/StringView.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/MIME.h>
#include <LibTextCodec/Decoder.h>
#include <LibURL/URL.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/Parser/HTMLEncodingDetection.h>
#include <LibWeb/HTML/Parser/RustFFI.h>
#include <LibWeb/HTML/Parser/RustUtf16View.h>
#include <LibWeb/HTMLTokenizerRustFFI.h>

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

ByteString extract_tld_hint(URL::URL const& url)
{
    // Extract the rightmost DNS label from the URL's host as a TLD hint for chardetng.
    // chardetng uses this to improve detection accuracy for country-code TLDs (.jp, .ru, .cn, …).
    // Skip IP addresses — only domain names have meaningful TLDs.
    auto const& maybe_host = url.host();
    if (!maybe_host.has_value() || !maybe_host->is_domain())
        return {};
    auto host_string = maybe_host->serialize();
    StringView host_view = host_string;
    auto last_dot = host_view.find_last('.');
    StringView tld_label = last_dot.has_value()
        ? host_view.substring_view(*last_dot + 1)
        : host_view;
    return tld_label.is_empty() ? ByteString {} : ByteString { tld_label };
}

EncodingDeclarationPrescan::EncodingDeclarationPrescan(bool scripting_enabled)
    : m_scanner(rust_html_meta_charset_scanner_create(scripting_enabled))
{
}

EncodingDeclarationPrescan::~EncodingDeclarationPrescan()
{
    rust_html_meta_charset_scanner_destroy(m_scanner);
}

EncodingDeclarationPrescan::Result EncodingDeclarationPrescan::scan(ReadonlyBytes bytes, bool input_complete)
{
    auto result = rust_html_meta_charset_scanner_scan(m_scanner, bytes, input_complete, &m_encoding,
        [](void* context, RustFfiHtmlUtf16View value, bool is_content) {
            auto& encoding = *static_cast<Optional<StringView>*>(context);
            // NB: The scanner reads bytes that haven't been decoded yet, so the value is a byte per code unit unless
            //     a character reference put something else in it. An encoding label with such a code unit in it names
            //     no encoding, but a content attribute may still have a charset next to one.
            auto value_view = utf16_view_from_ffi(value);
            if (is_content) {
                auto value_bytes = MUST(value_view.to_byte_string());
                encoding = extract_character_encoding_from_meta_element(value_bytes);
            } else if (value_view.has_latin1_storage()) {
                encoding = TextCodec::get_standardized_encoding(StringView { value_view.latin1_span() });
            } else {
                encoding = {};
            }
            return encoding.has_value();
        });

    switch (result) {
    case RustFfiMetaCharsetScanResult::NeedMoreInput:
        return Result::NeedMoreInput;
    case RustFfiMetaCharsetScanResult::Found:
        // https://html.spec.whatwg.org/multipage/parsing.html#prescan-a-byte-stream-to-determine-its-encoding
        // If charset is UTF-16BE/LE, then set charset to UTF-8.
        // If charset is x-user-defined, then set charset to windows-1252.
        if (m_encoding->is_one_of("UTF-16BE"sv, "UTF-16LE"sv))
            m_encoding = "UTF-8"sv;
        else if (*m_encoding == "x-user-defined"sv)
            m_encoding = "windows-1252"sv;
        return Result::Found;
    case RustFfiMetaCharsetScanResult::NotFound:
        return Result::NotFound;
    }
    VERIFY_NOT_REACHED();
}

Optional<EncodingSniffingResult> sniff_encoding_before_prescan(ReadonlyBytes input, Optional<MimeSniff::MimeType> const& maybe_mime_type)
{
    // 1. If the result of BOM sniffing is an encoding, return that encoding with confidence certain.
    auto bom = run_bom_sniff(input);
    if (bom.has_value())
        return EncodingSniffingResult { *bom, EncodingConfidence::Certain };
    // 2. FIXME: If the user has explicitly instructed the user agent to override the document's character encoding with a specific encoding,
    //    optionally return that encoding with the confidence certain.

    // 3. FIXME: The user agent may wait for more bytes of the resource to be available, either in this step or at any later step in this algorithm.
    //    For instance, a user agent might wait 500ms or 1024 bytes, whichever came first. In general preparsing the source to find the encoding improves performance,
    //    as it reduces the need to throw away the data structures used when parsing upon finding the encoding information. However, if the user agent delays too long
    //    to obtain data to determine the encoding, then the cost of the delay could outweigh any performance improvements from the preparse.

    // 4. If the transport layer specifies a character encoding, and it is supported, return that encoding with the confidence certain.
    if (maybe_mime_type.has_value()) {
        // FIXME: This is awkward because lecacy_extract_an_encoding can not fail
        auto maybe_transport_encoding = Fetch::Infrastructure::legacy_extract_an_encoding(maybe_mime_type, "invalid"sv);
        if (maybe_transport_encoding != "invalid"sv)
            return EncodingSniffingResult { maybe_transport_encoding, EncodingConfidence::Certain };
    }

    // 5. Optionally, prescan the byte stream to determine its encoding, ...
    //    AD-HOC: Of the prescan algorithm, only its check for a UTF-16 XML declaration runs here. See
    //            EncodingDeclarationPrescan for the rest.
    auto utf16_xml_declaration_encoding = encoding_name_from_rust([&](auto name, auto length) {
        return Parser::rust_html_prescan_for_utf16_xml_declaration(input, name, length);
    });
    if (utf16_xml_declaration_encoding.has_value())
        return EncodingSniffingResult { *utf16_xml_declaration_encoding, EncodingConfidence::Tentative };

    return {};
}

// https://html.spec.whatwg.org/multipage/parsing.html#determining-the-character-encoding
EncodingSniffingResult run_encoding_sniffing_algorithm(DOM::Document& document, ReadonlyBytes input, Optional<MimeSniff::MimeType> maybe_mime_type, GC::Ptr<DOM::Document> loading_container_document)
{
    if (auto result = sniff_encoding_before_prescan(input, maybe_mime_type); result.has_value())
        return result.release_value();

    // 5. Optionally, prescan the byte stream to determine its encoding, with the end condition being when the user agent decides that scanning further bytes would not
    //    be efficient. User agents are encouraged to only prescan the first 1024 bytes. User agents may decide that scanning any bytes is not efficient, in which case
    //    these substeps are entirely skipped.
    //    The aforementioned algorithm returns either a character encoding or failure. If it returns a character encoding, then return the same encoding, with confidence tentative.
    //    AD-HOC: Find the declaration by tokenizing the bytes as the HTML parser will, as proposed in
    //            https://github.com/whatwg/html/issues/6962, rather than with the prescan algorithm.
    EncodingDeclarationPrescan prescan { document.is_scripting_enabled() };
    if (prescan.scan(input, true) == EncodingDeclarationPrescan::Result::Found)
        return { ByteString { prescan.encoding() }, EncodingConfidence::Tentative };

    return sniff_encoding_after_prescan(document, input, loading_container_document);
}

EncodingSniffingResult sniff_encoding_after_prescan(DOM::Document& document, ReadonlyBytes input, GC::Ptr<DOM::Document> loading_container_document)
{
    // AD-HOC: The prescan algorithm gets an XML encoding when it finds no declaration, so do that here.
    if (auto xml_encoding = get_an_xml_encoding(input); xml_encoding.has_value())
        return { *xml_encoding, EncodingConfidence::Tentative };

    // 6. If the HTML parser for which this algorithm is being run is associated with a Document d whose container document is non-null, then:
    auto parent_document = loading_container_document ? loading_container_document : document.container_document();
    if (parent_document) {
        // 1. Let parentDocument be d's container document.
        // 2. If parentDocument's origin is same origin with d's origin and parentDocument's character encoding is not UTF-16BE/LE, then return parentDocument's character
        //    encoding, with the confidence tentative.
        if (parent_document->origin().is_same_origin(document.origin())) {
            auto parent_encoding = parent_document->character_set().to_byte_string();
            if (!parent_encoding.is_one_of_ignoring_ascii_case("UTF-16BE"sv, "UTF-16LE"sv))
                return { move(parent_encoding), EncodingConfidence::Tentative };
        }
    }

    // 7. Otherwise, if the user agent has information on the likely encoding for this page, e.g. based on the encoding of the page when it was last visited, then return
    //    that encoding, with the confidence tentative.

    // 8. The user agent may attempt to autodetect the character encoding from applying frequency analysis
    //    or other algorithms to the data stream. Such algorithms may use information about the resource
    //    other than the resource's contents, including the address of the resource.
    //    If autodetection succeeds in determining a character encoding, and that encoding is a supported encoding,
    //    then return that encoding, with the confidence tentative. [UNIVCHARDET]

    auto tld_hint = extract_tld_hint(document.url());

    u8 const* encoding_name_ptr = nullptr;
    size_t encoding_name_len = 0;

    bool allow_utf8_detection = document.url().scheme() == "file"sv;

    Parser::rust_detect_encoding(input, tld_hint.bytes(), allow_utf8_detection, &encoding_name_ptr, &encoding_name_len);
    auto detected = StringView { reinterpret_cast<char const*>(encoding_name_ptr), encoding_name_len };
    auto standardized = TextCodec::get_standardized_encoding(detected);
    if (standardized.has_value())
        return { ByteString { standardized.value() }, EncodingConfidence::Tentative };

    // 9. Otherwise, return an implementation-defined or user-specified default character encoding, with the confidence tentative.
    //    In controlled environments or in environments where the encoding of documents can be prescribed (for example, for user agents intended for dedicated use in new
    //    networks), the comprehensive UTF-8 encoding is suggested.
    return { "UTF-8", EncodingConfidence::Tentative };
}

}
