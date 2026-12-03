/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/Response.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Export.h>
#include <LibWeb/Fetch/Headers.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/Forward.h>

namespace Web::Fetch {

// https://fetch.spec.whatwg.org/#response-class
// Response is implemented in Bindings/Rust/src/fetch/response.rs.
class Response final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(Response, response)

public:
    // https://fetch.spec.whatwg.org/#response-create
    [[nodiscard]] static GC::Ref<Response> create(GC::Ref<Infrastructure::ResponseView>, Headers::Guard);

    // https://fetch.spec.whatwg.org/#concept-response-response
    [[nodiscard]] GC::Ref<Infrastructure::ResponseView> response() const;

    // https://fetch.spec.whatwg.org/#dom-response-ok
    [[nodiscard]] bool ok() const;

    // https://fetch.spec.whatwg.org/#dom-body-arraybuffer
    void array_buffer(GC::Ref<WebIDL::Promise>) const;
};

}
