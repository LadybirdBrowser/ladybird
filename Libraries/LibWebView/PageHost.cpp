/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <AK/NonnullOwnPtr.h>
#include <LibWebView/Application.h>
#include <LibWebView/PageHost.h>
#include <LibWebView/ViewImplementation.h>

namespace WebView {

static HashMap<u64, NonnullOwnPtr<PageHost>>& all_page_hosts()
{
    // NB: The hosts that are left when the process ends are not destroyed, as the application that they would tell
    //     of their layers is gone by then.
    static auto* page_hosts = new HashMap<u64, NonnullOwnPtr<PageHost>>;
    return *page_hosts;
}

void PageHost::create(u64 id, Callbacks callbacks)
{
    if (all_page_hosts().contains(id))
        return;
    auto page_host = adopt_own(*new PageHost(id, move(callbacks)));
    auto& created = *page_host;
    all_page_hosts().set(id, move(page_host));
    created.create_remote_layer();
}

void PageHost::destroy(u64 id)
{
    all_page_hosts().remove(id);
}

PageHost* PageHost::find(u64 id)
{
    return all_page_hosts().get(id).value_or(nullptr);
}

PageHost* PageHost::find_with_remote_layer(u64 remote_layer_id)
{
    for (auto& [_, page_host] : all_page_hosts()) {
        if (page_host->m_remote_layer_id == remote_layer_id)
            return page_host.ptr();
    }
    return nullptr;
}

PageHost::PageHost(u64 id, Callbacks callbacks)
    : m_id(id)
    , m_callbacks(move(callbacks))
{
}

PageHost::~PageHost()
{
    // The contexts that belonged to the layer are presented through backing stores again.
    if (m_remote_layer_id.has_value())
        Application::the().destroy_remote_layer(*m_remote_layer_id);
    for (auto* view : m_views) {
        view->set_page_host({}, nullptr);
        view->did_change_how_page_host_shows_view();
    }
}

void PageHost::create_remote_layer()
{
    m_compositor_generation_of_remote_layer = Application::the().compositor_generation();
    auto remote_layer = Application::the().create_remote_layer();
    if (!remote_layer.has_value()) {
        m_remote_layer_id = {};
        m_callbacks.on_remote_layer_change({});
        return;
    }
    m_remote_layer_id = remote_layer->id;
    m_callbacks.on_remote_layer_change(remote_layer->host_handle);
}

void PageHost::add_view(ViewImplementation& view)
{
    if (view.page_host() == this)
        return;
    if (auto* page_host = view.page_host())
        page_host->remove_view(view);
    m_views.append(&view);
    view.set_page_host({}, this);
    // A host without views heard nothing of a Compositor that started since it got its layer.
    recreate_remote_layer_if_compositor_restarted();
    put_display_page_of_view_in_remote_layer(view);
}

void PageHost::remove_view(ViewImplementation& view)
{
    if (!m_views.remove_first_matching([&](auto* other) { return other == &view; }))
        return;
    if (m_shown_view == &view)
        show_view(nullptr);
    view.set_page_host({}, nullptr);
    if (auto context_id = view.compositor_context_id_of_display_page(); m_remote_layer_id.has_value() && context_id.has_value())
        Application::the().set_remote_layer_of_context(*context_id, {});
}

void PageHost::show_view(ViewImplementation* view)
{
    if (view && view->page_host() != this)
        return;
    if (m_shown_view == view)
        return;
    auto* view_shown_before = exchange(m_shown_view, view);
    // The frame that the layer shows is of another view, which the selected one is not to be mistaken for.
    show_display_page_of_shown_view(Compositing::RemoteLayerWaitForFrame::Briefly);
    if (view_shown_before)
        view_shown_before->did_change_how_page_host_shows_view();
    if (view)
        view->did_change_how_page_host_shows_view();
}

bool PageHost::shows_in_remote_layer(ViewImplementation const& view) const
{
    return m_remote_layer_id.has_value() && m_shown_view == &view;
}

void PageHost::put_display_page_of_view_in_remote_layer(ViewImplementation& view)
{
    if (!m_remote_layer_id.has_value())
        return;
    if (auto context_id = view.compositor_context_id_of_display_page(); context_id.has_value())
        Application::the().set_remote_layer_of_context(*context_id, m_remote_layer_id);
}

void PageHost::show_display_page_of_shown_view(Compositing::RemoteLayerWaitForFrame wait_for_frame)
{
    if (!m_remote_layer_id.has_value())
        return;
    Optional<Web::CompositorContextId> context_id;
    if (m_shown_view)
        context_id = m_shown_view->compositor_context_id_of_display_page();
    update_remote_layer_fit();
    Application::the().show_context_in_remote_layer(*m_remote_layer_id, context_id, wait_for_frame);
}

void PageHost::view_prepared_page(Badge<ViewImplementation>, WebContentPage& page)
{
    if (m_remote_layer_id.has_value())
        Application::the().set_remote_layer_of_context(page.compositor_context_id(), m_remote_layer_id);
}

void PageHost::display_page_of_view_changed(Badge<ViewImplementation>, ViewImplementation& view)
{
    put_display_page_of_view_in_remote_layer(view);
    // The layer goes on showing the outgoing page's last frame until the page presents its first one.
    if (m_shown_view == &view)
        show_display_page_of_shown_view(Compositing::RemoteLayerWaitForFrame::UntilItComes);
}

void PageHost::fit_of_view_changed(Badge<ViewImplementation>, ViewImplementation& view)
{
    if (m_shown_view == &view)
        update_remote_layer_fit();
}

// The Compositor fits the frames into the view itself, for a view that scales them to fit.
void PageHost::update_remote_layer_fit()
{
    if (!m_remote_layer_id.has_value())
        return;
    Optional<Gfx::IntSize> fit_within;
    if (m_shown_view && m_shown_view->scales_frames_to_fit() && !m_shown_view->viewport_size().is_empty())
        fit_within = m_shown_view->viewport_size().to_type<int>();
    Application::the().set_remote_layer_fit(*m_remote_layer_id, fit_within);
}

void PageHost::recreate_remote_layer_if_compositor_restarted()
{
    if (m_compositor_generation_of_remote_layer != Application::the().compositor_generation())
        create_remote_layer();
}

void PageHost::view_reconnected_to_compositor(Badge<WebContentClient>, ViewImplementation& view)
{
    recreate_remote_layer_if_compositor_restarted();
    put_display_page_of_view_in_remote_layer(view);
    if (m_shown_view == &view) {
        show_display_page_of_shown_view(Compositing::RemoteLayerWaitForFrame::UntilItComes);
        view.did_change_how_page_host_shows_view();
    }
}

void PageHost::begin_synchronized_resize(u64 token)
{
    if (m_remote_layer_id.has_value())
        Application::the().begin_synchronized_resize(*m_remote_layer_id, token);
}

void PageHost::await_synchronized_resize_frame(u64 token, Gfx::IntSize size)
{
    if (!m_remote_layer_id.has_value()) {
        m_callbacks.on_synchronized_resize_frame_held(token);
        return;
    }
    Application::the().await_synchronized_resize_frame(*m_remote_layer_id, token, size);
}

void PageHost::commit_synchronized_resize(u64 token)
{
    if (!m_remote_layer_id.has_value()) {
        m_callbacks.on_synchronized_resize_committed(token);
        return;
    }
    Application::the().commit_synchronized_resize(*m_remote_layer_id, token);
}

void PageHost::synchronized_resize_frame_held(Badge<CompositorPresentationClient>, u64 token)
{
    m_callbacks.on_synchronized_resize_frame_held(token);
}

void PageHost::synchronized_resize_committed(Badge<CompositorPresentationClient>, u64 token)
{
    m_callbacks.on_synchronized_resize_committed(token);
}

}
