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

void PageHost::set_shows_page_in_window_of_its_own(bool shows_page_in_window_of_its_own)
{
    if (!m_covered_widget)
        return;
    // The page's window lies in the browser window, so a host that moves to another window needs a page window there.
    // The old window still lies in the old browser window until the Compositor lets go of it, so it is not moved.
    if (m_remote_layer_window && m_remote_layer_window_parent != m_covered_widget->window()->internalWinId()) {
        destroy_in_hub();
        remote_layer_changed({});
    }

    if (m_exists_in_hub == shows_page_in_window_of_its_own)
        return;
    if (shows_page_in_window_of_its_own) {
        create_in_hub();
        return;
    }
    destroy_in_hub();
    remote_layer_changed({});
}

void PageHost::remote_layer_changed(Compositing::RemoteLayerHostHandle host_handle)
{
    m_remote_layer_window = nullptr;
    m_remote_layer_window_parent = 0;
    m_remote_layer_window_position = {};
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
            // The page's window lies in the browser window, so it moves along with any widget the host's widget lies in.
            for (QWidget* ancestor = m_covered_widget->parentWidget(); ancestor && !ancestor->isWindow(); ancestor = ancestor->parentWidget())
                ancestor->installEventFilter(this);
            place_remote_layer_window(LayerUpdateStage::AfterLayers);
        }
    }
    if (m_shown_view)
        m_shown_view->schedule_repaint();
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

bool PageHost::eventFilter(QObject* watched, QEvent* event)
{
    if (event->type() == QEvent::Move || event->type() == QEvent::Resize)
        update_remote_layer_window_position();
    return QObject::eventFilter(watched, event);
}

}
