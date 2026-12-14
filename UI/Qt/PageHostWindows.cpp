/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <UI/Qt/FloatingSurfaceLayer.h>
#include <UI/Qt/PageHost.h>
#include <UI/Qt/WebContentView.h>

#include <QEvent>

#include <AK/Windows.h>

namespace Ladybird {

// The host has a window for the page for as long as its widget is shown in a browser window, whichever of its views it
// shows there. Surfaces that float over the page are in layers of the browser window's composition tree, which lie
// above the page's window. Without layers, everything that floats over the page is painted by Qt, so the page is as
// well, from frames that the Compositor shares in CPU memory.
void PageHost::update_whether_host_has_page_window()
{
    if (!m_covered_widget)
        return;
    [[maybe_unused]] static bool const s_watches_layer_availability = [] {
        FloatingSurfaceLayer::on_unavailable([] {
            PageHost::for_each([](PageHost& page_host) {
                page_host.update_whether_host_has_page_window();
            });
        });
        return true;
    }();

    // The page's window lies in the browser window, so a host whose widget moves to another window needs a page window
    // there. The old window still lies in the old browser window until the Compositor lets go of it, so it is not
    // moved.
    if (m_remote_layer_window && m_remote_layer_window_parent != m_covered_widget->window()->internalWinId()) {
        destroy_in_hub();
        remote_layer_changed({});
    }

    auto has_page_window = m_covered_widget->window()->internalWinId() != 0 && m_covered_widget->isVisible() && FloatingSurfaceLayer::are_available();
    if (has_page_window == m_exists_in_hub)
        return;
    if (has_page_window) {
        create_in_hub();
        return;
    }
    destroy_in_hub();
    remote_layer_changed({});
}

bool PageHost::page_window_shows_page_of(WebContentView const& view) const
{
    return m_view_shown_in_hub == &view && m_remote_layer_window && IsWindowVisible(static_cast<HWND>(m_remote_layer_window));
}

void PageHost::overlays_of_view_may_have_changed(WebContentView& view)
{
    if (&view == m_shown_view)
        tell_hub_which_view_to_show();
}

void PageHost::remote_layer_changed(Compositing::RemoteLayerHostHandle host_handle)
{
    m_remote_layer_window = nullptr;
    m_remote_layer_window_parent = 0;
    m_remote_layer_window_position = {};
    m_page_window_clip = {};
    // A window that arrives after the host stopped showing the page in one stays where the Compositor keeps it until it
    // goes.
    if (m_exists_in_hub && m_covered_widget && host_handle.kind == Compositing::RemoteLayerHostKind::Win32ChildWindow && m_covered_widget->window()->internalWinId() != 0) {
        auto remote_layer_window = reinterpret_cast<HWND>(static_cast<uintptr_t>(host_handle.id));
        auto parent = reinterpret_cast<HWND>(m_covered_widget->window()->internalWinId());
        SetParent(remote_layer_window, parent);
        // The Compositor's window may already be gone, which leaves the page for Qt to paint.
        if (GetAncestor(remote_layer_window, GA_PARENT) == parent) {
            m_remote_layer_window = remote_layer_window;
            m_remote_layer_window_parent = m_covered_widget->window()->internalWinId();
            place_remote_layer_window(LayerUpdateStage::AfterLayers);
        }
    }
    if (m_shown_view)
        m_shown_view->schedule_repaint();
}

void PageHost::set_clip_page_window_to_widget(bool clip)
{
    if (m_clip_page_window_to_widget == clip)
        return;
    m_clip_page_window_to_widget = clip;
    update_remote_layer_window_position();
}

// The page's window moves in the same update as the layers over it, once the layout has settled, as a layout can place
// the host's widget somewhere else on its way.
void PageHost::update_remote_layer_window_position()
{
    if (!m_remote_layer_window || !m_covered_widget)
        return;
    FloatingSurfaceLayer::schedule_alongside_layer_updates(*m_covered_widget, [page_host = QPointer<PageHost> { this }](auto stage) {
        if (page_host)
            page_host->place_remote_layer_window(stage);
    });
}

// The chrome that floats beside the page lies above it and to its left. Moving toward that chrome, the page's window
// moves before the layers do, and moving away from it, after them, so that the window's empty background never shows
// between the page and a layer.
void PageHost::place_remote_layer_window(LayerUpdateStage stage)
{
    if (!m_remote_layer_window || !m_covered_widget)
        return;
    auto device_pixel_ratio = m_shown_view ? m_shown_view->device_pixel_ratio() : m_covered_widget->devicePixelRatioF();
    auto clip = m_clip_page_window_to_widget ? Optional<QSize> { m_covered_widget->size() * device_pixel_ratio } : Optional<QSize> {};
    if (clip != m_page_window_clip) {
        auto region = clip.has_value() ? CreateRectRgn(0, 0, clip->width(), clip->height()) : nullptr;
        if (!clip.has_value() || region) {
            if (SetWindowRgn(static_cast<HWND>(m_remote_layer_window), region, TRUE))
                m_page_window_clip = clip;
            else if (region)
                DeleteObject(region);
        }
    }
    auto position = m_covered_widget->mapTo(m_covered_widget->window(), QPoint { 0, 0 }) * device_pixel_ratio;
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

// The page's window lies in the browser window, so it moves along with the host's widget and any widget that widget
// lies in.
bool PageHost::eventFilter(QObject* watched, QEvent* event)
{
    switch (event->type()) {
    case QEvent::Move:
    case QEvent::Resize:
        update_remote_layer_window_position();
        break;
    case QEvent::ParentChange:
        watch_widgets_that_place_the_page();
        update_whether_host_has_page_window();
        break;
    case QEvent::Show:
    case QEvent::Hide:
    case QEvent::WinIdChange:
        update_whether_host_has_page_window();
        break;
    default:
        break;
    }
    return QObject::eventFilter(watched, event);
}

}
