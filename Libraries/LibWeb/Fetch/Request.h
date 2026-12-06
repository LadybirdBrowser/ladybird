/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/Request.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Export.h>
#include <LibWeb/Fetch/Headers.h>
#include <LibWeb/Forward.h>

namespace Web::Fetch {

// https://fetch.spec.whatwg.org/#request-class
// Request is implemented in Bindings/Rust/src/fetch/request.rs.
class WEB_API Request final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(Request, request)

public:
    // The body is that of the request, with its stream, or null for a null body.
    [[nodiscard]] static GC::Ref<Request> create(NonnullRefPtr<Infrastructure::Request>, Headers::Guard, GC::Ref<DOM::AbortSignal>, GC::Ptr<Infrastructure::Body>);

    // https://fetch.spec.whatwg.org/#concept-request-request
    [[nodiscard]] NonnullRefPtr<Infrastructure::Request> request() const;

    // https://fetch.spec.whatwg.org/#request-signal
    [[nodiscard]] GC::Ref<DOM::AbortSignal> signal() const;

    // https://fetch.spec.whatwg.org/#concept-body-body
    [[nodiscard]] GC::Ptr<Infrastructure::Body> body() const;
};

// The request mode at the index of its value in RequestMode of Fetch/Request.idl.
Infrastructure::Request::Mode request_mode_from_idl_index(u8);

}
