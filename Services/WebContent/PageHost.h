/*
 * Copyright (c) 2020-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2023, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/HashMap.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/OwnPtr.h>
#include <LibGC/Root.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/HTML/RendererSeed.h>
#include <LibWebCommon/HTML/VisibilityState.h>
#include <LibWebCommon/Page/PageId.h>
#include <WebContent/Forward.h>

namespace Web {

namespace Compositor {

class CompositorHost;

}

}

namespace WebContent {

class PageHost {
    AK_MAKE_NONCOPYABLE(PageHost);
    AK_MAKE_NONMOVABLE(PageHost);

public:
    AK_ALLOC_WITH_KMALLOC;

    static NonnullOwnPtr<PageHost> create(ConnectionFromClient& client) { return adopt_own(*new PageHost(client)); }
    virtual ~PageHost();

    void initialize(Web::PageId initial_page_id, Vector<Web::HTML::RemoteNavigableDescriptor> remote_navigables, Web::HTML::CrossProcessId root_navigable_id, Web::HTML::CrossProcessIdAllocator, Web::HTML::RendererSeed const&, Web::HTML::SessionHistoryEntryDescriptor initial_history_entry, Web::HTML::CrossProcessId initial_document_id, Web::HTML::EnvironmentId initial_environment_id, Web::HTML::VisibilityState system_visibility_state);
    Optional<PageClient&> page(Web::PageId page_id);
    void create_top_level_page(Web::PageId page_id, Web::HTML::CrossProcessId root_navigable_id, Web::HTML::SessionHistoryEntryDescriptor initial_history_entry, Web::HTML::CrossProcessId initial_document_id, Web::HTML::EnvironmentId initial_environment_id, Web::HTML::VisibilityState system_visibility_state);
    PageClient& create_page(Web::PageId page_id, Optional<Web::HTML::CrossProcessId> pending_root_navigable_id = {});
    void remove_page(Badge<PageClient>, Web::PageId page_id);
    Web::HTML::CrossProcessId allocate_cross_process_id();
    Web::HTML::RendererSeed const& renderer_seed() const { return *m_renderer_seed; }
    Web::HTML::CrossProcessId allocate_navigable_id();
    void for_each_page(Function<void(PageClient&)>);

    ConnectionFromClient& client() const { return m_client; }
    void ensure_compositor_host();
    void compositor_process_reconnected(bool replaced_another_connection);
    void compositor_process_lost();
    void invalidate_user_style();
    Web::Compositor::CompositorHost* compositor_host() { return m_compositor_host.ptr(); }
    Web::Compositor::CompositorHost const* compositor_host() const { return m_compositor_host.ptr(); }

private:
    explicit PageHost(ConnectionFromClient&);

    ConnectionFromClient& m_client;
    OwnPtr<Web::Compositor::CompositorHost> m_compositor_host;
    HashMap<Web::PageId, GC::Root<PageClient>> m_pages;
    bool m_compositor_lost { false };
    Optional<Web::HTML::CrossProcessIdAllocator> m_cross_process_id_allocator;
    Optional<Web::HTML::RendererSeed> m_renderer_seed;
};

}
