/*
 * Copyright (c) 2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2023, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Loading HTML, XML and text documents,
//! https://html.spec.whatwg.org/multipage/document-lifecycle.html#loading-documents

use core::cell::RefCell;
use core::ffi::c_void;
use core::ptr::NonNull;
use std::rc::Rc;

use ak::Utf16String;
use encoding_rs::{Encoding, UTF_8};
use libhttp_rust::header_list::HeaderList;
use libjs_rust::api::{Trace, Value, Vm};
use liburl_rust::Url;
use liburl_rust::url::ExcludeFragment;
use libweb_rust::dom::bindings::{self as dom_bindings, DocumentParser};
use libweb_rust::dom::document_loading::{
    decode_xml, determine_xml_encoding, parse_xml_document, populate, replace_with_xml_error_document,
    set_document_encoding, sniff_document_encoding,
};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_core::{DOCUMENT_OPEN_NAVIGATION_PARSER_WAS_ABORTED, DocumentLoadingFlag};
use libweb_rust::incremental_document_parser::start_incremental_document_parser;
use libwebcommon_rust::fetch::mime::extract_mime_type;
use libwebcommon_rust::mime_sniff::mime_type::MimeType;

use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::promise::{pending_steps, run_pending_steps};
use crate::bindings::world::on_main_thread;
use crate::dom::document::CppDocument;
use crate::fetch::body::{ProcessBody, fully_read};
use crate::fetch::infrastructure::http::response_view::{InfrastructureResponse, mime_type_if_not_null};
use crate::html::html_link_element::{LinkHeaderPhase, process_link_headers};
use crate::html::navigation_params::CppNavigationParams;

unsafe extern "C" {
    /// Runs `steps` with `cell` once scripts may run for the document.
    fn web_dom_document_set_deferred_parser_start(
        document: *mut c_void,
        cell: *mut c_void,
        steps: unsafe extern "C" fn(*mut c_void),
    );
    fn web_dom_document_set_parser_cannot_change_the_mode(document: *mut c_void, parser_cannot_change_the_mode: bool);
    fn web_dom_document_set_no_quirks_mode(document: *mut c_void);
    fn web_dom_document_support_light_and_dark_color_schemes(document: *mut c_void);
    /// Gives `element` the inline style `declarations`, which no Content-Security-Policy blocks.
    fn web_dom_element_set_inline_style_declarations(element: &NodeCell, declarations: usize);
}

fn navigation_parser_was_aborted(vm: &Vm, document: &CppDocument) -> bool {
    dom_bindings::document_has_open_flag(
        on_main_thread(vm),
        document.cell(),
        DOCUMENT_OPEN_NAVIGATION_PARSER_WAS_ABORTED,
    )
}

fn set_navigation_parser_is_pending(vm: &Vm, document: &CppDocument, pending: bool) {
    dom_bindings::document_set_loading_flag(
        on_main_thread(vm),
        document.cell(),
        DocumentLoadingFlag::NavigationParserIsPending,
        pending,
    );
}

fn defer_parser_start<C: Trace + Clone + 'static>(vm: &Vm, document: &CppDocument, captures: C, steps: fn(&Vm, C)) {
    let cell = pending_steps(vm, captures, steps);
    // SAFETY: The document and the cell are live.
    unsafe { web_dom_document_set_deferred_parser_start(document.as_ptr(), cell, run_pending_steps) };
}

/// Runs the steps that parse `document`, or leaves them for when scripts may run for it.
fn start_parser<C: Trace + Clone + 'static>(vm: &Vm, document: &CppDocument, captures: C, steps: fn(&Vm, C)) {
    if dom_bindings::document_has_loading_flag(
        on_main_thread(vm),
        document.cell(),
        DocumentLoadingFlag::ReadyToRunScripts,
    ) {
        steps(vm, captures);
    } else {
        defer_parser_start(vm, document, captures, steps);
    }
}

fn charset(mime_type: &MimeType) -> Option<&str> {
    mime_type
        .parameters()
        .find_map(|(name, value)| (name == "charset").then_some(value))
}

/// What processing the link headers of a response needs of it.
#[derive(Clone, Trace)]
pub(crate) struct ResponseLinkHeaders {
    #[gc(untraced)]
    header_list: Rc<RefCell<HeaderList>>,
    #[gc(untraced)]
    url: Url,
}

impl ResponseLinkHeaders {
    fn of(response: &InfrastructureResponse) -> Self {
        Self {
            header_list: response.header_list.clone(),
            url: response.url().expect("the response of a navigation has a URL").clone(),
        }
    }

    fn process(&self, vm: &Vm, document: &CppDocument) {
        process_link_headers(
            vm,
            document,
            &*self.header_list.borrow(),
            &self.url,
            LinkHeaderPhase::Media,
        );
    }
}

/// https://html.spec.whatwg.org/multipage/document-lifecycle.html#navigate-html
fn load_html_document(vm: &Vm, document: &CppDocument, navigation_params: &CppNavigationParams) {
    // To load an HTML document, given navigation params navigationParams:

    // 1. Let document be the result of creating and initializing a Document object given "html", "text/html", and navigationParams.

    let response = navigation_params.response();
    let navigable = navigation_params.navigable();
    let url = document.url();
    let url = url.serialize(ExcludeFragment::No);
    let mime_type = extract_mime_type(&*response.describe().header_list.borrow());
    let transport_layer_charset = mime_type.as_ref().and_then(charset);

    // 2. If document's URL is about:blank, then populate with html/head/body given document.
    // FIXME: The additional check for a non-empty body fixes issues with loading javascript urls in iframes, which
    //        default to an "about:blank" url. Is this a spec bug?
    if url == "about:blank" && response.body_length().unwrap_or(0) == 0 {
        populate(on_main_thread(vm), document.cell());
        if navigable.is_some_and(|navigable| navigable.is_top_level_traversable()) {
            // SAFETY: The document is live.
            unsafe { web_dom_document_support_light_and_dark_color_schemes(document.as_ptr()) };
        }
        dom_bindings::document_run_the_end_without_an_html_parser(on_main_thread(vm), document.cell());
    }
    // AD-HOC: For about:srcdoc, the body bytes are always immediately available in the response source (the srcdoc
    //         string was inlined when the navigation params were created). Bypass the async body-reading pipeline
    //         and set up a deferred parser directly, so the document is parsed as soon as scripts may run for it.
    else if url == "about:srcdoc"
        && let Some(source) = response.body_source()
    {
        let parser = dom_bindings::document_create_parser_with_uncertain_encoding(
            on_main_thread(vm),
            document.cell(),
            &source,
            transport_layer_charset,
        );
        parser.set_allow_declarative_shadow_roots(true);
        // SAFETY: The parser is a live cell.
        let parser = unsafe { CppCell::from_raw(parser.as_ptr()) };
        defer_parser_start(vm, document, parser, |_, parser| {
            // SAFETY: The cell is the parser, which the steps keep alive.
            let parser = unsafe { DocumentParser::from_raw(parser.as_ptr()) };
            if !parser.is_aborted() {
                parser.run_and_record_source();
            }
        });
    }
    // 3. Otherwise, create an HTML parser whose allow declarative shadow roots is true and associate it with document.
    //
    //    Each task that the networking task source places on the task queue while fetching runs must then fill the
    //    parser's input byte stream with the fetched bytes and cause the HTML parser to perform the appropriate
    //    processing of the input stream.
    //    The first task that the networking task source places on the task queue while fetching runs must process link
    //    headers given document, navigationParams's response, and "media", after the task has been processed by the
    //    HTML parser.
    //    Before any script execution occurs, the user agent must wait for scripts may run for the newly-created
    //    document to be true for document.
    //    When no more bytes are available, the user agent must queue a global task on the networking task source given
    //    document's relevant global object to have the parser to process the implied EOF character, which eventually
    //    causes a load event to be fired.
    else {
        set_navigation_parser_is_pending(vm, document, true);
        let container_document = navigable.and_then(|navigable| navigable.container_document());
        // SAFETY: The response is a live response view.
        unsafe {
            start_incremental_document_parser(
                on_main_thread(vm),
                document.cell(),
                NonNull::new(response.as_ptr()).expect("the response is live"),
                container_document.as_ref().map(CppDocument::cell),
                transport_layer_charset,
            );
        }
    }

    // 4. Return document.
}

/// The bytes of a body or the characters they decode to, which parsing them captures without a copy.
#[derive(Clone, Trace)]
struct Captured<T: 'static> {
    #[gc(untraced)]
    value: Rc<RefCell<Option<T>>>,
}

impl<T> Captured<T> {
    fn new(value: T) -> Self {
        Self {
            value: Rc::new(RefCell::new(Some(value))),
        }
    }

    fn take(&self) -> T {
        self.value.borrow_mut().take().expect("a document is parsed once")
    }
}

/// https://html.spec.whatwg.org/multipage/document-lifecycle.html#read-xml
fn load_xml_document(vm: &Vm, document: &CppDocument, navigation_params: &CppNavigationParams, r#type: &MimeType) {
    // When faced with displaying an XML file inline, provided navigation params navigationParams and a string type, user agents
    // must follow the requirements defined in XML and Namespaces in XML, XML Media Types, DOM, and other relevant specifications
    // to create and initialize a Document object document, given "xml", type, and navigationParams, and return that Document.
    // They must also create a corresponding XML parser. [XML] [XMLNS] [RFC7303] [DOM]
    //
    // Note: At the time of writing, the XML specification community had not actually yet specified how XML and the DOM interact.
    //
    // The first task that the networking task source places on the task queue while fetching runs must process link headers
    // given document, navigationParams's response, and "media", after the task has been processed by the XML parser.
    //
    // The actual HTTP headers and other metadata, not the headers as mutated or implied by the algorithms given in this
    // specification, are the ones that must be used when determining the character encoding according to the rules given in the
    // above specifications. Once the character encoding is established, the document's character encoding must be set to that
    // character encoding.
    //
    // Before any script execution occurs, the user agent must wait for scripts may run for the newly-created document to be
    // true for the newly-created Document.
    //
    // Once parsing is complete, the user agent must set document's during-loading navigation ID for WebDriver BiDi to null.
    //
    // Note: For HTML documents this is reset when parsing is complete, after firing the load event.
    //
    // Error messages from the parse process (e.g., XML namespace well-formedness errors) may be reported inline by mutating
    // the Document.

    // FIXME: Actually follow the spec! This is just the ad-hoc code we had before, modified somewhat.

    set_navigation_parser_is_pending(vm, document, true);

    let response = navigation_params.response().describe();
    let steps = LoadXmlDocumentSteps {
        document: document.clone(),
        link_headers: ResponseLinkHeaders::of(&response),
        content_encoding: charset(r#type).map(String::from),
    };
    let body = response.body.expect("the response of a navigation has a body");
    let realm = document.relevant_settings_object().realm();
    fully_read(vm, realm, &body, steps, realm);
}

#[derive(Trace)]
struct LoadXmlDocumentSteps {
    document: CppDocument,
    link_headers: ResponseLinkHeaders,
    #[gc(untraced)]
    content_encoding: Option<String>,
}

impl ProcessBody for LoadXmlDocumentSteps {
    fn process_body(&self, vm: &Vm, data: Vec<u8>) {
        let document = &self.document;
        let encoding = determine_xml_encoding(&data, self.content_encoding.as_ref().map(String::as_bytes));

        // Once the character encoding is established, the document's character encoding must be set to that character encoding.
        set_document_encoding(on_main_thread(vm), document.cell(), encoding);

        // Well-formed XML documents contain only properly encoded characters
        let Some(source) = decode_xml(&data, encoding) else {
            // FIXME: Insert error message into the document.
            let error = "Failed to decode XML document: Failed to decode input";
            ak::dbgln!("{}", error);
            set_navigation_parser_is_pending(vm, document, false);
            replace_with_xml_error_document(on_main_thread(vm), document.cell(), error);
            return;
        };

        let captures = (document.clone(), self.link_headers.clone(), Captured::new(source));
        start_parser(vm, document, captures, |vm, (document, link_headers, source)| {
            if navigation_parser_was_aborted(vm, &document) {
                return;
            }
            set_navigation_parser_is_pending(vm, &document, false);
            if let Err(error) = parse_xml_document(on_main_thread(vm), document.cell(), &source.take()) {
                // FIXME: Insert error message into the document.
                let error = format!("Failed to parse XML document: {error}");
                ak::dbgln!("{}", error);
                replace_with_xml_error_document(on_main_thread(vm), document.cell(), &error);
            }
            link_headers.process(vm, &document);
        });
    }

    fn process_body_error(&self, _vm: &Vm, _error: Value) {
        ak::dbgln!("FIXME: Load html page with an error if read of body failed.");
    }
}

/// https://html.spec.whatwg.org/multipage/document-lifecycle.html#navigate-text
fn load_text_document(vm: &Vm, document: &CppDocument, navigation_params: &CppNavigationParams, r#type: &MimeType) {
    // To load a text document, given a navigation params navigationParams and a string type:

    // 1. Let document be the result of creating and initializing a Document object given "html", type, and navigationParams.

    // 2. Set document's parser cannot change the mode flag to true.
    // SAFETY: The document is live.
    unsafe { web_dom_document_set_parser_cannot_change_the_mode(document.as_ptr(), true) };
    set_navigation_parser_is_pending(vm, document, true);

    // 3. Set document's mode to "no-quirks".
    // SAFETY: The document is live.
    unsafe { web_dom_document_set_no_quirks_mode(document.as_ptr()) };

    // 4. Create an HTML parser and associate it with the document. Act as if the tokenizer had emitted a start tag token
    //    with the tag name "pre" followed by a single U+000A LINE FEED (LF) character, and switch the HTML parser's tokenizer
    //    to the PLAINTEXT state. Each task that the networking task source places on the task queue while fetching runs must
    //    then fill the parser's input byte stream with the fetched bytes and cause the HTML parser to perform the appropriate
    //    processing of the input stream.
    //    document's encoding must be set to the character encoding used to decode the document during parsing.
    //    The first task that the networking task source places on the task queue while fetching runs must process link
    //    headers given document, navigationParams's response, and "media", after the task has been processed by the HTML parser.
    //    Before any script execution occurs, the user agent must wait for scripts may run for the newly-created document to be
    //    true for document.
    //    When no more bytes are available, the user agent must queue a global task on the networking task source given
    //    document's relevant global object to have the parser to process the implied EOF character, which eventually causes a
    //    load event to be fired.
    // FIXME: Parse as we receive the document data, instead of waiting for the whole document to be fetched first.
    let response = navigation_params.response().describe();
    let steps = LoadTextDocumentSteps {
        document: document.clone(),
        container_document: navigation_params
            .navigable()
            .and_then(|navigable| navigable.container_document()),
        link_headers: ResponseLinkHeaders::of(&response),
        is_json: r#type.essence().is_json(),
        transport_layer_charset: charset(r#type).map(String::from),
    };
    let body = response.body.expect("the response of a navigation has a body");
    let realm = document.relevant_settings_object().realm();
    fully_read(vm, realm, &body, steps, realm);

    // 6. Return document.
}

#[derive(Trace)]
struct LoadTextDocumentSteps {
    document: CppDocument,
    container_document: Option<CppDocument>,
    link_headers: ResponseLinkHeaders,
    #[gc(untraced)]
    is_json: bool,
    #[gc(untraced)]
    transport_layer_charset: Option<String>,
}

impl ProcessBody for LoadTextDocumentSteps {
    fn process_body(&self, vm: &Vm, data: Vec<u8>) {
        let document = &self.document;

        // The rules for how to convert the bytes of the plain text document into actual characters, and the rules for
        // actually rendering the text to the user, are defined by the specifications for the computed MIME type of the
        // resource (i.e., type).
        // NB: JSON text is UTF-8 [RFC8259], whatever a BOM or the charset parameter say.
        let (encoding, decoded) = if self.is_json {
            let (decoded, _) = UTF_8.decode_with_bom_removal(&data);
            ("UTF-8", Utf16String::from_utf8(&decoded))
        } else {
            let encoding = sniff_document_encoding(
                on_main_thread(vm),
                document.cell(),
                &data,
                self.transport_layer_charset.as_deref(),
                self.container_document.as_ref().map(CppDocument::cell),
            );
            let decoder = Encoding::for_label(encoding.as_bytes()).expect("the sniffed encoding is an encoding");
            let (decoded, _, _) = decoder.decode(&data);
            (encoding, Utf16String::from_utf8(&decoded))
        };

        let captures = (
            document.clone(),
            self.link_headers.clone(),
            Captured::new((encoding, decoded)),
        );
        start_parser(vm, document, captures, |vm, (document, link_headers, text)| {
            if navigation_parser_was_aborted(vm, &document) {
                return;
            }
            let (encoding, decoded) = text.take();
            let parser =
                dom_bindings::document_create_parser_with_open_input_stream(on_main_thread(vm), document.cell());
            parser.update_insertion_point();

            // NB: The meta element goes to the head, which step 5 below allows, so the text follows the user's color
            //     scheme.
            parser.insert_input_at_insertion_point(&Utf16String::from_utf8(
                "<meta name=\"color-scheme\" content=\"light dark\"><pre>\n",
            ));
            parser.run(false);

            // AD-HOC: The spec acts as if the tokenizer had emitted a bare "pre" start tag. We give the pre element a
            //         style that wraps long lines, so a line of text never runs off the side of the page. The
            //         Content-Security-Policy of the response must not block that style, so set it directly rather than
            //         through a style attribute.
            // SAFETY: The document keeps the body element and its child alive, as no script runs before they are used.
            let pre = unsafe {
                dom_bindings::document_body(on_main_thread(vm), document.cell())
                    .and_then(|body| dom_bindings::first_element_child(on_main_thread(vm), body))
            };
            if let Some(pre) = pre {
                let declarations = Utf16String::from_utf8("word-wrap: break-word; white-space: pre-wrap;");
                // SAFETY: The element and the string are live.
                unsafe { web_dom_element_set_inline_style_declarations(pre, declarations.raw_identity()) };
            }

            parser.switch_the_tokenizer_to_the_plaintext_state();
            parser.insert_input_at_insertion_point(&decoded);
            parser.insert_eof();
            parser.run_and_record_inserted_source(&decoded);

            set_document_encoding(on_main_thread(vm), document.cell(), encoding);
            link_headers.process(vm, &document);

            // 5. User agents may add content to the head element of document, e.g., linking to a style sheet, providing
            //    script, or giving the document a title.
            // NB: The head holds only the color-scheme meta element added above, so the document text consists only of
            //     the response body.
        });
    }

    fn process_body_error(&self, _vm: &Vm, _error: Value) {
        ak::dbgln!("FIXME: Load html page with an error if read of body failed.");
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_dom_load_html_document(
    document: &LentCppCell<cpp_class::Document>,
    navigation_params: &LentCppCell<cpp_class::NavigationParams>,
) {
    load_html_document(
        document.vm(),
        &CppDocument::from_lent(document),
        &CppNavigationParams::from_lent(navigation_params),
    );
}

/// # Safety
///
/// `type` must be the raw serialization of a MIME type that the caller hands over.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_dom_load_xml_document(
    document: &LentCppCell<cpp_class::Document>,
    navigation_params: &LentCppCell<cpp_class::NavigationParams>,
    r#type: usize,
) {
    // SAFETY: Guaranteed by the caller.
    let mime_type = unsafe { mime_type_if_not_null(r#type) }.expect("the caller hands over a MIME type");
    load_xml_document(
        document.vm(),
        &CppDocument::from_lent(document),
        &CppNavigationParams::from_lent(navigation_params),
        &mime_type,
    );
}

/// # Safety
///
/// `type` must be the raw serialization of a MIME type that the caller hands over.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_dom_load_text_document(
    document: &LentCppCell<cpp_class::Document>,
    navigation_params: &LentCppCell<cpp_class::NavigationParams>,
    r#type: usize,
) {
    // SAFETY: Guaranteed by the caller.
    let mime_type = unsafe { mime_type_if_not_null(r#type) }.expect("the caller hands over a MIME type");
    load_text_document(
        document.vm(),
        &CppDocument::from_lent(document),
        &CppNavigationParams::from_lent(navigation_params),
        &mime_type,
    );
}
