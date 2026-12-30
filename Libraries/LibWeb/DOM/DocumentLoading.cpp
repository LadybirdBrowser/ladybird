/*
 * Copyright (c) 2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2023, Sam Atkins <atkinssj@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteBuffer.h>
#include <AK/NeverDestroyed.h>
#include <AK/Utf16FlyString.h>
#include <LibCore/Promise.h>
#include <LibCore/Resource.h>
#include <LibFetch/Loader/GeneratedPagesLoader.h>
#include <LibGC/Heap.h>
#include <LibURL/URL.h>
#include <LibWeb/DOM/CustomEvent.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentLoading.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/Bodies.h>
#include <LibWeb/Fetch/Response.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/NavigationParams.h>
#include <LibWeb/HTML/Parser/HTMLParser.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/SharedResourceRequest.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Platform/EventLoopPlugin.h>
#include <LibWeb/WebIDL/CallbackType.h>
#include <LibWebCommon/HTML/DocumentLoading.h>
#include <LibWebCommon/HTML/PolicyContainers.h>

namespace Web {

extern "C" {

// Defined in Rust/src/dom/document_loading.rs.
void rust_dom_determine_xml_encoding(ReadonlyBytes data, ReadonlyBytes& out_encoding);
bool rust_dom_build_xml_document(DOM::Document&, ReadonlyBytes data, ReadonlyBytes content_encoding, XMLScriptingSupport);

// Defined in Bindings/Rust/src/dom/document_loading.rs.
void web_dom_load_html_document(DOM::Document&, HTML::NavigationParams const&);
void web_dom_load_xml_document(DOM::Document&, HTML::NavigationParams const&, FlatPtr type);
void web_dom_load_text_document(DOM::Document&, HTML::NavigationParams const&, FlatPtr type);
void web_dom_load_media_document(DOM::Document&, HTML::NavigationParams const&, FlatPtr type);

// Called by Bindings/Rust/src/dom/document_loading.rs.
void web_dom_document_set_deferred_parser_start(DOM::Document&, GC::Cell&, void (*steps)(GC::Cell*));
void web_dom_document_set_parser_cannot_change_the_mode(DOM::Document&, bool);
void* web_dom_create_image_request_of_image_document(DOM::Document&, Fetch::Infrastructure::ResponseView const&);
}

static void add_pdf_viewer_ready_listener(DOM::Document& document, GC::Ref<Fetch::Infrastructure::ResponseView> response)
{
    auto js_response = Fetch::Response::create(response, Fetch::Headers::Guard::Response);

    auto callback = WebIDL::create_native_callback(document.relevant_settings_object(), GC::create_function(GC::Heap::the(), GC::captures(document, js_response), [](DOM::Document& document, GC::Ref<Fetch::Response>& js_response, DOM::Event*) {
        auto& settings_object = document.relevant_settings_object();
        document.dispatch_event(*DOM::create_custom_event("ladybirdpdf"_utf16_fly_string, settings_object, *js_response));
    }));
    document.add_event_listener("ladybirdviewerready"_utf16_fly_string, *callback, {});
}

StringView determine_xml_encoding(ReadonlyBytes data)
{
    ReadonlyBytes encoding;
    rust_dom_determine_xml_encoding(data, encoding);
    return encoding;
}

bool build_xml_document(DOM::Document& document, ReadonlyBytes data, Optional<StringView> content_encoding, XMLScriptingSupport scripting_support)
{
    return rust_dom_build_xml_document(document, data, content_encoding.value_or({}).bytes(), scripting_support);
}

void web_dom_document_set_deferred_parser_start(DOM::Document& document, GC::Cell& cell, void (*steps)(GC::Cell*))
{
    document.set_deferred_parser_start(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { cell }, steps), [](auto& cell, auto& steps) {
        steps(cell.ptr());
    }));
}

void web_dom_document_set_parser_cannot_change_the_mode(DOM::Document& document, bool parser_cannot_change_the_mode)
{
    document.set_parser_cannot_change_the_mode(parser_cannot_change_the_mode);
}

void* web_dom_create_image_request_of_image_document(DOM::Document& document, Fetch::Infrastructure::ResponseView const& response)
{
    auto stop_parsing = GC::create_function(GC::Heap::the(), GC::captures(document), [](auto& document) { HTML::HTMLParser::the_end(document, nullptr); });
    return HTML::SharedResourceRequest::create_from_image_response_body(document, document.url(), *response.body(), false, stop_parsing).ptr();
}

static Optional<ByteBuffer>& pdf_viewer_markup()
{
    static NeverDestroyed<Optional<ByteBuffer>> markup;
    return *markup;
}

// https://html.spec.whatwg.org/multipage/document-lifecycle.html#read-ua-inline
// NB: Steps 1 to 4 ran when navigationParams was created. The bundled pdf.js viewer renders the PDF response.
static void load_pdf_document(GC::Ref<DOM::Document> document, GC::Ref<Fetch::Infrastructure::ResponseView> pdf_response)
{
    document->set_is_pdf_viewer();
    document->set_navigation_parser_is_pending(true);
    add_pdf_viewer_ready_listener(document, pdf_response);

    // 6. Either associate document with a custom rendering that is not rendered using the normal Document rendering
    //    rules, or mutate document until it represents the content the user agent wants to render.
    // 7. Act as if the user agent had stopped parsing document.
    // NB: Parsing the viewer's markup runs both steps, once the document can run scripts.
    Platform::EventLoopPlugin::the().deferred_invoke(GC::create_function(GC::Heap::the(), GC::captures(document), [](auto& document) {
        if (document->navigation_parser_was_aborted())
            return;
        auto parser = HTML::HTMLParser::create_with_uncertain_encoding(document, *pdf_viewer_markup());
        if (document->ready_to_run_scripts()) {
            parser->run_and_record_source();
        } else {
            document->set_deferred_parser_start(GC::create_function(GC::Heap::the(), GC::captures(parser), [](auto& parser) {
                if (!parser->aborted())
                    parser->run_and_record_source();
            }));
        }
    }));
}

ErrorOr<GC::Ref<HTML::PendingDocument>> load_pdf_viewer(GC::Ref<HTML::NavigationParams> navigation_params, GC::Ref<Fetch::Infrastructure::ResponseView> pdf_response)
{
    if (!pdf_viewer_markup().has_value())
        pdf_viewer_markup() = TRY(Core::Resource::load_from_uri("resource://ladybird/pdfjs/web/viewer.html"sv))->clone_data();
    return HTML::PendingDocument::create(navigation_params, HTML::DocumentLoadingAlgorithm::PDF, "text/html"_utf16_fly_string, GC::create_function(GC::Heap::the(), GC::captures(pdf_response), [](auto& pdf_response, GC::Ref<DOM::Document> document, HTML::NavigationParams const&) {
        load_pdf_document(document, pdf_response);
    }),
        pdf_response);
}

bool can_load_document_with_type(MimeSniff::MimeType const& type)
{
    if (type.is_html())
        return true;
    if (type.is_xml())
        return HTML::is_xml_type_rendered_in_a_navigable(type);
    if (type.is_javascript()
        || type.is_json()
        || type.essence() == "text/css"_string
        || type.essence() == "text/plain"_string
        || type.essence() == "text/vtt"_string) {
        return true;
    }
    if (type.essence() == "multipart/x-mixed-replace"_string)
        return true;
    if (type.is_image() || type.is_audio_or_video())
        return true;
    if (type.essence() == "application/pdf"_string || type.essence() == "text/pdf"_string)
        return true;
    if (type.essence() == "text/markdown"sv)
        return true;
    return false;
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#loading-a-document
// NB: Returns the pending document and the loading steps that run at activation.
GC::Ref<HTML::PendingDocument> load_document(GC::Ref<HTML::NavigationParams> navigation_params, HTML::DocumentLoadingAlgorithm algorithm, MimeSniff::MimeType const& type)
{
    // To load a document given navigation params navigationParams, source snapshot params sourceSnapshotParams,
    // and origin initiatorOrigin, perform the following steps. They return a Document or null.

    // 1. Let type be the computed type of navigationParams's response.
    // NB: The UI process computed it.

    VERIFY(navigation_params->response->body());

    // 2. If the user agent has been configured to process resources of the given type using some mechanism other than
    //    rendering the content in a navigable, then skip this step.
    //    Otherwise, if the type is one of the following types:
    // NB: The UI process chose the algorithm, and handles the other types itself.
    switch (algorithm) {
    // -> an HTML MIME type
    case HTML::DocumentLoadingAlgorithm::HTML:
        // Return the result of loading an HTML document, given navigationParams.
        return HTML::PendingDocument::create(navigation_params, algorithm, "text/html"_utf16_fly_string, GC::create_function(GC::Heap::the(), [](GC::Ref<DOM::Document> document, HTML::NavigationParams const& navigation_params) {
            web_dom_load_html_document(document, navigation_params);
        }));

    // -> an XML MIME type that is not an explicitly supported XML MIME type
    case HTML::DocumentLoadingAlgorithm::XML:
        // Return the result of loading an XML document given navigationParams and type.
        return HTML::PendingDocument::create(navigation_params, algorithm, Utf16FlyString::from_utf8(type.essence()), GC::create_function(GC::Heap::the(), GC::captures(type), [](auto& type, GC::Ref<DOM::Document> document, HTML::NavigationParams const& navigation_params) {
            web_dom_load_xml_document(document, navigation_params, Utf16String::from_utf8(type.serialized()).into_raw());
        }));

    // -> a JavaScript MIME type
    // -> a JSON MIME type that is not an explicitly supported JSON MIME type
    // -> "text/css"
    // -> "text/plain"
    // -> "text/vtt"
    case HTML::DocumentLoadingAlgorithm::Text:
        // Return the result of loading a text document given navigationParams and type.
        return HTML::PendingDocument::create(navigation_params, algorithm, Utf16FlyString::from_utf8(type.essence()), GC::create_function(GC::Heap::the(), GC::captures(type), [](auto& type, GC::Ref<DOM::Document> document, HTML::NavigationParams const& navigation_params) {
            web_dom_load_text_document(document, navigation_params, Utf16String::from_utf8(type.serialized()).into_raw());
        }));

    // -> a supported image, video, or audio type
    case HTML::DocumentLoadingAlgorithm::Media:
        // Return the result of loading a media document given navigationParams and type.
        return HTML::PendingDocument::create(navigation_params, algorithm, Utf16FlyString::from_utf8(type.essence()), GC::create_function(GC::Heap::the(), GC::captures(type), [](auto& type, GC::Ref<DOM::Document> document, HTML::NavigationParams const& navigation_params) {
            web_dom_load_media_document(document, navigation_params, Utf16String::from_utf8(type.serialized()).into_raw());
        }));

    case HTML::DocumentLoadingAlgorithm::PDF:
        VERIFY_NOT_REACHED();
    }
    VERIFY_NOT_REACHED();
}

}
