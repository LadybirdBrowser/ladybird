/*
 * Copyright (c) 2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2023, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Loading HTML, XML, text and media documents,
//! https://html.spec.whatwg.org/multipage/document-lifecycle.html#loading-documents

use core::cell::RefCell;
use core::ffi::c_void;
use std::rc::Rc;

use ak::{Span, Utf16FlyString, Utf16String};
use encoding_rs::{Encoding, UTF_8};
use libhttp_rust::header_list::HeaderList;
use libjs_rust::api::{Trace, Value, Vm};
use liburl_rust::Url;
use liburl_rust::url::ExcludeFragment;
use libweb_html_tokenizer::parser::QuirksMode;
use libweb_rust::dom::bindings::{self as dom_bindings, DocumentParser};
use libweb_rust::dom::document_loading::{
    MediaDocumentKind, XmlScriptingSupport, decode_xml, determine_xml_encoding, parse_xml_document, populate,
    populate_media_document, replace_with_xml_error_document, set_document_encoding, sniff_document_encoding,
    wrap_lines_of_text_document,
};
use libweb_rust::dom::node_core::{DOCUMENT_OPEN_NAVIGATION_PARSER_WAS_ABORTED, DocumentLoadingFlag};
use libweb_rust::html::html_image_element::set_resource_from_navigation_response;
use libweb_rust::incremental_document_parser::start_incremental_document_parser;
use libwebcommon_rust::fetch::mime::extract_mime_type;
use libwebcommon_rust::mime_sniff::mime_type::MimeType;

use super::incremental_document_parser::ParserHost;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::interface::{Ref, wrap};
use crate::bindings::promise::{
    OnceSteps, TaskSource, WaitingSteps, deferred_invoke, pending_steps, queue_a_global_task, run_pending_steps,
};
use crate::bindings::world::{on_main_thread, with_call_context};
use crate::dom::custom_event::CustomEvent;
use crate::dom::document::CppDocument;
use crate::dom::event::AnyEvent;
use crate::dom::event_target::dispatch;
use crate::fetch::body::{ProcessBody, fully_read};
use crate::fetch::headers::Guard;
use crate::fetch::infrastructure::http::response_view::{
    CppResponseView, InfrastructureResponse, mime_type_if_not_null,
};
use crate::fetch::response::Response;
use crate::html::html_link_element::{LinkHeaderPhase, process_link_headers};
use crate::html::navigation_params::CppNavigationParams;
use crate::html::shared_resource_request::create_from_image_response_body;
use crate::webidl::callback_type::{NativeEventListener, add_native_event_listener};

unsafe extern "C" {
    /// Runs `steps` with `cell` once scripts may run for the document.
    fn web_dom_document_set_deferred_parser_start(
        document: *mut c_void,
        cell: *mut c_void,
        steps: unsafe extern "C" fn(*mut c_void),
    );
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

pub(super) fn defer_parser_start<C: Trace + Clone + 'static>(
    vm: &Vm,
    document: &CppDocument,
    captures: C,
    steps: fn(&Vm, C),
) {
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

fn run_parser_and_record_source(vm: &Vm, parser: CppCell) {
    // SAFETY: The cell is the parser, which the caller keeps alive.
    let parser = unsafe { DocumentParser::from_raw(parser.as_ptr()) };
    if !parser.is_aborted() {
        parser.run_and_record_source(on_main_thread(vm));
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
    pub(super) fn of(response: &InfrastructureResponse) -> Self {
        Self {
            header_list: response.header_list.clone(),
            url: response.url().expect("the response of a navigation has a URL").clone(),
        }
    }

    pub(super) fn process(&self, vm: &Vm, document: &CppDocument) {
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
            dom_bindings::document_support_light_and_dark_color_schemes(on_main_thread(vm), document.cell());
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
        defer_parser_start(vm, document, parser, run_parser_and_record_source);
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
        start_incremental_document_parser(
            on_main_thread(vm),
            document.cell(),
            Box::new(ParserHost::new(document.clone(), response)),
            container_document.as_ref().map(CppDocument::cell),
            transport_layer_charset,
        );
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
            if let Err(error) = parse_xml_document(
                on_main_thread(vm),
                document.cell(),
                &source.take(),
                XmlScriptingSupport::Enabled,
            ) {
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
    dom_bindings::set_parser_cannot_change_the_mode(on_main_thread(vm), document.cell());
    set_navigation_parser_is_pending(vm, document, true);

    // 3. Set document's mode to "no-quirks".
    dom_bindings::set_document_mode(on_main_thread(vm), document.cell(), QuirksMode::No);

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
    let transport_layer_charset = extract_mime_type(&*response.header_list.borrow())
        .as_ref()
        .and_then(charset)
        .map(String::from);
    let steps = LoadTextDocumentSteps {
        document: document.clone(),
        container_document: navigation_params
            .navigable()
            .and_then(|navigable| navigable.container_document()),
        link_headers: ResponseLinkHeaders::of(&response),
        is_json: r#type.essence().is_json(),
        transport_layer_charset,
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
            parser.run(on_main_thread(vm), false);

            // AD-HOC: The spec acts as if the tokenizer had emitted a bare "pre" start tag. We give the pre element a
            //         style that wraps long lines, so a line of text never runs off the side of the page. The
            //         Content-Security-Policy of the response must not block that style, so set it directly rather than
            //         through a style attribute.
            wrap_lines_of_text_document(on_main_thread(vm), document.cell());

            parser.switch_the_tokenizer_to_the_plaintext_state();
            parser.insert_input_at_insertion_point(&decoded);
            parser.insert_eof();
            parser.run_and_record_inserted_source(on_main_thread(vm), &decoded);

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

/// https://html.spec.whatwg.org/multipage/document-lifecycle.html#navigate-media
fn load_media_document(vm: &Vm, document: &CppDocument, navigation_params: &CppNavigationParams, r#type: &MimeType) {
    // To load a media document, given navigationParams and a string type:

    // 1. Let document be the result of creating and initializing a Document object given "html", type, and
    //    navigationParams.

    // 2. Set document's mode to "no-quirks".
    dom_bindings::set_document_mode(on_main_thread(vm), document.cell(), QuirksMode::No);

    // Steps 3 to 6 populate the document.
    let essence = r#type.essence();
    let kind = if essence.is_image() {
        MediaDocumentKind::Image
    } else {
        assert!(essence.is_audio_or_video());
        // An application/ogg resource may contain video as well as audio.
        match essence.type_ {
            "audio" => MediaDocumentKind::Audio,
            _ => MediaDocumentKind::Video,
        }
    };
    let url = document.url();
    let host = populate_media_document(
        on_main_thread(vm),
        document.cell(),
        kind,
        url.serialize(ExcludeFragment::No),
    );

    // 7. Process link headers given document, navigationParams's response, and "media".
    // AD-HOC: document has no navigable until it is activated, so media queries would be evaluated against an empty
    //         viewport. Process the link headers in a networking task instead, which runs once document is fully active
    //         and before the task that step 8 queues when the body has been read.
    let response = navigation_params.response();
    let fields = response.describe();
    let realm = document.relevant_settings_object().realm();
    let captures = (document.clone(), ResponseLinkHeaders::of(&fields));
    queue_a_global_task(
        vm,
        realm.global_object(),
        TaskSource::Networking,
        captures,
        |vm, (document, link_headers)| link_headers.process(vm, &document),
    );

    // 8. Act as if the user agent had stopped parsing document.
    // FIXME: We should not need to force the media file to load before saying that parsing has completed!
    //        However, if we don't, then we get stuck in HTMLParser::the_end() waiting for the media file to load, which
    //        never happens.
    let body = fields.body.expect("the response of a navigation has a body");
    let steps = StopParsingMediaDocument {
        document: document.clone(),
    };
    if kind == MediaDocumentKind::Image {
        // INTEROP: All major engines present the image from the response that was navigated to rather than fetching it
        //          again. A second fetch would be subject to the Content-Security-Policy of that same response.
        let stop_parsing = OnceSteps::new(vm, steps);
        let request = create_from_image_response_body(vm, document, document.url(), &body, false, Some(stop_parsing));
        set_resource_from_navigation_response(on_main_thread(vm), host.cell(), request);
    } else {
        fully_read(vm, realm, &body, steps, realm);
    }

    // 9. Return document.

    // Before any script execution occurs, the user agent must wait for scripts may run for the newly-created document
    // to be true for the Document.
}

#[derive(Clone, Trace)]
struct StopParsingMediaDocument {
    document: CppDocument,
}

impl ProcessBody for StopParsingMediaDocument {
    fn process_body(&self, vm: &Vm, _data: Vec<u8>) {
        WaitingSteps::run(self.clone(), vm);
    }

    fn process_body_error(&self, _vm: &Vm, _error: Value) {}
}

impl WaitingSteps for StopParsingMediaDocument {
    fn run(self, vm: &Vm) {
        dom_bindings::document_run_the_end_without_an_html_parser(on_main_thread(vm), self.document.cell());
    }
}

/// Loads the document that shows the PDF of `pdf_response` in the bundled pdf.js viewer, whose page is `viewer_markup`.
///
/// https://html.spec.whatwg.org/multipage/document-lifecycle.html#read-ua-inline
/// NB: Steps 1 to 4 ran when navigationParams was created.
#[unsafe(no_mangle)]
pub extern "C" fn web_dom_load_pdf_document(
    document: &LentCppCell<cpp_class::Document>,
    pdf_response: &LentCppCell<cpp_class::ResponseView>,
    viewer_markup: Span<'_, u8>,
) {
    let vm = document.vm();
    let document = CppDocument::from_lent(document);
    set_navigation_parser_is_pending(vm, &document, true);

    // The viewer asks for the PDF with an event once it is ready.
    let response = Response::create(vm, CppResponseView::from_lent(pdf_response), Guard::Response);
    let send_pdf = SendPdfToViewer {
        document: document.clone(),
        response,
    };
    let ready = Utf16FlyString::from_utf8("ladybirdviewerready");
    add_native_event_listener(vm, document.cell(), ready, send_pdf);

    // 6. Either associate document with a custom rendering that is not rendered using the normal Document rendering
    //    rules, or mutate document until it represents the content the user agent wants to render.
    // 7. Act as if the user agent had stopped parsing document.
    // NB: Parsing the viewer's markup runs both steps, once the document can run scripts.
    let captures = (document, Captured::new(viewer_markup.as_slice().to_vec()));
    deferred_invoke(vm, captures, |vm, (document, viewer_markup)| {
        if navigation_parser_was_aborted(vm, &document) {
            return;
        }
        let parser = dom_bindings::document_create_parser_with_uncertain_encoding(
            on_main_thread(vm),
            document.cell(),
            &viewer_markup.take(),
            None,
        );
        // SAFETY: The parser is a live cell.
        let parser = unsafe { CppCell::from_raw(parser.as_ptr()) };
        start_parser(vm, &document, parser, run_parser_and_record_source);
    });
}

#[derive(Trace)]
struct SendPdfToViewer {
    document: CppDocument,
    response: Ref<Response>,
}

impl NativeEventListener for SendPdfToViewer {
    fn handle_event(&self, vm: &Vm, _: AnyEvent) {
        let Self { document, response } = self;
        let realm = document.relevant_settings_object().realm();
        let detail = with_call_context(vm, realm, |cx| wrap(cx, *response));
        let event = CustomEvent::create_trusted(vm, &Utf16String::from_utf8("ladybirdpdf"), Value::from_object(detail));
        dispatch(vm, dom_bindings::event_target_of_node(document.cell()), event.into());
    }
}

/// Has the document load nothing, for a saved page that is loaded into it afterwards.
#[unsafe(no_mangle)]
pub extern "C" fn web_dom_load_document_without_content(document: &LentCppCell<cpp_class::Document>) {
    let main_thread = on_main_thread(document.vm());
    let document = CppDocument::from_lent(document);
    dom_bindings::document_run_the_end_without_an_html_parser(main_thread, document.cell());
}

/// How to load a document, as HTML::DocumentLoadingAlgorithm numbers the ways.
#[repr(u8)]
#[derive(Clone, Copy)]
#[expect(dead_code, reason = "C++ makes the values")]
pub enum DocumentLoadingAlgorithm {
    Html,
    Xml,
    Text,
    Media,
    Pdf,
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#loading-a-document
///
/// # Safety
///
/// `type` must be the raw serialization of a MIME type that the caller hands over.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_dom_load_document(
    document: &LentCppCell<cpp_class::Document>,
    navigation_params: &LentCppCell<cpp_class::NavigationParams>,
    algorithm: DocumentLoadingAlgorithm,
    r#type: usize,
) {
    let vm = document.vm();
    let document = &CppDocument::from_lent(document);
    let navigation_params = &CppNavigationParams::from_lent(navigation_params);

    // To load a document given navigation params navigationParams, source snapshot params sourceSnapshotParams,
    // and origin initiatorOrigin, perform the following steps. They return a Document or null.

    // 1. Let type be the computed type of navigationParams's response.
    // NB: The UI process computed it.
    // SAFETY: Guaranteed by the caller.
    let mime_type = &unsafe { mime_type_if_not_null(r#type) }.expect("the caller hands over a MIME type");

    // 2. If the user agent has been configured to process resources of the given type using some mechanism other than
    //    rendering the content in a navigable, then skip this step.
    //    Otherwise, if the type is one of the following types:
    // NB: The UI process chose the algorithm, and handles the other types itself.
    match algorithm {
        // -> an HTML MIME type
        //    Return the result of loading an HTML document, given navigationParams.
        DocumentLoadingAlgorithm::Html => load_html_document(vm, document, navigation_params),
        // -> an XML MIME type that is not an explicitly supported XML MIME type
        //    Return the result of loading an XML document given navigationParams and type.
        DocumentLoadingAlgorithm::Xml => load_xml_document(vm, document, navigation_params, mime_type),
        // -> a JavaScript MIME type
        // -> a JSON MIME type that is not an explicitly supported JSON MIME type
        // -> "text/css"
        // -> "text/plain"
        // -> "text/vtt"
        //    Return the result of loading a text document given navigationParams and type.
        DocumentLoadingAlgorithm::Text => load_text_document(vm, document, navigation_params, mime_type),
        // -> a supported image, video, or audio type
        //    Return the result of loading a media document given navigationParams and type.
        DocumentLoadingAlgorithm::Media => load_media_document(vm, document, navigation_params, mime_type),
        DocumentLoadingAlgorithm::Pdf => unreachable!("C++ loads the PDF viewer"),
    }
}
