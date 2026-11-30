/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/Optional.h>
#include <AK/String.h>
#include <AK/Utf16String.h>
#include <AK/Variant.h>
#include <AK/Vector.h>
#include <LibGC/Forward.h>
#include <LibIPC/Forward.h>
#include <LibWebCommon/Export.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#post-resource
struct POSTResource {
    // https://html.spec.whatwg.org/multipage/browsing-the-web.html#post-resource-request-body
    // A request body, a byte sequence or failure.
    // FIXME: Change type to hold failure state.
    Optional<ByteBuffer> request_body;

    enum class RequestContentType {
        ApplicationXWWWFormUrlencoded,
        MultipartFormData,
        TextPlain,
    };

    // https://html.spec.whatwg.org/multipage/browsing-the-web.html#post-resource-request-content-type
    // A request content-type, which is `application/x-www-form-urlencoded`, `multipart/form-data`, or `text/plain`.
    RequestContentType request_content_type {};

    struct Directive {
        Utf16String type;
        Utf16String value;

        bool operator==(Directive const&) const = default;
    };
    Vector<Directive> request_content_type_directives {};

    bool operator==(POSTResource const&) const = default;
};

using DocumentResource = Variant<Empty, Utf16String, POSTResource>;

// The `Content-Type` of a request whose body is the POST resource's request body.
WEBCOMMON_API String request_content_type_header_value(POSTResource const&);

}

namespace IPC {

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::HTML::POSTResource::Directive const&);

template<>
WEBCOMMON_API ErrorOr<Web::HTML::POSTResource::Directive> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::HTML::POSTResource const&);

template<>
WEBCOMMON_API ErrorOr<Web::HTML::POSTResource> decode(Decoder&);

}

GC_UNTRACED_CAPTURE(Web::HTML::POSTResource);
