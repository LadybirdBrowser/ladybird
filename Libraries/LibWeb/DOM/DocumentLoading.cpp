/*
 * Copyright (c) 2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2023, Sam Atkins <atkinssj@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteBuffer.h>
#include <AK/LexicalPath.h>
#include <AK/NeverDestroyed.h>
#include <AK/Utf16FlyString.h>
#include <LibCore/Promise.h>
#include <LibCore/Resource.h>
#include <LibFetch/Loader/GeneratedPagesLoader.h>
#include <LibGC/Heap.h>
#include <LibGfx/ImageFormats/ImageDecoder.h>
#include <LibURL/URL.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/CSS/CSSStyleProperties.h>
#include <LibWeb/DOM/CustomEvent.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentLoading.h>
#include <LibWeb/DOM/ElementFactory.h>
#include <LibWeb/DOM/IDLEventListener.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/Bodies.h>
#include <LibWeb/Fetch/Response.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/HTMLHeadElement.h>
#include <LibWeb/HTML/HTMLImageElement.h>
#include <LibWeb/HTML/HTMLLinkElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/NavigationParams.h>
#include <LibWeb/HTML/Parser/HTMLParser.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/SharedResourceRequest.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Namespace.h>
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

// Called by Rust/src/dom/document_loading.rs.
void web_dom_document_finish_loading_xml_error_document(DOM::Document&);

// Called by Bindings/Rust/src/dom/document_loading.rs.
bool web_dom_document_navigation_parser_was_aborted(DOM::Document const&);
void web_dom_document_set_deferred_parser_start(DOM::Document&, GC::Cell&, void (*steps)(GC::Cell*));
void web_dom_document_set_parser_cannot_change_the_mode(DOM::Document&, bool);
void web_dom_document_support_light_and_dark_color_schemes(DOM::Document&);
void web_dom_element_set_inline_style_declarations(DOM::Element&, FlatPtr declarations);
}

static void add_pdf_viewer_ready_listener(DOM::Document& document, GC::Ref<Fetch::Infrastructure::ResponseView> response)
{
    auto js_response = Fetch::Response::create(response, Fetch::Headers::Guard::Response);

    auto callback = WebIDL::create_native_callback(document.relevant_settings_object(), GC::create_function(GC::Heap::the(), GC::captures(document, js_response), [](DOM::Document& document, GC::Ref<Fetch::Response>& js_response, DOM::Event*) {
        auto& settings_object = document.relevant_settings_object();
        document.dispatch_event(*DOM::create_custom_event(HighResolutionTime::current_high_resolution_time(settings_object), "ladybirdpdf"_utf16_fly_string, settings_object, *js_response));
    }));
    document.add_event_listener("ladybirdviewerready"_utf16_fly_string, DOM::IDLEventListener::create(*callback), {});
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

void web_dom_document_finish_loading_xml_error_document(DOM::Document& document)
{
    if (document.ready_for_post_load_tasks())
        return;

    // NB: The XML parser stops parsing at an error the way it does at the end of its input, so the end steps it started
    //     may still be running. They completely finish loading the document, and doing it here too would fire a second
    //     load event at the document's container.
    if (document.has_html_parser_end_state())
        return;

    if (!document.is_completely_loaded())
        document.completely_finish_loading();

    document.set_ready_for_post_load_tasks(true);
}

bool web_dom_document_navigation_parser_was_aborted(DOM::Document const& document)
{
    return document.navigation_parser_was_aborted();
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

void web_dom_document_support_light_and_dark_color_schemes(DOM::Document& document)
{
    document.set_supported_color_schemes({ "light"_utf16_fly_string, "dark"_utf16_fly_string });
}

static void set_inline_style_declarations(DOM::Element& element, Utf16View declarations)
{
    auto style = CSS::CSSStyleProperties::create_element_inline_style({ element });
    style->set_declarations_from_text(declarations);
    element.set_inline_style(style);
}

void web_dom_element_set_inline_style_declarations(DOM::Element& element, FlatPtr declarations)
{
    set_inline_style_declarations(element, Utf16String::from_raw(declarations));
}

// https://html.spec.whatwg.org/multipage/document-lifecycle.html#navigate-media
static WebIDL::ExceptionOr<void> load_media_document(GC::Ref<DOM::Document> document, HTML::NavigationParams const& navigation_params, MimeSniff::MimeType type)
{
    // To load a media document, given navigationParams and a string type:

    // 1. Let document be the result of creating and initializing a Document object given "html", type, and navigationParams.

    // 2. Set document's mode to "no-quirks".
    document->set_quirks_mode(DOM::QuirksMode::No);

    // 3. Populate with html/head/body given document.
    document->populate_with_html_head_and_body();

    // 4. Append an element host element for the media, as described below, to the body element.
    // 5. Set the appropriate attribute of the element host element, as described below, to the address of the image,
    //    video, or audio resource.
    // 6. User agents may add content to the head element of document, or attributes to host element, e.g., to link
    //    to a style sheet, to provide a script, to give the document a title, or to make the media autoplay.
    auto insert_title = [](auto& document, auto const& document_url) -> WebIDL::ExceptionOr<void> {
        auto title_basename = LexicalPath::basename(document_url.to_byte_string());
        auto title = utf16_string_from_url_ascii(title_basename.view());

        auto title_element = TRY(DOM::create_element(document, HTML::TagNames::title, Namespace::HTML));
        TRY(document->head()->append_child(title_element));

        auto title_text = DOM::Text::create(document, move(title));
        TRY(title_element->append_child(*title_text));
        return {};
    };

    // NB: The Content-Security-Policy of the response applies to document, but must not block the user agent's own
    //     styles. So set these declarations directly, not through a style element or attribute.
    set_inline_style_declarations(*document->document_element(), u"background-color: #222;"sv);

    auto url_string = document->url().to_string();
    auto url_utf16 = utf16_string_from_url_ascii(url_string);
    GC::Ptr<HTML::HTMLImageElement> image_element;
    if (type.is_image()) {
        auto img_element = TRY(DOM::create_element(document, HTML::TagNames::img, Namespace::HTML));
        image_element = as<HTML::HTMLImageElement>(*img_element);
        // Auto margins center an image that fits and keep overflow reachable from the top-left corner.
        set_inline_style_declarations(*document->body(), u"display: flex; min-height: 100vh; margin: 0;"sv);
        set_inline_style_declarations(img_element, u"flex: none; max-width: 100vw; max-height: 100vh; margin: auto; background-color: hsl(0, 0%, 90%);"sv);
        img_element->set_attribute_value(HTML::AttributeNames::src, url_utf16);
        TRY(document->body()->append_child(img_element));
        TRY(insert_title(document, url_string));

    } else {
        VERIFY(type.is_audio_or_video());
        // An application/ogg resource may contain video as well as audio.
        auto is_audio = type.type() == "audio"sv;
        auto media_element = TRY(DOM::create_element(document, is_audio ? HTML::TagNames::audio : HTML::TagNames::video, Namespace::HTML));
        if (is_audio) {
            // NB: An audio element has no natural height, so insets would stretch it to the height of the viewport.
            set_inline_style_declarations(*document->body(), u"display: flex; min-height: 100vh; margin: 0;"sv);
            set_inline_style_declarations(media_element, u"flex: none; max-width: 100vw; margin: auto;"sv);
        } else {
            set_inline_style_declarations(media_element, u"position: absolute; inset: 0; max-width: 100vw; max-height: 100vh; margin: auto;"sv);
        }
        media_element->set_attribute_value(HTML::AttributeNames::src, url_utf16);
        media_element->set_attribute_value(HTML::AttributeNames::autoplay, Utf16String {});
        media_element->set_attribute_value(HTML::AttributeNames::controls, Utf16String {});
        TRY(document->body()->append_child(media_element));
        TRY(insert_title(document, url_string));
    }

    // 7. Process link headers given document, navigationParams's response, and "media".
    // AD-HOC: document has no navigable until it is activated, so media queries would be evaluated against an empty
    //         viewport. Process the link headers in a networking task instead, which runs once document is fully active
    //         and before the task that step 8 queues when the body has been read.
    HTML::queue_global_task(HTML::Task::Source::Networking, document->relevant_settings_object(), GC::create_function(GC::Heap::the(), GC::captures(document, navigation_params.response->header_list(), navigation_params.response->url().value()), [](auto& document, auto& response_header_list, auto& url) {
        HTML::HTMLLinkElement::process_link_headers(document, response_header_list, url, HTML::HTMLLinkElement::LinkHeaderPhase::Media);
    }));

    // 8. Act as if the user agent had stopped parsing document.
    // FIXME: We should not need to force the media file to load before saying that parsing has completed!
    //        However, if we don't, then we get stuck in HTMLParser::the_end() waiting for the media file to load, which
    //        never happens.
    auto stop_parsing = GC::create_function(GC::Heap::the(), GC::captures(document), [](auto& document) { HTML::HTMLParser::the_end(document, nullptr); });
    if (image_element) {
        // INTEROP: All major engines present the image from the response that was navigated to rather than fetching it
        //          again. A second fetch would be subject to the Content-Security-Policy of that same response.
        image_element->set_resource_from_navigation_response(HTML::SharedResourceRequest::create_from_image_response_body(document, document->url(), *navigation_params.response->body(), false, stop_parsing));
    } else {
        navigation_params.response->body()->fully_read(
            document->relevant_settings_object(),
            GC::create_function(GC::Heap::the(), GC::captures(stop_parsing), [](auto& stop_parsing, ByteBuffer) { stop_parsing->function()(); }),
            GC::create_function(GC::Heap::the(), [](Streams::StreamError) { }),
            GC::Ref { document->relevant_settings_object() });
    }

    // 9. Return document.
    return {};

    // The element host element to create for the media is the element given in the table below in the second cell of
    // the row whose first cell describes the media. The appropriate attribute to set is the one given by the third cell
    // in that same row.
    // Type of media | Element for the media | Appropriate attribute
    // -------------------------------------------------------------
    // Image         | img                   | src
    // Video         | video                 | src
    // Audio         | audio                 | src

    // Before any script execution occurs, the user agent must wait for scripts may run for the newly-created document to
    // be true for the Document.
}

// https://html.spec.whatwg.org/multipage/document-lifecycle.html#read-ua-inline
// NB: Steps 1 to 4 ran when navigationParams was created. The bundled pdf.js viewer renders the PDF response.
static void load_pdf_document(GC::Ref<DOM::Document> document, GC::Ref<Fetch::Infrastructure::ResponseView> pdf_response)
{
    static NeverDestroyed<ByteBuffer> viewer_bytes { MUST(Core::Resource::load_from_uri("resource://ladybird/pdfjs/web/viewer.html"sv))->clone_data() };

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
        auto parser = HTML::HTMLParser::create_with_uncertain_encoding(document, *viewer_bytes);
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

GC::Ref<HTML::PendingDocument> load_pdf_viewer(GC::Ref<HTML::NavigationParams> navigation_params, GC::Ref<Fetch::Infrastructure::ResponseView> pdf_response)
{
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
        return true;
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
            load_media_document(document, navigation_params, type).release_value_but_fixme_should_propagate_errors();
        }));

    case HTML::DocumentLoadingAlgorithm::PDF:
        VERIFY_NOT_REACHED();
    }
    VERIFY_NOT_REACHED();
}

}
