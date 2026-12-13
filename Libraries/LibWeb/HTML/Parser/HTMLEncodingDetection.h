/*
 * Copyright (c) 2021, Max Wipfli <mail@maxwipfli.ch>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/Parser/RustFFI.h>

namespace Web::HTML {

enum class EncodingConfidence : u8 {
    Tentative,
    Certain,
    Irrelevant,
};

Optional<StringView> run_prescan_byte_stream_algorithm(ReadonlyBytes input);

}
