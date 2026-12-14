/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <UI/Qt/HubConnection.h>
#include <UI/Qt/PageHost.h>
#include <UI/Qt/WebContentView.h>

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
#ifdef LADYBIRD_QT_USE_IOSURFACE_LAYER
    QObject::connect(&m_time_left_to_keep_frame_of_view_shown_before, &QTimer::timeout, this, [this] {
        present_frame_of_shown_view();
    });
    watch_widgets_that_place_the_page();
#endif
}

PageHost::~PageHost()
{
    for (auto* view : m_views)
        view->set_page_host({}, nullptr);
#ifdef LADYBIRD_QT_USE_IOSURFACE_LAYER
    destroy_layers();
#endif
    destroy_in_hub();
    all_page_hosts().remove(m_id);
}

void PageHost::add_view(WebContentView& view)
{
    if (view.page_host() == this)
        return;
    if (auto* page_host = view.page_host())
        page_host->remove_view(view);
    m_views.append(&view);
    view.set_page_host({}, this);
    if (m_exists_in_hub)
        HubConnection::the().async_view_set_page_host(view.view_id(), m_id);
}

void PageHost::remove_view(WebContentView& view)
{
    if (!m_views.remove_first_matching([&](auto* other) { return other == &view; }))
        return;
    if (m_shown_view == &view)
        show_view(nullptr);
    view.set_page_host({}, nullptr);
    if (m_exists_in_hub)
        HubConnection::the().async_view_set_page_host(view.view_id(), {});
}

void PageHost::show_view(WebContentView* view)
{
    if (view && view->page_host() != this)
        return;
    if (m_shown_view == view)
        return;
    auto* view_shown_before = exchange(m_shown_view, view);
    if (m_exists_in_hub)
        HubConnection::the().async_page_host_show_view(m_id, view ? Optional<u64> { view->view_id() } : Optional<u64> {});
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
#endif
}

void PageHost::create_in_hub()
{
    if (m_exists_in_hub)
        return;
    m_exists_in_hub = true;
    HubConnection::the().async_page_host_create(m_id);
    for (auto* view : m_views)
        HubConnection::the().async_view_set_page_host(view->view_id(), m_id);
    if (m_shown_view)
        HubConnection::the().async_page_host_show_view(m_id, m_shown_view->view_id());
}

void PageHost::destroy_in_hub()
{
    if (!m_exists_in_hub)
        return;
    m_exists_in_hub = false;
    HubConnection::the().async_page_host_destroy(m_id);
}

void PageHost::did_set_remote_layer([[maybe_unused]] Compositing::RemoteLayerHostHandle host_handle)
{
#if defined(LADYBIRD_QT_USE_IOSURFACE_LAYER) || defined(LADYBIRD_QT_USE_WIN32_PAGE_WINDOW)
    remote_layer_changed(host_handle);
#endif
}

}
