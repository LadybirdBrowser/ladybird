/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/HTMLVideoElement.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/PictureInPicture/PictureInPictureWindow.h>

namespace Web::PictureInPicture {

extern "C" {
// Defined in Bindings/Rust/src/picture_in_picture/picture_in_picture_window.rs.
void* web_rust_picture_in_picture_window_create(void* video, i32 width, i32 height, void* traversable);
void* web_rust_picture_in_picture_window_video(PictureInPictureWindow const*);
void* web_rust_picture_in_picture_window_traversable(PictureInPictureWindow const*);
bool web_rust_picture_in_picture_window_is_open(PictureInPictureWindow const*);
void web_rust_picture_in_picture_window_set_size(PictureInPictureWindow*, i32 width, i32 height);
void web_rust_picture_in_picture_window_close(PictureInPictureWindow*);
void web_rust_picture_in_picture_window_fire_resize_event(PictureInPictureWindow*);
}

GC::Ref<PictureInPictureWindow> PictureInPictureWindow::create(HTML::HTMLVideoElement& video, Gfx::IntSize size, HTML::LocalTraversableNavigable& traversable)
{
    auto* window = web_rust_picture_in_picture_window_create(static_cast<GC::Cell*>(&video), size.width(), size.height(), static_cast<GC::Cell*>(&traversable));
    return GC::Ref { *static_cast<PictureInPictureWindow*>(window) };
}

HTML::HTMLVideoElement& PictureInPictureWindow::video() const
{
    return *static_cast<HTML::HTMLVideoElement*>(static_cast<GC::Cell*>(web_rust_picture_in_picture_window_video(this)));
}

HTML::LocalTraversableNavigable& PictureInPictureWindow::traversable() const
{
    return *static_cast<HTML::LocalTraversableNavigable*>(static_cast<GC::Cell*>(web_rust_picture_in_picture_window_traversable(this)));
}

bool PictureInPictureWindow::is_open() const
{
    return web_rust_picture_in_picture_window_is_open(this);
}

void PictureInPictureWindow::set_size(Gfx::IntSize size)
{
    web_rust_picture_in_picture_window_set_size(this, size.width(), size.height());
}

void PictureInPictureWindow::close()
{
    web_rust_picture_in_picture_window_close(this);
}

void PictureInPictureWindow::fire_resize_event()
{
    web_rust_picture_in_picture_window_fire_resize_event(this);
}

}
