/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Ptr.h>
#include <LibGfx/Size.h>
#include <LibWeb/Bindings/PictureInPictureWindow.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Forward.h>

namespace Web::PictureInPicture {

// https://w3c.github.io/picture-in-picture/#interface-picture-in-picture-window
class PictureInPictureWindow final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(PictureInPictureWindow, picture_in_picture_window)

public:
    [[nodiscard]] static GC::Ref<PictureInPictureWindow> create(HTML::HTMLVideoElement&, Gfx::IntSize, HTML::LocalTraversableNavigable&);

    HTML::HTMLVideoElement& video() const;
    HTML::LocalTraversableNavigable& traversable() const;

    bool is_open() const;
    void set_size(Gfx::IntSize);
    void close();
    void fire_resize_event();
};

}
