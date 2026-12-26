/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/String.h>
#include <LibGfx/Forward.h>
#include <LibWebCommon/Export.h>

namespace Web {

// The largest width or height of a screenshot.
static constexpr int maximum_screenshot_dimension = 16384;

// Encode a PNG, or a JPEG if a quality was given, for WebDriver BiDi and WebExtensions.
WEBCOMMON_API ErrorOr<String> encode_screenshot_as_base64(Gfx::Bitmap const&, Optional<u8> jpeg_quality);

}
