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
#include <LibCore/Resource.h>
#include <LibGC/Heap.h>
#include <LibWeb/DOM/CustomEvent.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentLoading.h>
#include <LibWeb/Fetch/Response.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/NavigationParams.h>
#include <LibWeb/HTML/Parser/HTMLParser.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/Platform/EventLoopPlugin.h>
#include <LibWeb/WebIDL/CallbackType.h>

namespace Web {

extern "C" {

// Defined in Bindings/Rust/src/dom/document_loading.rs.
void web_dom_load_document(DOM::Document&, HTML::NavigationParams const&, HTML::DocumentLoadingAlgorithm, FlatPtr type);

// Called by Bindings/Rust/src/dom/document_loading.rs.
void web_dom_document_set_deferred_parser_start(DOM::Document&, GC::Cell&, void (*steps)(GC::Cell*));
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

void web_dom_document_set_deferred_parser_start(DOM::Document& document, GC::Cell& cell, void (*steps)(GC::Cell*))
{
    document.set_deferred_parser_start(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { cell }, steps), [](auto& cell, auto& steps) {
        steps(cell.ptr());
    }));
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

// NB: Returns the pending document and the loading steps that run at activation.
GC::Ref<HTML::PendingDocument> load_document(GC::Ref<HTML::NavigationParams> navigation_params, HTML::DocumentLoadingAlgorithm algorithm, MimeSniff::MimeType const& type)
{
    VERIFY(navigation_params->response->body());
    return HTML::PendingDocument::create(navigation_params, algorithm, Utf16FlyString::from_utf8(type.essence()), GC::create_function(GC::Heap::the(), GC::captures(algorithm, type), [](auto& algorithm, auto& type, GC::Ref<DOM::Document> document, HTML::NavigationParams const& navigation_params) {
        web_dom_load_document(document, navigation_params, algorithm, Utf16String::from_utf8(type.serialized()).into_raw());
    }));
}

}
