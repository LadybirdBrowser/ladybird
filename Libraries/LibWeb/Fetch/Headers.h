/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashMap.h>
#include <AK/String.h>
#include <AK/Variant.h>
#include <AK/Vector.h>
#include <LibGC/Ptr.h>
#include <LibHTTP/HeaderList.h>
#include <LibWeb/Bindings/Headers.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/WebIDL/ExceptionOr.h>

namespace Web::Fetch {

using HeadersInit = Variant<Vector<Vector<String>>, OrderedHashMap<String, String>>;

// https://fetch.spec.whatwg.org/#headers-class
// Headers is implemented in Bindings/Rust/src/fetch/headers.rs.
class Headers final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(Headers, headers)

public:
    // https://fetch.spec.whatwg.org/#headers-guard
    enum class Guard : u8 {
        Immutable,
        Request,
        RequestNoCORS,
        Response,
        None,
    };

    // A new Headers object whose header list is the header list and whose guard is the guard.
    [[nodiscard]] static GC::Ref<Headers> create(NonnullRefPtr<HTTP::HeaderList>, Guard);

    [[nodiscard]] NonnullRefPtr<HTTP::HeaderList> header_list() const;

    [[nodiscard]] Guard guard() const;
    void set_guard(Guard);

    // https://fetch.spec.whatwg.org/#concept-headers-fill
    WebIDL::ExceptionOr<void> fill(HeadersInit const&);
    // https://fetch.spec.whatwg.org/#concept-headers-append
    WebIDL::ExceptionOr<void> append(HTTP::Header const&);
};

}
