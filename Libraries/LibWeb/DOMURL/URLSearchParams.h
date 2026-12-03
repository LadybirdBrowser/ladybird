/*
 * Copyright (c) 2021, Idan Horowitz <idan.horowitz@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/URLSearchParams.h>
#include <LibWeb/Export.h>

namespace Web::DOMURL {

class WEB_API URLSearchParams final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(URLSearchParams, url_search_params)

public:
    String serialize_to_byte_string() const;
};

}
