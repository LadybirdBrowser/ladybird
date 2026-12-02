/*
 * Copyright (c) 2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Heap.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/UserNavigationInvolvement.h>
#include <LibWebCommon/HTML/DocumentLoading.h>

namespace Web {

enum class XMLScriptingSupport;

StringView determine_xml_encoding(ReadonlyBytes, Optional<StringView> content_encoding);
bool build_xml_document(DOM::Document& document, ByteBuffer const& data, Optional<StringView> content_encoding, XMLScriptingSupport);
GC::Ref<HTML::DocumentToCreate> load_document(GC::Ref<HTML::NavigationParams> navigation_params, HTML::DocumentLoadingAlgorithm algorithm, MimeSniff::MimeType const& type);
bool can_load_document_with_type(MimeSniff::MimeType const&);

GC::Ref<HTML::DocumentToCreate> load_pdf_viewer(GC::Ref<HTML::NavigationParams>, GC::Ref<Fetch::Infrastructure::ResponseView>);

// https://html.spec.whatwg.org/multipage/document-lifecycle.html#read-ua-inline
// Steps 5 to 8, using the inline document's navigation params from the UI process.
template<typename MutateDocument>
GC::Ref<DOM::Document> create_document_for_inline_content(HTML::NavigationParams const& navigation_params, MutateDocument mutate_document)
{
    // 5. Let document be the result of creating and initializing a Document object given "html", "text/html", and navigationParams.
    auto document = DOM::Document::create_and_initialize(DOM::Document::Type::HTML, "text/html"_utf16_fly_string, navigation_params).release_value_but_fixme_should_propagate_errors();

    // 6. Either associate document with a custom rendering that is not rendered using the normal Document rendering
    //    rules, or mutate document until it represents the content the user agent wants to render.
    document->set_ready_to_run_scripts();
    mutate_document(*document);

    // FIXME: 7. Act as if the user agent had stopped parsing document.
    // We currently do this in the caller instead, to avoid deadlocks.

    // 8. Return document.
    return document;
}

}
