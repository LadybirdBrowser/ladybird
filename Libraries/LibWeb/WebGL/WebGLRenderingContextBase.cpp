/*
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2023-2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2024, Andrew Kaster <andrew@ladybird.org>
 * Copyright (c) 2024-2025, Luke Wilde <luke@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGfx/DecodedImageFrame.h>
#include <LibWeb/HTML/DecodedImageData.h>
#include <LibWeb/HTML/HTMLImageElement.h>
#include <LibWeb/HTML/WindowOrWorkerGlobalScope.h>

namespace Web::WebGL {

extern "C" {

// What the Rust implementation asks of LibWeb, declared in Bindings/Rust/src/web_gl/canvas.rs.
bool web_webgl_expose_experimental_interfaces();
Gfx::DecodedImageFrame* web_webgl_texture_image_frame(HTML::HTMLImageElement*, bool premultiply_alpha);
}

bool web_webgl_expose_experimental_interfaces()
{
    return HTML::expose_experimental_interfaces();
}

// The frame that a texture upload from an image takes, allocated with new, or null.
Gfx::DecodedImageFrame* web_webgl_texture_image_frame(HTML::HTMLImageElement* image, bool premultiply_alpha)
{
    // FIXME: If source is null then an INVALID_VALUE error is generated.
    // NB: The frame of an animated image that the Compositor moves through has another id than this one.
    auto frame = HTML::shown_image_of(*image)->default_frame(HTML::up_to_date_vector_image_color_scheme_of(*image), {}, premultiply_alpha);
    // FIXME: Respect unpackColorSpace
    if (!frame.has_value())
        return nullptr;
    return new Gfx::DecodedImageFrame { frame.release_value() };
}

}
