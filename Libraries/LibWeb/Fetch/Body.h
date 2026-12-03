/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Forward.h>
#include <AK/RefPtr.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Forward.h>

namespace Web::Fetch {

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

}
