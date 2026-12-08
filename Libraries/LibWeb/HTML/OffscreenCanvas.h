/*
 * Copyright (c) 2025-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGfx/DecodedImageFrame.h>
#include <LibWeb/Bindings/OffscreenCanvas.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Compositor/CompositorHost.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/WebIDL/Types.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/canvas.html#offscreencanvas
// The C++ side of an OffscreenCanvas, which is implemented in Rust (Libraries/LibWeb/Bindings/Rust/src/html): what
// transferControlToOffscreen() creates, what createImageBitmap() reads, and what a page commits to its placeholder
// canvas element.
class WEB_API OffscreenCanvas final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(OffscreenCanvas, offscreen_canvas)

public:
    // A new OffscreenCanvas of the realm of the call, whose placeholder canvas element the link names, if it has one.
    static GC::Ref<OffscreenCanvas> create(WebIDL::UnsignedLongLong width, WebIDL::UnsignedLongLong height, Optional<Compositor::PlaceholderCanvasLink>);

    WebIDL::UnsignedLongLong width() const;
    WebIDL::UnsignedLongLong height() const;

    // https://html.spec.whatwg.org/multipage/canvas.html#concept-canvas-origin-clean
    bool is_origin_clean() const;

    // The bitmap in the color space of its context.
    Optional<Gfx::DecodedImageFrame> get_frame_from_surface();

    void commit_to_placeholder();
};

}
