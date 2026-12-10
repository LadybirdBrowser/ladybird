/*
 * Copyright (c) 2022-2024, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <LibCompositing/Types.h>
#include <LibGfx/Rect.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/WebDriver/Error.h>

namespace Web::WebDriver {

// Answers with the region that the Browser draws the canvas from, relative to the part of the framebuffer it is handed.
using DrawBoundingBoxCallback = Function<void(ErrorOr<Gfx::IntRect, WebDriver::Error>)>;

WEB_API void draw_bounding_box_from_the_framebuffer(HTML::BrowsingContext&, Gfx::IntRect, Compositing::ScreenshotRequestId, DrawBoundingBoxCallback&&);

}
