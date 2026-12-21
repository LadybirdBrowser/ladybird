/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Utf16View.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibGfx/Forward.h>
#include <LibGfx/Size.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/PixelUnits.h>

namespace Web::HTML {

class CanvasHost {
public:
    virtual ~CanvasHost() = default;

    virtual Gfx::IntSize bitmap_size_for_canvas() const = 0;

    virtual Page& canvas_page() = 0;
    virtual DOM::EventTarget& canvas_event_target() = 0;
    virtual EnvironmentSettingsObject& canvas_relevant_settings_object() const = 0;

    virtual void did_change_canvas_content() { }
    virtual void did_create_canvas_backing_storage() { }

    virtual CSS::FontComputer& canvas_font_computer() = 0;
    virtual CSS::ComputationContext canvas_font_computation_context() = 0;
    virtual CSS::ColorResolutionStyle canvas_color_resolution_style() = 0;
    virtual CSSPixelRect canvas_viewport_rect() const = 0;
};

}
