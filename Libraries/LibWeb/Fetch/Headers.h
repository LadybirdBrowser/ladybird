/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/Headers.h>
#include <LibWeb/Bindings/RustInterface.h>

namespace Web::Fetch {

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
};

}
