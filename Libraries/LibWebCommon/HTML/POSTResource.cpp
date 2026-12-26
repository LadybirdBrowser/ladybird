/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/StringBuilder.h>
#include <LibWebCommon/HTML/POSTResource.h>

namespace Web::HTML {

String request_content_type_header_value(POSTResource const& post_resource)
{
    auto request_content_type = [&]() {
        switch (post_resource.request_content_type) {
        case POSTResource::RequestContentType::ApplicationXWWWFormUrlencoded:
            return "application/x-www-form-urlencoded"sv;
        case POSTResource::RequestContentType::MultipartFormData:
            return "multipart/form-data"sv;
        case POSTResource::RequestContentType::TextPlain:
            return "text/plain"sv;
        default:
            VERIFY_NOT_REACHED();
        }
    }();

    StringBuilder builder;
    builder.append(request_content_type);
    for (auto const& directive : post_resource.request_content_type_directives)
        builder.appendff("; {}={}", directive.type, directive.value);
    return builder.to_string_without_validation();
}

}
