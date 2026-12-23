/*
 * Copyright (c) 2020-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2023, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/Compositor/CompositorHost.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>

#include <WebContent/ConnectionFromClient.h>
#include <WebContent/PageClient.h>
#include <WebContent/PageHost.h>
#include <WebContent/WebContentCompositorHost.h>
#include <WebContent/WebDriverConnection.h>

namespace WebContent {

PageHost::PageHost(ConnectionFromClient& client)
    : m_client(client)
{
}

void PageHost::initialize(Web::PageId initial_page_id, Vector<Web::HTML::RemoteNavigableDescriptor> remote_navigables, Web::HTML::CrossProcessId root_navigable_id, Web::HTML::CrossProcessIdAllocator cross_process_id_allocator, Web::HTML::RendererSeed const& renderer_seed, Web::HTML::SessionHistoryEntryDescriptor initial_history_entry, Web::HTML::CrossProcessId initial_document_id, Web::HTML::EnvironmentId initial_environment_id, Web::HTML::VisibilityState system_visibility_state)
{
    VERIFY(m_pages.is_empty());
    m_cross_process_id_allocator = cross_process_id_allocator;
    m_renderer_seed = renderer_seed;

    // The process displays a tab, whose traversable takes the id the UI process gave it, or hosts an isolated iframe
    // of a tab whose graph it is given whole.
    if (remote_navigables.is_empty()) {
        create_top_level_page(initial_page_id, root_navigable_id, move(initial_history_entry), initial_document_id, move(initial_environment_id), system_visibility_state);
        return;
    }
    auto& first_page = create_page(initial_page_id);
    first_page.page().set_system_visibility_state(system_visibility_state);
    first_page.page().create_remote_navigable_graph(move(remote_navigables));
    first_page.page().begin_hosting(root_navigable_id, initial_history_entry);
}

// A page with a new top-level traversable, which takes the id the UI process gave it, and an empty document.
void PageHost::create_top_level_page(Web::PageId page_id, Web::HTML::CrossProcessId root_navigable_id, Web::HTML::SessionHistoryEntryDescriptor initial_history_entry, Web::HTML::CrossProcessId initial_document_id, Web::HTML::EnvironmentId initial_environment_id, Web::HTML::VisibilityState system_visibility_state)
{
    auto& page = create_page(page_id, root_navigable_id);
    page.page().set_system_visibility_state(system_visibility_state);
    Web::HTML::LocalTraversableNavigable::create_a_fresh_top_level_traversable(page.page(), move(initial_history_entry), initial_document_id, move(initial_environment_id));
}

PageClient& PageHost::create_page(Web::PageId page_id, Optional<Web::HTML::CrossProcessId> pending_root_navigable_id)
{
    VERIFY(page_id > 0);
    VERIFY(!m_pages.contains(page_id));
    m_pages.set(page_id, PageClient::create(*this, page_id, pending_root_navigable_id));
    auto& page = *m_pages.get(page_id).value();
    // A page created while the Compositor process is lost waits for the relaunched one like the others.
    if (m_compositor_lost)
        page.page().did_lose_compositor();
    return page;
}

Web::HTML::CrossProcessId PageHost::allocate_cross_process_id()
{
    VERIFY(m_cross_process_id_allocator.has_value());
    return m_cross_process_id_allocator->allocate();
}

Web::HTML::CrossProcessId PageHost::allocate_navigable_id()
{
    return allocate_cross_process_id();
}

void PageHost::remove_page(Badge<PageClient>, Web::PageId page_id)
{
    // The cursor and hovered link of the page ask nothing more of the connection, which a hover of the render clock may
    // still ask it of.
    if (auto page = m_pages.get(page_id); page.has_value()) {
        page.value()->page().cursor().set_send({});
        page.value()->page().set_hover_link_client(nullptr, nullptr, 0);
    }
    m_pages.remove(page_id);
    m_client.finish_key_events_for_closed_page(page_id);
}

void PageHost::for_each_page(Function<void(PageClient&)> callback)
{
    for (auto& page : m_pages)
        callback(*page.value);
}

Optional<PageClient&> PageHost::page(Web::PageId page_id)
{
    return m_pages.get(page_id).map([](auto& value) -> PageClient& {
        return *value;
    });
}

PageHost::~PageHost()
{
    // The pages' cursors and hovered links ask nothing more of the connection, which goes away with this.
    for (auto& page : m_pages) {
        page.value->page().cursor().set_send({});
        page.value->page().set_hover_link_client(nullptr, nullptr, 0);
    }
}

void PageHost::ensure_compositor_host()
{
    if (m_compositor_host)
        return;
    m_compositor_host = create_web_content_compositor_host(m_client);
}

void PageHost::compositor_process_reconnected(bool replaced_another_connection)
{
    // Every page counts as reconnected before any is brought up to date, so a loss along the way leaves them all lost.
    m_compositor_lost = false;
    for (auto& [_, page] : m_pages)
        page->page().did_reconnect_compositor();
    if (m_compositor_host)
        m_compositor_host->register_animated_images_with_new_compositor();
    for (auto& [_, page] : m_pages)
        page->compositor_process_reconnected(replaced_another_connection);
    for (auto& [_, page] : m_pages)
        page->page().did_finish_reconnecting_compositor();
}

void PageHost::invalidate_user_style()
{
    for (auto& [_, page] : m_pages)
        page->page().invalidate_user_style();
}

void PageHost::compositor_process_lost()
{
    m_compositor_lost = true;
    for (auto& [_, page] : m_pages)
        page->compositor_process_lost();
}

}
