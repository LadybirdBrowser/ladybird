/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibHTTP/HeaderList.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/MIME.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/NoSniff.h>
#include <LibWebCommon/HTML/DocumentLoading.h>
#include <LibWebCommon/MimeSniff/Resource.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#loading-a-document
Optional<MimeSniff::MimeType> computed_type_of_a_navigation_response(StringView response_url_scheme, HTTP::HeaderList const& header_list, Optional<ReadonlyBytes> resource_header)
{
    // 1. Let type be the computed type of navigationParams's response.
    MimeSniff::SniffingConfiguration configuration {
        .sniffing_context = MimeSniff::SniffingContext::Browsing,
        .scheme = response_url_scheme,
        .supplied_type = Fetch::Infrastructure::extract_mime_type(header_list),
        // AD-HOC: The spec does not set this flag from a header, see https://github.com/whatwg/mimesniff/issues/98
        .no_sniff = Fetch::Infrastructure::determine_nosniff(header_list),
    };
    if (!resource_header.has_value())
        return MimeSniff::Resource::sniff_without_resource_header(move(configuration));
    return MimeSniff::Resource::sniff(*resource_header, move(configuration));
}

// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#domparsersupportedtype
static bool is_xml_type_rendered_in_a_navigable(MimeSniff::MimeType const& type)
{
    // NB: Which XML MIME types are rendered is up to the user agent. These are the ones that DOMParser supports.
    return type.essence().is_one_of(
        "application/xhtml+xml"sv,
        "application/xml"sv,
        "image/svg+xml"sv,
        "text/xml"sv);
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#loading-a-document
Optional<DocumentLoadingAlgorithm> document_loading_algorithm_for_type(MimeSniff::MimeType const& type)
{
    // 2. If the user agent has been configured to process resources of the given type using some mechanism other than
    //    rendering the content in a navigable, then skip this step.
    //    Otherwise, if the type is one of the following types:

    // -> an HTML MIME type
    if (type.is_html())
        return DocumentLoadingAlgorithm::HTML;

    // -> an XML MIME type that is not an explicitly supported XML MIME type
    // NB: Other XML MIME types are downloaded, including those that are also image, audio or video types.
    if (type.is_xml()) {
        if (is_xml_type_rendered_in_a_navigable(type))
            return DocumentLoadingAlgorithm::XML;
        return {};
    }

    // -> a JavaScript MIME type
    // -> a JSON MIME type that is not an explicitly supported JSON MIME type
    // -> "text/css"
    // -> "text/plain"
    // -> "text/vtt"
    if (type.is_javascript()
        || type.is_json()
        || type.essence() == "text/css"_string
        || type.essence() == "text/plain"_string
        || type.essence() == "text/vtt"_string) {
        return DocumentLoadingAlgorithm::Text;
    }

    // -> "multipart/x-mixed-replace"
    if (type.essence() == "multipart/x-mixed-replace"_string) {
        // FIXME: Return the result of loading a multipart/x-mixed-replace document, given navigationParams,
        //        sourceSnapshotParams, and initiatorOrigin.
    }

    // -> a supported image, video, or audio type
    if (type.is_image()
        || type.is_audio_or_video()) {
        return DocumentLoadingAlgorithm::Media;
    }

    // -> "application/pdf"
    // -> "text/pdf"
    if (type.essence() == "application/pdf"_string
        || type.essence() == "text/pdf"_string) {
        return DocumentLoadingAlgorithm::PDF;
    }

    // Otherwise, proceed onward.
    return {};
}

}
