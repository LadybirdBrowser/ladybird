/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/StringBuilder.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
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

namespace IPC {

template<>
ErrorOr<void> encode(Encoder& encoder, Web::HTML::POSTResource::Directive const& directive)
{
    TRY(encoder.encode(directive.type));
    TRY(encoder.encode(directive.value));
    return {};
}

template<>
ErrorOr<Web::HTML::POSTResource::Directive> decode(Decoder& decoder)
{
    return Web::HTML::POSTResource::Directive {
        .type = TRY(decoder.decode<Utf16String>()),
        .value = TRY(decoder.decode<Utf16String>()),
    };
}

template<>
ErrorOr<void> encode(Encoder& encoder, Web::HTML::POSTResource const& post_resource)
{
    TRY(encoder.encode(post_resource.request_body));
    TRY(encoder.encode(post_resource.request_content_type));
    TRY(encoder.encode(post_resource.request_content_type_directives));
    return {};
}

template<>
ErrorOr<Web::HTML::POSTResource> decode(Decoder& decoder)
{
    return Web::HTML::POSTResource {
        .request_body = TRY(decoder.decode<Optional<ByteBuffer>>()),
        .request_content_type = TRY(decoder.decode<Web::HTML::POSTResource::RequestContentType>()),
        .request_content_type_directives = TRY(decoder.decode<Vector<Web::HTML::POSTResource::Directive>>()),
    };
}

}
