/*
 * Copyright (c) 2024, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Types.h>
#include <LibGfx/Size.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/PixelUnits.h>

namespace Web::HTML {

struct PictureInPictureWindowHints {
    // The navigable whose active document requests the window for one of its videos.
    CrossProcessId navigable_id;
    Gfx::IntSize video_size;
};

struct WebViewHints {
    bool popup = false;
    Optional<PictureInPictureWindowHints> picture_in_picture_window;
    Optional<DevicePixels> width;
    Optional<DevicePixels> height;
    Optional<DevicePixels> screen_x;
    Optional<DevicePixels> screen_y;
};

}

#include <LibWebCommon/HTML/WebViewHintsCodecs.h>
