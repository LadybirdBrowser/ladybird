/*
 * Copyright (c) 2025-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/Bindings/OffscreenCanvas.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/canvas.html#offscreencanvas
// The C++ side of an OffscreenCanvas, which is implemented in Rust (Libraries/LibWeb/Bindings/Rust/src/html): what a
// page commits to its placeholder canvas element.
class WEB_API OffscreenCanvas final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(OffscreenCanvas, offscreen_canvas)

public:
    void commit_to_placeholder();
};

}
