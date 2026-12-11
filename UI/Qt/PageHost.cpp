/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <UI/Qt/HubConnection.h>
#include <UI/Qt/PageHost.h>
#include <UI/Qt/WebContentView.h>
#ifdef LADYBIRD_HAS_WAYLAND_GPU_QUERY
#    include <UI/Qt/WaylandPageSurface.h>
#endif

namespace Ladybird {

static HashMap<u64, PageHost*>& all_page_hosts()
{
    static HashMap<u64, PageHost*> page_hosts;
    return page_hosts;
}

PageHost* PageHost::find(u64 id)
{
    return all_page_hosts().get(id).value_or(nullptr);
}

static constexpr int TIME_TO_KEEP_FRAME_OF_VIEW_SHOWN_BEFORE_MS = 150;

PageHost::PageHost(QWidget& covered_widget)
    : m_covered_widget(&covered_widget)
{
    static u64 s_next_id = 1;
    m_id = s_next_id++;
    all_page_hosts().set(m_id, this);

    m_time_left_to_keep_frame_of_view_shown_before.setSingleShot(true);
    m_time_left_to_keep_frame_of_view_shown_before.setInterval(TIME_TO_KEEP_FRAME_OF_VIEW_SHOWN_BEFORE_MS);
    QObject::connect(&m_time_left_to_keep_frame_of_view_shown_before, &QTimer::timeout, this, [this] {
#if defined(LADYBIRD_QT_USE_IOSURFACE_LAYER) || defined(LADYBIRD_QT_USE_VULKAN_WINDOW)
        present_frame_of_shown_view();
#else
        if (m_shown_view)
            m_shown_view->update();
#endif
    });
#if defined(LADYBIRD_QT_USE_IOSURFACE_LAYER) || defined(LADYBIRD_QT_USE_WIN32_PAGE_WINDOW) || defined(LADYBIRD_QT_USE_VULKAN_WINDOW)
    watch_widgets_that_place_the_page();
#endif
#ifdef LADYBIRD_QT_USE_IOSURFACE_LAYER
    // The Hub knows the host before any view is made, so that it can make a view in it.
    if (can_host_remote_layers())
        create_in_hub();
#elif defined(LADYBIRD_QT_USE_WIN32_PAGE_WINDOW)
    update_whether_host_has_page_window();
#elif defined(LADYBIRD_QT_USE_VULKAN_WINDOW)
    create_page_window();
#endif
}

PageHost::~PageHost()
{
    for (auto* view : exchange(m_views, {}))
        view->set_page_host({}, nullptr);
#ifdef LADYBIRD_QT_USE_IOSURFACE_LAYER
    destroy_layers();
#elif defined(LADYBIRD_QT_USE_VULKAN_WINDOW)
    destroy_page_window();
#endif
    destroy_in_hub();
    all_page_hosts().remove(m_id);
}

void PageHost::add_view(WebContentView& view)
{
    if (view.page_host() == this)
        return;
    // The view joins this host's views before it leaves the other host's, as the host it leaves lets go of the backing
    // stores that no view of any host shows.
    m_views.append(&view);
    if (auto* page_host = view.page_host())
        page_host->remove_view(view);
    view.set_page_host({}, this);
    tell_hub_whether_view_belongs_to_host(view);
#ifdef LADYBIRD_QT_USE_VULKAN_WINDOW
    if (qt_paints_every_frame())
        view.set_presents_from_cpu_memory(true);
#endif
}

void PageHost::remove_view(WebContentView& view)
{
    if (!m_views.remove_first_matching([&](auto* other) { return other == &view; }))
        return;
    if (m_shown_view == &view)
        show_view(nullptr);
#ifndef LADYBIRD_QT_USE_IOSURFACE_LAYER
    if (m_view_shown_before == &view)
        m_view_shown_before = nullptr;
#endif
    view.set_page_host({}, nullptr);
    if (m_views_that_belong_to_host_in_hub.remove(&view))
        HubConnection::the().async_view_set_page_host(view.view_id(), {});
#ifdef LADYBIRD_HAS_WAYLAND_GPU_QUERY
    forget_backing_stores_of_view_that_left();
#endif
}

void PageHost::show_view(WebContentView* view)
{
    if (view && view->page_host() != this)
        return;
    if (m_shown_view == view)
        return;
    auto* view_shown_before = exchange(m_shown_view, view);
#ifndef LADYBIRD_QT_USE_IOSURFACE_LAYER
    m_view_shown_before = view_shown_before;
#endif
    tell_hub_which_view_to_show();
    if (view && view_shown_before)
        m_time_left_to_keep_frame_of_view_shown_before.start();
    else
        m_time_left_to_keep_frame_of_view_shown_before.stop();
    if (view_shown_before)
        view_shown_before->did_change_whether_page_host_shows_view();
    if (view)
        view->did_change_whether_page_host_shows_view();
#ifdef LADYBIRD_QT_USE_IOSURFACE_LAYER
    hide_swipe_indicator_at_once();
    present_frame_of_shown_view();
    update_page_dim();
#elif defined(LADYBIRD_QT_USE_VULKAN_WINDOW)
    shown_view_changed();
#endif
}

void PageHost::create_in_hub()
{
    if (m_exists_in_hub)
        return;
    m_exists_in_hub = true;
    HubConnection::the().async_page_host_create(m_id);
    for (auto* view : m_views)
        tell_hub_whether_view_belongs_to_host(*view);
    tell_hub_which_view_to_show();
}

void PageHost::destroy_in_hub()
{
    if (!m_exists_in_hub)
        return;
    m_exists_in_hub = false;
    m_views_that_belong_to_host_in_hub.clear();
    m_view_shown_in_hub = nullptr;
    HubConnection::the().async_page_host_destroy(m_id);
}

#ifndef LADYBIRD_QT_USE_IOSURFACE_LAYER
WebContentView* PageHost::view_shown_before_whose_frame_qt_paints() const
{
    if (!m_shown_view || !m_time_left_to_keep_frame_of_view_shown_before.isActive())
        return nullptr;
#    ifdef LADYBIRD_QT_USE_WIN32_PAGE_WINDOW
    if (page_window_shows_page_of(*m_shown_view))
        return nullptr;
#    elif defined(LADYBIRD_QT_USE_VULKAN_WINDOW)
    if (!qt_paints_every_frame())
        return nullptr;
#    endif
    return m_view_shown_before;
}
#endif

void PageHost::view_was_opened_in_hub(WebContentView& view)
{
    tell_hub_whether_view_belongs_to_host(view);
}

void PageHost::tell_hub_whether_view_belongs_to_host(WebContentView& view)
{
    // The Hub knows nothing of a view that it could not open, until opening it again succeeds.
    auto belongs_to_host = m_exists_in_hub && view.view_id() != 0;
    if (belongs_to_host == m_views_that_belong_to_host_in_hub.contains(&view))
        return;
    if (belongs_to_host) {
        m_views_that_belong_to_host_in_hub.set(&view);
        HubConnection::the().async_view_set_page_host(view.view_id(), m_id);
    } else {
        m_views_that_belong_to_host_in_hub.remove(&view);
        HubConnection::the().async_view_set_page_host(view.view_id(), {});
    }
    if (&view == m_shown_view)
        tell_hub_which_view_to_show();
}

void PageHost::tell_hub_which_view_to_show()
{
    if (!m_exists_in_hub)
        return;
    auto* view_to_show = m_shown_view && m_views_that_belong_to_host_in_hub.contains(m_shown_view) ? m_shown_view : nullptr;
#ifdef LADYBIRD_QT_USE_WIN32_PAGE_WINDOW
    if (view_to_show && view_to_show->is_page_covered_by_overlay())
        view_to_show = nullptr;
#endif
#ifdef LADYBIRD_QT_USE_IOSURFACE_LAYER
    // A covered page is not shown at all, as the Compositor could show it a frame before the cover.
    if (view_to_show && view_to_show->page_cover_color().has_value())
        view_to_show = nullptr;
#endif
    if (view_to_show == m_view_shown_in_hub)
        return;
    m_view_shown_in_hub = view_to_show;
    HubConnection::the().async_page_host_show_view(m_id, view_to_show ? Optional<u64> { view_to_show->view_id() } : Optional<u64> {});
}

#if defined(LADYBIRD_QT_USE_IOSURFACE_LAYER) || defined(LADYBIRD_QT_USE_WIN32_PAGE_WINDOW) || defined(LADYBIRD_QT_USE_VULKAN_WINDOW)
void PageHost::watch_widgets_that_place_the_page()
{
    for (auto& widget : m_widgets_that_place_the_page) {
        if (widget)
            widget->removeEventFilter(this);
    }
    m_widgets_that_place_the_page.clear();
    for (QWidget* widget = m_covered_widget; widget; widget = widget->parentWidget()) {
        widget->installEventFilter(this);
        m_widgets_that_place_the_page.append(widget);
        if (widget->isWindow())
            break;
    }
}
#endif

#if defined(LADYBIRD_QT_USE_WIN32_PAGE_WINDOW) || defined(LADYBIRD_QT_USE_VULKAN_WINDOW)
void PageHost::for_each(Function<void(PageHost&)> const& callback)
{
    for (auto& [id, page_host] : all_page_hosts())
        callback(*page_host);
}
#endif

void PageHost::did_set_remote_layer([[maybe_unused]] Compositing::RemoteLayerHostHandle host_handle)
{
#if defined(LADYBIRD_QT_USE_IOSURFACE_LAYER) || defined(LADYBIRD_QT_USE_WIN32_PAGE_WINDOW)
    remote_layer_changed(host_handle);
#endif
}

}
