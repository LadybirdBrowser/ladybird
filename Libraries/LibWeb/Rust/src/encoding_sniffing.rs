/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The encoding sniffing algorithm, https://html.spec.whatwg.org/multipage/parsing.html#determining-the-character-encoding

use crate::encoding_declaration_prescan::EncodingDeclarationPrescan;
use crate::encoding_declaration_prescan::EncodingDeclarationScanResult;
use crate::encoding_detection::detect_encoding;
use crate::encoding_detection::get_an_xml_encoding;
use crate::encoding_detection::prescan_for_utf16_xml_declaration;
use crate::encoding_detection::run_bom_sniff;
use crate::encoding_detection::standardized_encoding;
use crate::encoding_detection::write_encoding_name;

// https://html.spec.whatwg.org/multipage/parsing.html#concept-encoding-confidence
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EncodingConfidence {
    Tentative,
    Certain,
}

/// An encoding the sniffing algorithm returns, by its name in the Encoding Standard, with its confidence.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SniffedEncoding {
    pub encoding: &'static str,
    pub confidence: EncodingConfidence,
}

impl SniffedEncoding {
    fn tentative(encoding: &'static str) -> Self {
        Self {
            encoding,
            confidence: EncodingConfidence::Tentative,
        }
    }

    fn certain(encoding: &'static str) -> Self {
        Self {
            encoding,
            confidence: EncodingConfidence::Certain,
        }
    }
}

/// What the steps after the prescan need to know of the document whose bytes are sniffed.
pub struct DocumentFacts<'a> {
    /// The character encoding of the document's container document, if it has one and it is same origin with the
    /// document.
    pub same_origin_container_document_encoding: Option<&'a [u8]>,
    /// The serialization of the host of the document's URL, if that host is a domain.
    pub domain: Option<&'a [u8]>,
    /// Whether the document's URL is a file URL.
    pub is_file_url: bool,
}

/// The steps of the encoding sniffing algorithm before its prescan looks for a declaration: the BOM, the transport
/// layer, and the prescan's check for a UTF-16 XML declaration. `transport_layer_charset` is the charset parameter
/// of the MIME type of the resource, if it has one.
pub fn sniff_encoding_before_prescan(input: &[u8], transport_layer_charset: Option<&[u8]>) -> Option<SniffedEncoding> {
    // 1. If the result of BOM sniffing is an encoding, return that encoding with confidence certain.
    if let Some(encoding) = run_bom_sniff(input) {
        return Some(SniffedEncoding::certain(encoding));
    }

    // 2. FIXME: If the user has explicitly instructed the user agent to override the document's character encoding
    //    with a specific encoding, optionally return that encoding with the confidence certain.

    // 3. FIXME: The user agent may wait for more bytes of the resource to be available, either in this step or at any
    //    later step in this algorithm. For instance, a user agent might wait 500ms or 1024 bytes, whichever came first.
    //    In general preparsing the source to find the encoding improves performance, as it reduces the need to throw
    //    away the data structures used when parsing upon finding the encoding information. However, if the user agent
    //    delays too long to obtain data to determine the encoding, then the cost of the delay could outweigh any
    //    performance improvements from the preparse.

    // 4. If the transport layer specifies a character encoding, and it is supported, return that encoding with the
    //    confidence certain.
    // NB: This is what https://fetch.spec.whatwg.org/#legacy-extract-an-encoding gives for the MIME type.
    if let Some(encoding) = transport_layer_charset.and_then(standardized_encoding) {
        return Some(SniffedEncoding::certain(encoding));
    }

    // 5. Optionally, prescan the byte stream to determine its encoding, ...
    //    AD-HOC: Of the prescan algorithm, only its check for a UTF-16 XML declaration runs here. See
    //            EncodingDeclarationPrescan for the rest.
    prescan_for_utf16_xml_declaration(input)
        .and_then(|encoding| standardized_encoding(encoding.as_bytes()))
        .map(SniffedEncoding::tentative)
}

/// The steps of the encoding sniffing algorithm after its prescan, for when the prescan finds no declaration.
pub fn sniff_encoding_after_prescan(input: &[u8], document: &DocumentFacts<'_>) -> SniffedEncoding {
    // AD-HOC: The prescan algorithm gets an XML encoding when it finds no declaration, so do that here.
    if let Some(encoding) = get_an_xml_encoding(input) {
        return SniffedEncoding::tentative(encoding);
    }

    // 6. If the HTML parser for which this algorithm is being run is associated with a Document d whose container
    //    document is non-null, then:
    //    1. Let parentDocument be d's container document.
    //    2. If parentDocument's origin is same origin with d's origin and parentDocument's character encoding is not
    //       UTF-16BE/LE, then return parentDocument's character encoding, with the confidence tentative.
    if let Some(parent_encoding) = document
        .same_origin_container_document_encoding
        .and_then(standardized_encoding)
        && parent_encoding != "UTF-16BE"
        && parent_encoding != "UTF-16LE"
    {
        return SniffedEncoding::tentative(parent_encoding);
    }

    // 7. Otherwise, if the user agent has information on the likely encoding for this page, e.g. based on the encoding
    //    of the page when it was last visited, then return that encoding, with the confidence tentative.

    // 8. The user agent may attempt to autodetect the character encoding from applying frequency analysis or other
    //    algorithms to the data stream. Such algorithms may use information about the resource other than the
    //    resource's contents, including the address of the resource. If autodetection succeeds in determining a
    //    character encoding, and that encoding is a supported encoding, then return that encoding, with the confidence
    //    tentative. [UNIVCHARDET]
    // NB: chardetng uses the rightmost DNS label of the host to improve its detection for country-code TLDs (.jp, .ru,
    //     .cn, ...). It treats an absent TLD as ".com".
    let tld = document
        .domain
        .map(|domain| domain.rsplit(|&byte| byte == b'.').next().unwrap_or(domain))
        .filter(|tld| !tld.is_empty());
    let detected_encoding = detect_encoding(input, tld, document.is_file_url);
    SniffedEncoding::tentative(detected_encoding)

    // 9. Otherwise, return an implementation-defined or user-specified default character encoding, with the confidence
    //    tentative. In controlled environments or in environments where the encoding of documents can be prescribed
    //    (for example, for user agents intended for dedicated use in new networks), the comprehensive UTF-8 encoding is
    //    suggested.
    // NB: Autodetection always determines a supported encoding, so this step is never reached.
}

/// The encoding sniffing algorithm, for a resource whose bytes are all in `input`.
pub fn run_encoding_sniffing_algorithm(
    input: &[u8],
    transport_layer_charset: Option<&[u8]>,
    scripting_enabled: bool,
    document: &DocumentFacts<'_>,
) -> SniffedEncoding {
    if let Some(result) = sniff_encoding_before_prescan(input, transport_layer_charset) {
        return result;
    }

    // 5. Optionally, prescan the byte stream to determine its encoding, with the end condition being when the user
    //    agent decides that scanning further bytes would not be efficient. User agents are encouraged to only prescan
    //    the first 1024 bytes. User agents may decide that scanning any bytes is not efficient, in which case these
    //    substeps are entirely skipped.
    //    The aforementioned algorithm returns either a character encoding or failure. If it returns a character
    //    encoding, then return the same encoding, with confidence tentative.
    //    AD-HOC: Find the declaration by tokenizing the bytes as the HTML parser will, as proposed in
    //            https://github.com/whatwg/html/issues/6962, rather than with the prescan algorithm.
    if let EncodingDeclarationScanResult::Found(encoding) =
        EncodingDeclarationPrescan::new(scripting_enabled).scan(input, true)
    {
        return SniffedEncoding::tentative(encoding);
    }

    sniff_encoding_after_prescan(input, document)
}

/// A document's facts for the encoding sniffing algorithm, as C++ passes them. An empty span stands for an absent
/// value.
#[repr(C)]
pub struct RustFfiEncodingSniffingInput<'a> {
    pub input: ak::Span<'a, u8>,
    pub transport_layer_charset: ak::Span<'a, u8>,
    pub scripting_enabled: bool,
    pub same_origin_container_document_encoding: ak::Span<'a, u8>,
    pub domain: ak::Span<'a, u8>,
    pub is_file_url: bool,
}

fn non_empty(span: ak::Span<'_, u8>) -> Option<&[u8]> {
    Some(span.as_slice()).filter(|bytes| !bytes.is_empty())
}

/// Runs the encoding sniffing algorithm. Sets `*out_encoding_name` to a pointer into a static ASCII string naming the
/// encoding, and `*out_encoding_name_len` to its byte length, and returns whether the confidence is certain.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_run_encoding_sniffing_algorithm(
    input: &RustFfiEncodingSniffingInput<'_>,
    out_encoding_name: &mut *const u8,
    out_encoding_name_len: &mut usize,
) -> bool {
    let document = DocumentFacts {
        same_origin_container_document_encoding: non_empty(input.same_origin_container_document_encoding),
        domain: non_empty(input.domain),
        is_file_url: input.is_file_url,
    };
    let result = run_encoding_sniffing_algorithm(
        input.input.as_slice(),
        non_empty(input.transport_layer_charset),
        input.scripting_enabled,
        &document,
    );
    write_encoding_name(Some(result.encoding), out_encoding_name, out_encoding_name_len);
    result.confidence == EncodingConfidence::Certain
}

/// Runs the steps of the encoding sniffing algorithm before its prescan. Returns false if they return nothing, or else
/// sets `*out_encoding_name` and `*out_encoding_name_len` to the encoding they return, and `*out_certain` to whether
/// its confidence is certain.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_sniff_encoding_before_prescan(
    input: &RustFfiEncodingSniffingInput<'_>,
    out_encoding_name: &mut *const u8,
    out_encoding_name_len: &mut usize,
    out_certain: &mut bool,
) -> bool {
    let Some(result) = sniff_encoding_before_prescan(input.input.as_slice(), non_empty(input.transport_layer_charset))
    else {
        return false;
    };
    *out_certain = result.confidence == EncodingConfidence::Certain;
    write_encoding_name(Some(result.encoding), out_encoding_name, out_encoding_name_len)
}

/// Runs the steps of the encoding sniffing algorithm after its prescan, and sets `*out_encoding_name` and
/// `*out_encoding_name_len` to the encoding they return, whose confidence is tentative.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_sniff_encoding_after_prescan(
    input: &RustFfiEncodingSniffingInput<'_>,
    out_encoding_name: &mut *const u8,
    out_encoding_name_len: &mut usize,
) {
    let document = DocumentFacts {
        same_origin_container_document_encoding: non_empty(input.same_origin_container_document_encoding),
        domain: non_empty(input.domain),
        is_file_url: input.is_file_url,
    };
    let result = sniff_encoding_after_prescan(input.input.as_slice(), &document);
    write_encoding_name(Some(result.encoding), out_encoding_name, out_encoding_name_len);
}
