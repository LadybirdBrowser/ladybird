/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Span.h>
#include <LibHTTP/Forward.h>
#include <LibWebCommon/Export.h>
#include <LibWebCommon/MimeSniff/MimeType.h>

namespace Web::HTML {

enum class DocumentLoadingAlgorithm : u8 {
    HTML,
    XML,
    Text,
    Media,
    PDF,
};

WEBCOMMON_API Optional<MimeSniff::MimeType> computed_type_of_a_navigation_response(HTTP::HeaderList const&, Optional<ReadonlyBytes> resource_header);
WEBCOMMON_API bool is_xml_type_rendered_in_a_navigable(MimeSniff::MimeType const&);
WEBCOMMON_API Optional<DocumentLoadingAlgorithm> document_loading_algorithm_for_type(MimeSniff::MimeType const&);

}
