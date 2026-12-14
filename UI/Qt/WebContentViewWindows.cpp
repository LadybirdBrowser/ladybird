/*
 * Copyright (c) 2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Time.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/SharedImageBuffer.h>
#include <UI/Qt/FloatingSurfaceLayer.h>
#include <UI/Qt/HubConnection.h>
#include <UI/Qt/WebContentView.h>

#include <QChildEvent>

#include <AK/Windows.h>
#include <d3d11_1.h>

#include <wrl/client.h>

namespace Ladybird {

using Microsoft::WRL::ComPtr;

namespace {

struct ReadbackDevice {
    ComPtr<ID3D11Device1> device;
    ComPtr<ID3D11DeviceContext> context;
};

Optional<ReadbackDevice> create_readback_device()
{
    ComPtr<ID3D11Device> device;
    ReadbackDevice readback;
    auto hr = D3D11CreateDevice(nullptr, D3D_DRIVER_TYPE_HARDWARE, nullptr, 0, nullptr, 0, D3D11_SDK_VERSION, &device, nullptr, &readback.context);
    if (SUCCEEDED(hr))
        hr = device.As(&readback.device);
    if (FAILED(hr)) {
        dbgln("Unable to create a Direct3D device to read frames back with: {}", Error::from_windows_error(hr));
        return {};
    }
    return readback;
}

ReadbackDevice const* readback_device()
{
    static Optional<ReadbackDevice> s_device;
    static Optional<MonotonicTime> s_last_attempt;
    // A GPU reset removes the device, so frames are read back with a new one.
    if (s_device.has_value() && FAILED(s_device.value().device->GetDeviceRemovedReason()))
        s_device.clear();
    // The GPU may not be ready yet, so a failed attempt waits a while before the next.
    auto now = MonotonicTime::now();
    if (!s_device.has_value() && (!s_last_attempt.has_value() || now - s_last_attempt.value() >= AK::Duration::from_seconds(1))) {
        auto is_first_attempt = !s_last_attempt.has_value();
        s_last_attempt = now;
        s_device = create_readback_device();
        // Frames that can never be read back are shared in CPU memory instead.
        if (!s_device.has_value() && is_first_attempt)
            HubConnection::the().async_notify_compositor_gpu_presentation_unavailable();
    }
    return s_device.has_value() ? &s_device.value() : nullptr;
}

// The textures that frames are shared in hold RGBA, and Qt paints a bitmap as BGRx.
ErrorOr<NonnullRefPtr<Gfx::Bitmap>> read_frame_back(ReadbackDevice const& readback, Gfx::WindowsD3DHandle const& handle)
{
    ComPtr<ID3D11Texture2D> texture;
    if (auto hr = readback.device->OpenSharedResource1(handle.shared_handle.native(), IID_PPV_ARGS(&texture)); FAILED(hr)) {
        // The Compositor then shares frames in CPU memory instead, unless the device is only gone for a GPU reset.
        if (SUCCEEDED(readback.device->GetDeviceRemovedReason()))
            HubConnection::the().async_notify_compositor_gpu_presentation_unavailable();
        return Error::from_windows_error(hr);
    }

    D3D11_TEXTURE2D_DESC description {};
    texture->GetDesc(&description);
    description.MipLevels = 1;
    description.ArraySize = 1;
    description.SampleDesc = { 1, 0 };
    description.Usage = D3D11_USAGE_STAGING;
    description.BindFlags = 0;
    description.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    description.MiscFlags = 0;
    ComPtr<ID3D11Texture2D> staging_texture;
    if (auto hr = readback.device->CreateTexture2D(&description, nullptr, &staging_texture); FAILED(hr))
        return Error::from_windows_error(hr);
    readback.context->CopyResource(staging_texture.Get(), texture.Get());

    D3D11_MAPPED_SUBRESOURCE mapped {};
    if (auto hr = readback.context->Map(staging_texture.Get(), 0, D3D11_MAP_READ, 0, &mapped); FAILED(hr))
        return Error::from_windows_error(hr);
    ScopeGuard unmap = [&] { readback.context->Unmap(staging_texture.Get(), 0); };

    auto bitmap = TRY(Gfx::Bitmap::create(Gfx::BitmapFormat::BGRx8888, { description.Width, description.Height }));
    for (UINT y = 0; y < description.Height; ++y) {
        auto const* source = reinterpret_cast<u32 const*>(static_cast<u8 const*>(mapped.pData) + y * mapped.RowPitch);
        auto* destination = bitmap->scanline(y);
        for (UINT x = 0; x < description.Width; ++x) {
            auto pixel = source[x];
            destination[x] = (pixel & 0xff00ff00) | ((pixel & 0xff) << 16) | ((pixel >> 16) & 0xff);
        }
    }
    return bitmap;
}

}

// While the page steps aside for something that Qt paints over it, Qt paints the page as well, and a frame that lives
// only in GPU memory is read back for it.
RefPtr<Gfx::Bitmap const> WebContentView::cpu_bitmap_of(Paintable const& paintable) const
{
    if (!paintable.shared_image_buffer)
        return {};
    if (auto bitmap = paintable.shared_image_buffer->bitmap_if_present())
        return bitmap;

    auto const* handle = paintable.shared_image_buffer->windows_d3d_handle();
    if (!handle)
        return {};
    if (m_frame_read_from_gpu.shared_image_buffer == paintable.shared_image_buffer)
        return m_frame_read_from_gpu.bitmap;

    auto const* readback = readback_device();
    if (!readback)
        return {};
    auto result = read_frame_back(*readback, *handle);
    if (result.is_error()) {
        dbgln("Unable to read a frame back from GPU memory: {}", result.error());
        return {};
    }
    RefPtr<Gfx::Bitmap const> bitmap = result.release_value();
    m_frame_read_from_gpu = { paintable.shared_image_buffer, bitmap };
    return bitmap;
}

// The page's window covers the view while it shows the page, so there is nothing of the frame for Qt to paint then.
RefPtr<Gfx::Bitmap const> WebContentView::cpu_bitmap_to_paint(Paintable const& paintable) const
{
    if (is_shown_by_page_host() && m_page_host->covers_widget_with_page_window())
        return {};
    return cpu_bitmap_of(paintable);
}

// A widget in a layer lies above the page's window. A layer that fills its surface with a color leaves the surface's
// children to layers of their own.
static bool has_visible_child_outside_layer(QWidget const& parent)
{
    for (auto* child : parent.children()) {
        auto* widget = qobject_cast<QWidget*>(child);
        if (!widget || widget->isWindow() || !widget->isVisible())
            continue;
        auto* layer = FloatingSurfaceLayer::of(*widget);
        if (!layer || (layer->fills_surface() && has_visible_child_outside_layer(*widget)))
            return true;
    }
    return false;
}

bool WebContentView::has_visible_child_over_page() const
{
    return has_visible_child_outside_layer(*this);
}

// Surfaces that float over the page are in layers of the window's composition tree, which lie above the page's
// window, so the page does not step aside for them.
void WebContentView::update_whether_page_is_shown_in_window_of_its_own()
{
    if (!is_shown_by_page_host())
        return;

    // Without layers, everything that floats over the page is painted by Qt, so the page is as well. Every view checks
    // again once layers become unavailable.
    [[maybe_unused]] static bool const s_watches_layer_availability = [] {
        FloatingSurfaceLayer::on_unavailable([] {
            RemoteView::for_each([](RemoteView& view) {
                static_cast<WebContentView&>(view).update_whether_page_is_shown_in_window_of_its_own();
            });
        });
        return true;
    }();
    auto shows_page_in_window_of_its_own = window()->internalWinId() != 0 && isVisible() && !has_visible_child_over_page() && FloatingSurfaceLayer::are_available();
    m_page_host->set_shows_page_in_window_of_its_own(shows_page_in_window_of_its_own);
}

void WebContentView::childEvent(QChildEvent* event)
{
    WebContentViewBase::childEvent(event);
    if (event->added() && event->child()->isWidgetType())
        event->child()->installEventFilter(this);
    if (event->removed())
        update_whether_page_is_shown_in_window_of_its_own();
}

bool WebContentView::eventFilter(QObject* watched, QEvent* event)
{
    if (watched->parent() == this && (event->type() == QEvent::Show || event->type() == QEvent::Hide))
        update_whether_page_is_shown_in_window_of_its_own();
    return WebContentViewBase::eventFilter(watched, event);
}

}
