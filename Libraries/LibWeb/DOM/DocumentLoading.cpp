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
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentLoading.h>
#include <LibWeb/HTML/NavigationParams.h>

namespace Web {

extern "C" {

// Defined in Bindings/Rust/src/dom/document_loading.rs.
void web_dom_load_document(DOM::Document&, HTML::NavigationParams const&, HTML::DocumentLoadingAlgorithm, FlatPtr type);
void web_dom_load_pdf_document(DOM::Document&, Fetch::Infrastructure::ResponseView&, ReadonlyBytes viewer_markup);

// Called by Bindings/Rust/src/dom/document_loading.rs.
void web_dom_document_set_deferred_parser_start(DOM::Document&, GC::Cell&, void (*steps)(GC::Cell*));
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

ErrorOr<GC::Ref<HTML::PendingDocument>> load_pdf_viewer(GC::Ref<HTML::NavigationParams> navigation_params, GC::Ref<Fetch::Infrastructure::ResponseView> pdf_response)
{
    if (!pdf_viewer_markup().has_value())
        pdf_viewer_markup() = TRY(Core::Resource::load_from_uri("resource://ladybird/pdfjs/web/viewer.html"sv))->clone_data();
    return HTML::PendingDocument::create(navigation_params, HTML::DocumentLoadingAlgorithm::PDF, "text/html"_utf16_fly_string, GC::create_function(GC::Heap::the(), GC::captures(pdf_response), [](auto& pdf_response, GC::Ref<DOM::Document> document, HTML::NavigationParams const&) {
        document->set_is_pdf_viewer();
        web_dom_load_pdf_document(document, pdf_response, *pdf_viewer_markup());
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
