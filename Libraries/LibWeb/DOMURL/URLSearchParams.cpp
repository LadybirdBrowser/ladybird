/*
 * Copyright (c) 2021, Idan Horowitz <idan.horowitz@serenityos.org>
 * Copyright (c) 2023-2025, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOMURL/URLSearchParams.h>

namespace Web::DOMURL {

extern "C" {

// Defined in Bindings/Rust/src/domurl/exports.rs.
void web_url_search_params_serialize(void* cell, void* ctx, void (*on_complete)(void*, u8 const*, size_t));
}

String URLSearchParams::serialize_to_byte_string() const
{
    String serialization;
    web_url_search_params_serialize(const_cast<URLSearchParams*>(this), &serialization, [](void* ctx, u8 const* data, size_t length) {
        *static_cast<String*>(ctx) = String::from_ascii_without_validation({ data, length });
    });
    return serialization;
}

}
