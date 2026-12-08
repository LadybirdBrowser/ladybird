/*
 * Copyright (c) 2021, Max Wipfli <mail@maxwipfli.ch>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Optional.h>
#include <LibGC/Ptr.h>
#include <LibURL/URL.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/Parser/RustFFI.h>
#include <LibWebCommon/MimeSniff/MimeType.h>

namespace Web::HTML {

enum class EncodingConfidence : u8 {
    Tentative,
    Certain,
    Irrelevant,
};

struct EncodingSniffingResult {
    ByteString encoding;
    EncodingConfidence confidence;
};

Optional<StringView> extract_character_encoding_from_meta_element(StringView);
Optional<StringView> run_prescan_byte_stream_algorithm(ReadonlyBytes input);
Optional<StringView> run_bom_sniff(ReadonlyBytes input);
Optional<StringView> get_an_xml_encoding(ReadonlyBytes input);

// What the encoding sniffing algorithm needs to know of a document and its response, for the Rust code that runs it.
// NB: A document that is being loaded by a navigation has no node navigable until it is activated, which can happen
//     after its parser starts. Pass the container document of the navigable that the document is being loaded into as
//     loading_container_document in that case.
class EncodingSniffingFacts {
public:
    EncodingSniffingFacts(DOM::Document&, Optional<MimeSniff::MimeType> const&, GC::Ptr<DOM::Document> loading_container_document);

    // The facts, and the bytes to sniff, as the Rust code takes them. They point into this.
    Parser::RustFfiEncodingSniffingInput for_input(ReadonlyBytes) const;

private:
    bool m_scripting_enabled { false };
    bool m_is_file_url { false };
    ByteString m_transport_layer_charset;
    ByteString m_container_document_encoding;
    ByteString m_domain;
};

// NB: See EncodingSniffingFacts for loading_container_document.
EncodingSniffingResult run_encoding_sniffing_algorithm(DOM::Document&, ReadonlyBytes input,
    Optional<MimeSniff::MimeType> maybe_mime_type = {}, GC::Ptr<DOM::Document> loading_container_document = {});

}
