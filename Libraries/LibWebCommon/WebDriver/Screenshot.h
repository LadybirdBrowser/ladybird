/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/JsonValue.h>
#include <AK/Optional.h>
#include <AK/String.h>
#include <LibGfx/Forward.h>
#include <LibGfx/Rect.h>
#include <LibWebCommon/Export.h>
#include <LibWebCommon/WebDriver/Response.h>

namespace Web::WebDriver {

// A command that takes a screenshot has the compositor hand the framebuffer to the Browser. WebContent answers the
// command with what the Browser makes of the framebuffer, which the Browser then answers the command with.
WEBCOMMON_API bool is_screenshot_command(StringView name);

// The region of the framebuffer that a screenshot of WebDriver draws onto its canvas.
WEBCOMMON_API JsonValue serialize_framebuffer_region(Gfx::IntRect);

// The size of the canvas that a screenshot of WebDriver BiDi paints the framebuffer onto, and the format it encodes the
// canvas in.
WEBCOMMON_API JsonValue serialize_framebuffer_rendering(Gfx::IntSize canvas_size, Optional<String> const& format_type, Optional<double> format_quality);

WEBCOMMON_API Response complete_screenshot_command(StringView name, Gfx::Bitmap const& framebuffer, JsonValue const& content_response);

}
