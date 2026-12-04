/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/HTMLVideoElement.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/PictureInPicture/PictureInPictureWindow.h>

namespace Web::PictureInPicture {

GC_DEFINE_ALLOCATOR(PictureInPictureWindow);

GC::Ref<PictureInPictureWindow> PictureInPictureWindow::create(HTML::HTMLVideoElement& video, Gfx::IntSize size, HTML::LocalTraversableNavigable& traversable)
{
    return GC::Heap::the().allocate<PictureInPictureWindow>(video, size, traversable);
}

// When instantiated, an instance of PictureInPictureWindow has its state set to opened.
PictureInPictureWindow::PictureInPictureWindow(HTML::HTMLVideoElement& video, Gfx::IntSize size, HTML::LocalTraversableNavigable& traversable)
    : m_video(video)
    , m_traversable(traversable)
    , m_size(size)
{
}

PictureInPictureWindow::~PictureInPictureWindow() = default;

void PictureInPictureWindow::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_video);
    visitor.visit(m_traversable);
}

GC::Ptr<Bindings::Wrappable> PictureInPictureWindow::relevant_global_impl() const
{
    return m_video->document().window();
}

// https://w3c.github.io/picture-in-picture/#close-window-algorithm
void PictureInPictureWindow::close()
{
    // When the close window algorithm with an instance of PictureInPictureWindow is invoked, its state is set to
    // closed.
    m_state = State::Closed;
}

// The state and the size of a Picture-in-Picture window, as Bindings/Rust/src/picture_in_picture/picture_in_picture_window.rs
// reads them.
struct PictureInPictureWindowSize {
    bool is_open;
    i32 width;
    i32 height;
};
static_assert(sizeof(PictureInPictureWindowSize) == 12);
static_assert(offsetof(PictureInPictureWindowSize, width) == 4);
static_assert(offsetof(PictureInPictureWindowSize, height) == 8);

extern "C" {

WEB_API PictureInPictureWindowSize web_picture_in_picture_window_size(PictureInPictureWindow const*);

PictureInPictureWindowSize web_picture_in_picture_window_size(PictureInPictureWindow const* window)
{
    return { window->is_open(), window->size().width(), window->size().height() };
}
}

}
