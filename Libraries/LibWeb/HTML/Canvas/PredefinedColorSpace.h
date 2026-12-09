/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/StdLibExtras.h>
#include <LibWeb/Export.h>
#include <LibWebCommon/Bindings/PredefinedColorSpace.h>

namespace Web::HTML {

// The predefined color space whose underlying value the Rust implementation passes.
WEB_API Bindings::PredefinedColorSpace predefined_color_space_from_underlying(u8);

}
