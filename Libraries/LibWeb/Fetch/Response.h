/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Export.h>
#include <LibWeb/Fetch/Headers.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/Bindings/Response.h>

namespace Web::Fetch {

// https://fetch.spec.whatwg.org/#response-class
// Response is implemented in Bindings/Rust/src/fetch/response.rs.
class WEB_API Response final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(Response, response)

public:
    // https://fetch.spec.whatwg.org/#response-create
    [[nodiscard]] static GC::Ref<Response> create(GC::Ref<Infrastructure::ResponseView>, Headers::Guard);

    // https://fetch.spec.whatwg.org/#concept-response-response
    [[nodiscard]] GC::Ref<Infrastructure::ResponseView> response() const;
};

}
