/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// clang-format off
#include <vulkan/vulkan.h>
// clang-format on

#include <AK/NeverDestroyed.h>
#include <AK/Optional.h>
#include <LibGfx/SharedImageBuffer.h>
#include <LibGfx/VulkanContext.h>
#include <LibGfx/VulkanImage.h>
#include <UI/Qt/PageHost.h>
#include <UI/Qt/WebContentView.h>

namespace Ladybird {

// A device of our own to read frames back from GPU memory with, since the page's window has no device while it is
// hidden.
static Gfx::VulkanContext const* readback_vulkan_context()
{
    static NeverDestroyed<Optional<Gfx::VulkanContext>> context = []() -> Optional<Gfx::VulkanContext> {
        auto context = Gfx::create_vulkan_context(PageHost::presentation_gpu_device());
        if (context.is_error()) {
            dbgln("Unable to create a Vulkan context to read frames back with: {}", context.error());
            return {};
        }
        return context.release_value();
    }();
    return context->has_value() ? &context->value() : nullptr;
}

RefPtr<Gfx::Bitmap const> WebContentView::cpu_bitmap_to_paint(Paintable const& paintable) const
{
    // NB: Qt repaints this widget at every step of a resize. While the page's window covers the widget, nobody sees
    //     what it paints, and painting the frame there would be slow: from GPU memory it has to be read back, and a
    //     linear frame is mapped from memory that is slow to read.
    QRect visible_frame { 0, 0, paintable.bitmap_size.width(), paintable.bitmap_size.height() };
    visible_frame &= QRect { QPoint { 0, 0 }, size() * device_pixel_ratio() };
    if (visible_frame.isEmpty() || rect_covered_by_page_window().contains(visible_frame))
        return {};
    return cpu_bitmap_of(paintable);
}

RefPtr<Gfx::Bitmap const> WebContentView::cpu_bitmap_of(Paintable const& paintable) const
{
    if (auto bitmap = paintable.shared_image_buffer->bitmap_if_present())
        return bitmap;

    auto const* dmabuf = paintable.shared_image_buffer->linux_dmabuf_handle();
    if (!dmabuf)
        return {};
    if (m_frame_read_from_gpu.shared_image_buffer == paintable.shared_image_buffer)
        return m_frame_read_from_gpu.bitmap;

    RefPtr<Gfx::Bitmap const> bitmap;
    if (auto const* context = readback_vulkan_context()) {
        if (auto result = Gfx::read_linux_dmabuf_into_bitmap(*context, *dmabuf); result.is_error())
            dbgln("Unable to read a frame back from GPU memory: {}", result.error());
        else
            bitmap = result.release_value();
    }
    m_frame_read_from_gpu = { paintable.shared_image_buffer, bitmap };
    return bitmap;
}

QRect WebContentView::rect_covered_by_page_window() const
{
    return is_shown_by_page_host() ? m_page_host->rect_covered_by_page_window() : QRect {};
}

#ifdef LADYBIRD_HAS_WAYLAND_GPU_QUERY
void WebContentView::release_backing_store(u64 page_id, i32 bitmap_id)
{
    if (PageHost::keeps_backing_store_until_desktop_compositor_releases_it(page_id, bitmap_id))
        return;
    RemoteView::release_backing_store(page_id, bitmap_id);
}

void WebContentView::let_go_of_backing_stores()
{
    if (m_page_host)
        m_page_host->view_let_go_of_backing_stores();
}

void WebContentView::did_accept_presented_backing_store(i32, Gfx::IntRect damage_rect)
{
    m_damage_since_page_surface_showed_a_frame.unite(damage_rect);
}

bool WebContentView::show_image_over_page(ImageOverPage which, QImage const& image, QPoint position)
{
    return is_shown_by_page_host() && m_page_host->show_image_over_page(which, image, position);
}

void WebContentView::hide_image_over_page(ImageOverPage which)
{
    if (is_shown_by_page_host())
        m_page_host->hide_image_over_page(which);
}
#endif

}
