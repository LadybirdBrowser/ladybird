/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>

namespace Web::HTML {

// The kind of virtual keyboard an editable element asks for, by the keywords of the inputmode attribute.
// https://html.spec.whatwg.org/multipage/interaction.html#input-modalities:-the-inputmode-attribute
enum class InputMode : u8 {
    None,
    Text,
    Telephone,
    URL,
    Email,
    Numeric,
    Decimal,
    Search,
};

}
