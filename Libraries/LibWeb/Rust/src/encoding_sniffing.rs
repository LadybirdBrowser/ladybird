/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The encoding sniffing algorithm, https://html.spec.whatwg.org/multipage/parsing.html#determining-the-character-encoding

#[cfg(not(test))]
use core::ffi::c_void;

#[cfg(not(test))]
use crate::dom::hooks;
#[cfg(not(test))]
use crate::dom::node::NodeCell;
#[cfg(not(test))]
use crate::dom::node_ref::NodeRef;
use crate::encoding_declaration_prescan::EncodingDeclarationPrescan;
use crate::encoding_declaration_prescan::EncodingDeclarationScanResult;
use crate::encoding_detection::detect_encoding;
use crate::encoding_detection::get_an_xml_encoding;
use crate::encoding_detection::prescan_for_utf16_xml_declaration;
use crate::encoding_detection::run_bom_sniff;
use crate::encoding_detection::standardized_encoding;
#[cfg(not(test))]
use crate::stage::MainThread;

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
    prescan_for_utf16_xml_declaration(input).map(SniffedEncoding::tentative)
}

/// The steps of the encoding sniffing algorithm after its prescan, for when the prescan finds no declaration.
pub fn sniff_encoding_after_prescan(input: &[u8], document: &DocumentFacts<'_>) -> SniffedEncoding {
    // AD-HOC: The prescan algorithm gets an XML encoding when it finds no declaration, so do that here.
    if let Some(encoding) = get_an_xml_encoding(input) {
        // INTEROP: After the prescan, a late meta declaration cannot override an XML declaration.
        return SniffedEncoding::certain(encoding);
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
        // INTEROP: After the prescan, a late declaration in the body doesn't override the encoding
        //          inherited from a same-origin parent.
        return SniffedEncoding::certain(parent_encoding);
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
    // INTEROP: As with an inherited encoding, a late declaration in the body cannot override
    //          the detected encoding once the prescan has finished.
    SniffedEncoding::certain(detected_encoding)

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

/// The facts of a document that C++ knows, as it lends them. An empty span stands for an absent value.
#[cfg(not(test))]
#[repr(C)]
struct FfiDocumentFacts<'a> {
    same_origin_container_document_encoding: ak::Span<'a, u8>,
    domain: ak::Span<'a, u8>,
    is_file_url: bool,
}

#[cfg(not(test))]
unsafe extern "C" {
    /// Calls `on_facts` once with `context` and the facts, which it lends for the call.
    fn web_html_encoding_sniffing_document_facts(
        document: &NodeCell,
        loading_container_document: Option<&NodeCell>,
        context: *mut c_void,
        on_facts: unsafe extern "C" fn(context: *mut c_void, facts: &FfiDocumentFacts<'_>),
    );
}

/// Runs `read` with what the encoding sniffing algorithm needs to know of `document`.
/// NB: A document that is being loaded by a navigation has no node navigable until it is activated, which can happen
///     after its parser starts. `loading_container_document` is the container document of the navigable that the
///     document is being loaded into in that case.
#[cfg(not(test))]
pub(crate) fn with_document_facts<R>(
    document: NodeRef,
    loading_container_document: Option<NodeRef>,
    read: impl Fn(&DocumentFacts<'_>) -> R,
) -> R {
    type OnFacts<'a> = &'a mut dyn FnMut(&DocumentFacts<'_>);

    unsafe extern "C" fn on_facts(context: *mut c_void, facts: &FfiDocumentFacts<'_>) {
        fn non_empty<'a>(span: &ak::Span<'a, u8>) -> Option<&'a [u8]> {
            Some(span.as_slice()).filter(|bytes| !bytes.is_empty())
        }

        // SAFETY: C++ passes the callback below.
        let callback = unsafe { &mut *context.cast::<OnFacts<'_>>() };
        callback(&DocumentFacts {
            same_origin_container_document_encoding: non_empty(&facts.same_origin_container_document_encoding),
            domain: non_empty(&facts.domain),
            is_file_url: facts.is_file_url,
        });
    }

    let mut result = None;
    let mut callback: OnFacts<'_> = &mut |facts| result = Some(read(facts));
    // SAFETY: The documents are live, as is the callback for the call.
    unsafe {
        web_html_encoding_sniffing_document_facts(
            document.cell(),
            loading_container_document.as_ref().map(NodeRef::cell),
            (&raw mut callback).cast(),
            on_facts,
        );
    }
    result.expect("C++ calls back with the facts")
}

/// The encoding sniffing algorithm, for the resource `input` that `document` is loaded from, see with_document_facts().
#[cfg(not(test))]
pub(crate) fn sniff_encoding_of_document(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    input: &[u8],
    transport_layer_charset: Option<&[u8]>,
    loading_container_document: Option<NodeRef>,
) -> SniffedEncoding {
    let scripting_enabled = !hooks::scripting_is_disabled(main_thread, document);
    with_document_facts(document, loading_container_document, |facts| {
        run_encoding_sniffing_algorithm(input, transport_layer_charset, scripting_enabled, facts)
    })
}
