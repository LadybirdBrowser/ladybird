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

// The textures that frames are shared in hold RGBA or BGRA, and the view paints a bitmap as BGRx.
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

    auto holds_bgra = description.Format == DXGI_FORMAT_B8G8R8A8_UNORM;
    auto bitmap = TRY(Gfx::Bitmap::create(Gfx::BitmapFormat::BGRx8888, { description.Width, description.Height }));
    for (UINT y = 0; y < description.Height; ++y) {
        auto const* source = reinterpret_cast<u32 const*>(static_cast<u8 const*>(mapped.pData) + y * mapped.RowPitch);
        auto* destination = bitmap->scanline(y);
        for (UINT x = 0; x < description.Width; ++x) {
            auto pixel = source[x];
            destination[x] = holds_bgra ? pixel : (pixel & 0xff00ff00) | ((pixel & 0xff) << 16) | ((pixel >> 16) & 0xff);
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
    if (m_hosts_remote_layer && m_remote_layer_window)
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
void WebContentView::update_whether_view_hosts_remote_layer()
{
    // The page's window lies in the browser window, so a view that moves to another window needs a page window there.
    if (m_remote_layer_window && m_remote_layer_window_parent != window()->internalWinId()) {
        if (m_hosts_remote_layer) {
            m_hosts_remote_layer = false;
            set_hosts_remote_layer(false);
        }
        // The old window still lies in the old browser window until the Compositor lets go of it, so it is not moved.
        m_remote_layer_window = nullptr;
        m_remote_layer_window_parent = 0;
        m_remote_layer_window_position = {};
    }

    // Without layers, everything that floats over the page is painted by Qt, so the page is as well. Every view checks
    // again once layers become unavailable.
    [[maybe_unused]] static bool const s_watches_layer_availability = [] {
        FloatingSurfaceLayer::on_unavailable([] {
            RemoteView::for_each([](RemoteView& view) {
                static_cast<WebContentView&>(view).update_whether_view_hosts_remote_layer();
            });
        });
        return true;
    }();
    auto should_host = window()->internalWinId() != 0 && isVisible() && !has_visible_child_over_page() && FloatingSurfaceLayer::are_available();
    if (m_hosts_remote_layer == should_host)
        return;
    m_hosts_remote_layer = should_host;
    set_hosts_remote_layer(should_host);
}

void WebContentView::remote_layer_changed(Compositing::RemoteLayerHostHandle host_handle)
{
    m_remote_layer_window = nullptr;
    m_remote_layer_window_parent = 0;
    m_remote_layer_window_position = {};
    // A window that arrives after the view stopped hosting the page stays where the Compositor keeps it until it goes.
    if (m_hosts_remote_layer && host_handle.kind == Compositing::RemoteLayerHostKind::Win32ChildWindow && window()->internalWinId() != 0) {
        auto remote_layer_window = reinterpret_cast<HWND>(static_cast<uintptr_t>(host_handle.id));
        auto parent = reinterpret_cast<HWND>(window()->internalWinId());
        SetParent(remote_layer_window, parent);
        // The Compositor's window may already be gone, which leaves the page for Qt to paint.
        if (GetAncestor(remote_layer_window, GA_PARENT) != parent) {
            schedule_repaint();
            return;
        }
        m_remote_layer_window = remote_layer_window;
        m_remote_layer_window_parent = window()->internalWinId();
        // The page's window lies in the browser window, so it moves along with any widget the view lies in.
        for (QWidget* ancestor = parentWidget(); ancestor && !ancestor->isWindow(); ancestor = ancestor->parentWidget())
            ancestor->installEventFilter(this);
        place_remote_layer_window(LayerUpdateStage::AfterLayers);
    }
    schedule_repaint();
}

// The page's window moves in the same update as the layers over it, once the layout has settled, as a layout can place
// the view somewhere else on its way.
void WebContentView::update_remote_layer_window_position()
{
    if (!m_remote_layer_window)
        return;
    FloatingSurfaceLayer::schedule_alongside_layer_updates(*this, [this](auto stage) { place_remote_layer_window(stage); });
}

// The chrome that floats beside the page lies above it and to its left. Moving toward that chrome, the page's window
// moves before the layers do, and moving away from it, after them, so that the window's empty background never shows
// between the page and a layer.
void WebContentView::place_remote_layer_window(LayerUpdateStage stage)
{
    if (!m_remote_layer_window)
        return;
    auto position = mapTo(window(), QPoint { 0, 0 }) * device_pixel_ratio();
    // Placing a window of another process waits for that process, so the page's window is only placed when it moves.
    if (m_remote_layer_window_position == position)
        return;
    auto moves_toward_chrome = m_remote_layer_window_position.has_value()
        && (position.x() < m_remote_layer_window_position.value().x() || position.y() < m_remote_layer_window_position.value().y());
    auto stage_to_move_in = moves_toward_chrome ? LayerUpdateStage::BeforeLayers : LayerUpdateStage::AfterLayers;
    if (stage != stage_to_move_in)
        return;
    // The page's window lies under the chrome's native windows, which overlay the page.
    if (SetWindowPos(static_cast<HWND>(m_remote_layer_window), HWND_BOTTOM, position.x(), position.y(), 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOCOPYBITS))
        m_remote_layer_window_position = position;
}

void WebContentView::childEvent(QChildEvent* event)
{
    WebContentViewBase::childEvent(event);
    if (event->added() && event->child()->isWidgetType())
        event->child()->installEventFilter(this);
    if (event->removed())
        update_whether_view_hosts_remote_layer();
}

bool WebContentView::eventFilter(QObject* watched, QEvent* event)
{
    if (watched->parent() == this && (event->type() == QEvent::Show || event->type() == QEvent::Hide))
        update_whether_view_hosts_remote_layer();
    if (watched->parent() != this && (event->type() == QEvent::Move || event->type() == QEvent::Resize))
        update_remote_layer_window_position();
    return WebContentViewBase::eventFilter(watched, event);
}

}
