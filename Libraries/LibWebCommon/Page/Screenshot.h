/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/String.h>
#include <LibGfx/Forward.h>
#include <LibGfx/Rect.h>
#include <LibWebCommon/Export.h>

namespace Web {

// The largest width or height of a screenshot.
static constexpr int maximum_screenshot_dimension = 16384;

// Limit the size of an extension's tab image both before and after scaling.
static constexpr int maximum_tab_capture_pixels = 16 * 1024 * 1024;

WEBCOMMON_API ErrorOr<NonnullRefPtr<Gfx::Bitmap>> scale_screenshot(Gfx::Bitmap const&, Gfx::IntSize, Optional<Gfx::IntRect> clip = {});

// Encode a PNG, or a JPEG if a quality was given, for WebDriver BiDi and WebExtensions.
WEBCOMMON_API ErrorOr<String> encode_screenshot_as_base64(Gfx::Bitmap const&, Optional<u8> jpeg_quality);

}
