/*
 * Copyright (c) 2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2023, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The steps that fill a document that is being loaded,
//! https://html.spec.whatwg.org/multipage/document-lifecycle.html#loading-documents

use crate::dom::entry_node::EntryNode;
use encoding_rs::Encoding;

use super::bindings;
use super::document::set_ready_for_post_load_tasks;
use super::element_factory::create_element_in_html_namespace;
use super::node::NodeCell;
use super::node_core::DocumentLifecycleFlag;
use super::node_objects::create_text;
use super::node_ref::NodeRef;
use super::pre_insert::PreInsertValidity;
use super::pre_insert::pre_insert;
use super::remove::remove_all_children;
use crate::encoding_detection::get_an_xml_encoding;
use crate::encoding_detection::prescan_for_utf16_xml_declaration;
use crate::encoding_detection::run_bom_sniff;
use crate::encoding_detection::standardized_encoding;
use crate::encoding_sniffing::sniff_encoding_of_document;
use crate::html::document_activation::completely_finish_loading;
use crate::html::parser;
use crate::html::xml_parser::XmlScriptingSupport;
use crate::html::xml_parser::parse_document;
use crate::stage::MainThread;
use crate::stage::OnMainThread;

fn create_element(main_thread: &mut MainThread<'_>, document: NodeRef, local_name: &str) -> NodeRef {
    create_element_in_html_namespace(main_thread, document, &ak::Utf16FlyString::from_utf8(local_name))
}

fn append(main_thread: &mut MainThread<'_>, parent: NodeRef, child: NodeRef) {
    let validity = pre_insert(main_thread, child, parent, None, &[child]);
    assert!(validity == PreInsertValidity::Valid, "the parent takes the child");
}

/// https://html.spec.whatwg.org/multipage/document-lifecycle.html#populate-with-html/head/body
fn populate_with_html_head_and_body(main_thread: &mut MainThread<'_>, document: NodeRef) {
    // 1. Let html be the result of creating an element given document, "html", and the HTML namespace.
    let html = create_element(main_thread, document, "html");

    // 2. Let head be the result of creating an element given document, "head", and the HTML namespace.
    let head = create_element(main_thread, document, "head");

    // 3. Let body be the result of creating an element given document, "body", and the HTML namespace.
    let body = create_element(main_thread, document, "body");

    // 4. Append html to document.
    append(main_thread, document, html);

    // 5. Append head to html.
    append(main_thread, html, head);

    // 6. Append body to html.
    append(main_thread, html, body);
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_document_populate_with_html_head_and_body(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter();
    populate_with_html_head_and_body(&mut main_thread, document);
}

/// Replaces a document's content with a simple error message.
fn convert_to_xml_error_document(main_thread: &mut MainThread<'_>, document: NodeRef, error: &str) {
    let html_element = create_element(main_thread, document, "html");
    let body_element = create_element(main_thread, document, "body");
    append(main_thread, html_element, body_element);
    let text = create_text(main_thread, document, ak::Utf16String::from_utf8(error));
    append(main_thread, body_element, text);
    remove_all_children(main_thread, document, false);
    append(main_thread, document, html_element);

    finish_loading_xml_error_document(main_thread, document);
}

fn finish_loading_xml_error_document(main_thread: &mut MainThread<'_>, document: NodeRef) {
    let core = document.document_core();
    if core.is_ready_for_post_load_tasks() {
        return;
    }

    // NB: The XML parser stops parsing at an error the way it does at the end of its input, so the end steps it started
    //     may still be running. They completely finish loading the document, and doing it here too would fire a second
    //     load event at the document's container.
    if core.parser_end_state().get().is_some() {
        return;
    }

    if !core.has_lifecycle_flag(DocumentLifecycleFlag::IsCompletelyLoaded) {
        completely_finish_loading(main_thread, document);
    }

    set_ready_for_post_load_tasks(document, true);
}

/// https://www.rfc-editor.org/rfc/rfc7303#section-3.2
pub fn determine_xml_encoding(data: &[u8], content_encoding: Option<&[u8]>) -> &'static str {
    // NB: A BOM takes precedence over the transport charset, followed by the XML declaration.
    run_bom_sniff(data)
        .or_else(|| content_encoding.and_then(standardized_encoding))
        // INTEROP: Chromium and WebKit recognize a UTF-16 '<?x' prefix even without a byte order mark.
        .or_else(|| prescan_for_utf16_xml_declaration(data))
        .or_else(|| get_an_xml_encoding(data))
        // https://www.w3.org/TR/xml/#charencoding
        // [...] it is a fatal error [...] for an entity which begins with neither a Byte Order Mark nor an encoding
        // declaration to use an encoding other than UTF-8.
        .unwrap_or("UTF-8")
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_determine_xml_encoding(data: ak::Span<'_, u8>, out_encoding: &mut ak::Span<'static, u8>) {
    *out_encoding = ak::Span::new(determine_xml_encoding(data.as_slice(), None).as_bytes());
}

/// The characters of `data`, or none if it has bytes that its encoding does not allow.
pub fn decode_xml(data: &[u8], encoding: &str) -> Option<String> {
    let encoding = Encoding::for_label(encoding.as_bytes()).expect("the encoding is one of the Encoding Standard");
    // Well-formed XML documents contain only properly encoded characters
    let (source, _, had_errors) = encoding.decode(data);
    (!had_errors).then(|| source.into_owned())
}

/// Parses `data`, whose encoding the transport layer may give as `content_encoding`, into `document`, and returns
/// whether it is well-formed.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_build_xml_document(
    document: EntryNode<'_>,
    data: ak::Span<'_, u8>,
    content_encoding: ak::Span<'_, u8>,
    scripting_support: XmlScriptingSupport,
) -> bool {
    let (mut main_thread, document) = document.enter();
    let data = data.as_slice();
    // NB: No encoding has the empty string as a label.
    let encoding = determine_xml_encoding(data, Some(content_encoding.as_slice()));
    parser::set_document_encoding(document, encoding);
    let Some(source) = decode_xml(data, encoding) else {
        convert_to_xml_error_document(
            &mut main_thread,
            document,
            "XML Document contains improperly-encoded characters",
        );
        return false;
    };
    parse_document(&mut main_thread, document, source.as_bytes(), scripting_support, true).is_ok()
}

/// Fills a document that has no response body to parse, as populating it with html/head/body does.
pub fn populate(cx: impl OnMainThread, document: &NodeCell) {
    let (mut main_thread, document) = bindings::main_thread_and_node(cx, document);
    populate_with_html_head_and_body(&mut main_thread, document);
}

/// The encoding of `input`, the body of the response that `document` is loaded from.
/// https://html.spec.whatwg.org/multipage/parsing.html#determining-the-character-encoding
pub fn sniff_document_encoding(
    cx: impl OnMainThread,
    document: &NodeCell,
    input: &[u8],
    transport_layer_charset: Option<&str>,
    container_document: Option<&NodeCell>,
) -> &'static str {
    let (mut main_thread, document) = bindings::main_thread_and_node(cx, document);
    let container_document = container_document.map(|document| bindings::main_thread_and_node(cx, document).1);
    sniff_encoding_of_document(
        &mut main_thread,
        document,
        input,
        transport_layer_charset.map(str::as_bytes),
        container_document,
    )
    .encoding
}

pub fn set_document_encoding(cx: impl OnMainThread, document: &NodeCell, encoding: &str) {
    parser::set_document_encoding(bindings::main_thread_and_node(cx, document).1, encoding);
}

/// Parses `source` into `document` with XML scripting support enabled.
pub fn parse_xml_document(cx: impl OnMainThread, document: &NodeCell, source: &str) -> Result<(), String> {
    let (mut main_thread, document) = bindings::main_thread_and_node(cx, document);
    parse_document(
        &mut main_thread,
        document,
        source.as_bytes(),
        XmlScriptingSupport::Enabled,
        true,
    )
}

/// Replaces the content of `document` with a simple error message.
pub fn replace_with_xml_error_document(cx: impl OnMainThread, document: &NodeCell, error: &str) {
    let (mut main_thread, document) = bindings::main_thread_and_node(cx, document);
    convert_to_xml_error_document(&mut main_thread, document, error);
}
