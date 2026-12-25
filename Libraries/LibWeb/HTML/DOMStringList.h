/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/RustInterface.h>

namespace Web::HTML {

class DOMStringList final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(DOMStringList, dom_string_list)
};

}
