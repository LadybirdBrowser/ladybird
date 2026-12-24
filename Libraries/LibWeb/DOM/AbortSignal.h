/*
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2024, Tim Ledbetter <timledbetter@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Export.h>

namespace Web::DOM {

class WEB_API AbortSignal final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(AbortSignal, abort_signal)
};

}
