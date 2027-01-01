/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024-2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/RustInterface.h>

namespace Web::DOM {

// https://dom.spec.whatwg.org/#concept-live-range
class Range final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(Range, range)
};

}
