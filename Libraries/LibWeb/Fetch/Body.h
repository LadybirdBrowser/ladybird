/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Forward.h>
#include <AK/HashMap.h>
#include <AK/Optional.h>
#include <AK/RefPtr.h>
#include <AK/String.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Forward.h>

namespace Web::Fetch {

struct MultiPartFormDataHeader {
    Optional<String> name;
    Optional<String> filename;
    Optional<String> content_type;
};

struct ContentDispositionHeader {
    String type;
    OrderedHashMap<String, String> parameters;
};

struct MultipartParsingError {
    String message;
};

template<typename T>
using MultipartParsingErrorOr = ErrorOr<T, MultipartParsingError>;

// What consuming a body converts its bytes to, which a member of the Body interface mixin picks.
enum class ConsumeBodyType : u8 {
    ArrayBuffer,
    Blob,
    Bytes,
    FormData,
    JSON,
    Text,
};

// https://fetch.spec.whatwg.org/#concept-body-consume-body
// NB: The object is given as its body and as the request or the response whose header list gives its MIME type.
void consume_body(GC::Ref<WebIDL::Promise>, GC::Ptr<Infrastructure::Body>, ConsumeBodyType, RefPtr<Infrastructure::Request>, GC::Ptr<Infrastructure::ResponseView>);

[[nodiscard]] MultipartParsingErrorOr<GC::RootVector<XHR::FormDataEntry>> parse_multipart_form_data(StringView input, MimeSniff::MimeType const& mime_type);

}
