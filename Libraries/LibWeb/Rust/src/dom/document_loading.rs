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

use super::attributes::set_an_attribute_value;
use super::bindings;
use super::document::set_ready_for_post_load_tasks;
use super::element_factory::create_element_in_html_namespace;
use super::inline_style::set_inline_style_without_an_attribute;
use super::node::NodeCell;
use super::node_core::DocumentLifecycleFlag;
use super::node_objects::create_text;
use super::node_ref::NodeRef;
use super::pre_insert::PreInsertValidity;
use super::pre_insert::pre_insert;
use super::remove::remove_all_children;
use super::strings::BorrowedString;
use crate::encoding_detection::get_an_xml_encoding;
use crate::encoding_detection::prescan_for_utf16_xml_declaration;
use crate::encoding_detection::run_bom_sniff;
use crate::encoding_detection::standardized_encoding;
use crate::encoding_sniffing::sniff_encoding_of_document;
use crate::html::body::body_element;
use crate::html::document_activation::completely_finish_loading;
use crate::html::parser;
pub use crate::html::xml_parser::XmlScriptingSupport;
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
/// Returns the html, head and body elements.
fn populate_with_html_head_and_body(main_thread: &mut MainThread<'_>, document: NodeRef) -> [NodeRef; 3] {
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
    [html, head, body]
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

/// The characters of `data`, or none if it has bytes that its encoding does not allow.
pub fn decode_xml(data: &[u8], encoding: &str) -> Option<String> {
    let encoding = Encoding::for_label(encoding.as_bytes()).expect("the encoding is one of the Encoding Standard");
    // Well-formed XML documents contain only properly encoded characters
    let (source, _, had_errors) = encoding.decode(data);
    (!had_errors).then(|| source.into_owned())
}

/// Parses `data`, whose encoding the transport layer may give as `content_encoding`, into `document`, and returns
/// whether it is well-formed.
pub fn build_xml_document(
    cx: impl OnMainThread,
    document: &NodeCell,
    data: &[u8],
    content_encoding: Option<&str>,
    preserve_comments: bool,
) -> bool {
    let (mut main_thread, document) = bindings::main_thread_and_node(cx, document);
    decode_and_parse_xml(&mut main_thread, document, data, content_encoding, preserve_comments)
}

/// Parses `data`, the file of an SVG image, into `document`, and returns whether it is well-formed.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_parse_svg_image(document: EntryNode<'_>, data: ak::Span<'_, u8>) -> bool {
    let (mut main_thread, document) = document.enter();
    decode_and_parse_xml(&mut main_thread, document, data.as_slice(), None, false)
}

fn decode_and_parse_xml(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    data: &[u8],
    content_encoding: Option<&str>,
    preserve_comments: bool,
) -> bool {
    let encoding = determine_xml_encoding(data, content_encoding.map(str::as_bytes));
    parser::set_document_encoding(document, encoding);
    let Some(source) = decode_xml(data, encoding) else {
        return false;
    };
    parse_document(
        main_thread,
        document,
        source.as_bytes(),
        XmlScriptingSupport::Disabled,
        preserve_comments,
    )
    .is_ok()
}

/// Fills a document that has no response body to parse, as populating it with html/head/body does.
pub fn populate(cx: impl OnMainThread, document: &NodeCell) {
    let (mut main_thread, document) = bindings::main_thread_and_node(cx, document);
    populate_with_html_head_and_body(&mut main_thread, document);
}

/// The media that a media document presents.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MediaDocumentKind {
    Image,
    Audio,
    Video,
}

/// Runs steps 3 to 6 of https://html.spec.whatwg.org/multipage/document-lifecycle.html#navigate-media, for media whose
/// address is `url`, and returns the element host element.
pub fn populate_media_document(
    cx: impl OnMainThread,
    document: &NodeCell,
    kind: MediaDocumentKind,
    url: &str,
) -> NodeRef {
    let (mut main_thread, document) = bindings::main_thread_and_node(cx, document);
    let main_thread = &mut main_thread;

    // 3. Populate with html/head/body given document.
    let [html, head, body] = populate_with_html_head_and_body(main_thread, document);

    // 4. Append an element host element for the media, as described below, to the body element.
    // 5. Set the appropriate attribute of the element host element, as described below, to the address of the image,
    //    video, or audio resource.
    // 6. User agents may add content to the head element of document, or attributes to host element, e.g., to link
    //    to a style sheet, to provide a script, to give the document a title, or to make the media autoplay.

    // The element host element to create for the media is the element given in the table below in the second cell of
    // the row whose first cell describes the media. The appropriate attribute to set is the one given by the third cell
    // in that same row.
    // Type of media | Element for the media | Appropriate attribute
    // -------------------------------------------------------------
    // Image         | img                   | src
    // Video         | video                 | src
    // Audio         | audio                 | src
    let (local_name, body_style, host_style) = match kind {
        // Auto margins center an image that fits and keep overflow reachable from the top-left corner.
        MediaDocumentKind::Image => (
            "img",
            Some("display: flex; min-height: 100vh; margin: 0;"),
            "flex: none; max-width: 100vw; max-height: 100vh; margin: auto; background-color: hsl(0, 0%, 90%);",
        ),
        // NB: An audio element has no natural height, so insets would stretch it to the height of the viewport.
        MediaDocumentKind::Audio => (
            "audio",
            Some("display: flex; min-height: 100vh; margin: 0;"),
            "flex: none; max-width: 100vw; margin: auto;",
        ),
        MediaDocumentKind::Video => (
            "video",
            None,
            "position: absolute; inset: 0; max-width: 100vw; max-height: 100vh; margin: auto;",
        ),
    };
    let host = create_element(main_thread, document, local_name);

    // NB: The Content-Security-Policy of the response applies to document, but must not block the user agent's own
    //     styles. So set these declarations directly, not through a style element or attribute.
    set_inline_style_without_an_attribute(main_thread, html, "background-color: #222;");
    if let Some(body_style) = body_style {
        set_inline_style_without_an_attribute(main_thread, body, body_style);
    }
    set_inline_style_without_an_attribute(main_thread, host, host_style);

    let mut set_attribute = |name, value: &str| {
        let value = ak::Utf16String::from_utf8(value);
        set_an_attribute_value(main_thread, host, BorrowedString::constant(name), value, None, None);
    };
    set_attribute("src", url);
    if kind != MediaDocumentKind::Image {
        set_attribute("autoplay", "");
        set_attribute("controls", "");
    }
    append(main_thread, body, host);

    let title = create_element(main_thread, document, "title");
    append(main_thread, head, title);
    let file_name = url.split('/').rfind(|part| !part.is_empty()).unwrap_or(url);
    let text = create_text(main_thread, document, ak::Utf16String::from_utf8(file_name));
    append(main_thread, title, text);
    host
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

/// Wraps the long lines of `document`, a text document whose pre element was just parsed, so that a line of text never
/// runs off the side of the page.
pub fn wrap_lines_of_text_document(cx: impl OnMainThread, document: &NodeCell) {
    let (mut main_thread, document) = bindings::main_thread_and_node(cx, document);
    if let Some(pre) = body_element(document).and_then(|body| body.children().find(|child| child.is_element())) {
        let style = "word-wrap: break-word; white-space: pre-wrap;";
        set_inline_style_without_an_attribute(&mut main_thread, pre, style);
    }
}

/// Parses `data`, whose character encoding is known to be `encoding`, into `document` with an HTML parser.
pub fn parse_html_document(cx: impl OnMainThread, document: &NodeCell, data: &[u8], encoding: &str) {
    let (mut main_thread, document) = bindings::main_thread_and_node(cx, document);
    parser::set_document_encoding(document, encoding);
    let parser = parser::create_parser_with_uncertain_encoding(&mut main_thread, document, data, None);
    // SAFETY: The document keeps its parser alive.
    unsafe { parser.as_ref() }.run_and_record_source();
}

/// Parses `source` into `document`. On failure, returns a description of the error.
pub fn parse_xml_document(
    cx: impl OnMainThread,
    document: &NodeCell,
    source: &str,
    scripting_support: XmlScriptingSupport,
) -> Result<(), String> {
    let (mut main_thread, document) = bindings::main_thread_and_node(cx, document);
    parse_document(&mut main_thread, document, source.as_bytes(), scripting_support, true)
}

/// Replaces the content of `document` with a simple error message.
pub fn replace_with_xml_error_document(cx: impl OnMainThread, document: &NodeCell, error: &str) {
    let (mut main_thread, document) = bindings::main_thread_and_node(cx, document);
    convert_to_xml_error_document(&mut main_thread, document, error);
}
