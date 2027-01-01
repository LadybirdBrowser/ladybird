/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Badge.h>
#include <AK/Function.h>
#include <AK/Noncopyable.h>
#include <AK/Optional.h>
#include <AK/Vector.h>
#include <LibCompositing/Types.h>
#include <LibGfx/Size.h>
#include <LibIPC/ReplyScope.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>

namespace WebView {

// The surface in the page area of a window of the UI. A view belongs to at most one page host, and the host shows one of
// its views, as a window shows the tab that is selected. Where the Compositor has remote layers, the host has one, which
// the Compositor commits the frames of the shown view into, so that they reach the screen without passing through the
// UI. The layer keeps the frame it shows until the view it is given to show has one, so the page area is never empty
// between two views.
class WEBVIEW_API PageHost {
    AK_MAKE_NONCOPYABLE(PageHost);
    AK_MAKE_NONMOVABLE(PageHost);

public:
    AK_ALLOC_WITH_KMALLOC;

    // The handle's kind is None where the host has no remote layer. The UI then shows the backing stores of the view.
    using RemoteLayerChangeCallback = Function<void(Compositing::RemoteLayerHostHandle)>;
    static void create(u64 id, RemoteLayerChangeCallback);
    static void destroy(u64 id);
    static PageHost* find(u64 id);

    ~PageHost();

    u64 id() const { return m_id; }

    Optional<u64> remote_layer_id() const { return m_remote_layer_id; }
    void did_create_remote_layer(Badge<Application>, Compositing::RemoteLayerHostHandle);

    void add_view(ViewImplementation&);
    void remove_view(ViewImplementation&);
    // Without a view, the host shows nothing.
    void show_view(ViewImplementation*);
    bool shows_in_remote_layer(ViewImplementation const&) const;

    // A page gets its viewport, and with it the stores for its frames, before its view displays it. Its context
    // belongs to the layer from then on, so that those stores are for the layer, which shows the page later.
    void view_prepared_page(Badge<ViewImplementation>, WebContentPage&);
    void display_page_of_view_changed(Badge<ViewImplementation>, ViewImplementation&);
    static void display_page_of_view_without_host_changed(Badge<ViewImplementation>, WebContentPage&);
    void fit_of_view_changed(Badge<ViewImplementation>, ViewImplementation&);
    void view_reconnected_to_compositor(Badge<WebContentClient>, ViewImplementation&);

    // The UI shows a resize of the host along with the frame that the shown view's page laid out at the new size. A
    // host without a remote layer has nothing to wait for, so it answers at once.
    void begin_synchronized_resize(u64 token);
    void await_synchronized_resize_frame(u64 token, Gfx::IntSize, Function<void(IPC::ReplyOr<void>)>);
    void commit_synchronized_resize(u64 token, Function<void(IPC::ReplyOr<void>)>);

private:
    PageHost(u64 id, RemoteLayerChangeCallback);

    void create_remote_layer();
    // The Compositor's remote layers went with its process, so the host asks the new one for another.
    void recreate_remote_layer_if_compositor_restarted();
    void put_display_page_of_view_in_remote_layer(ViewImplementation&);
    void show_display_page_of_shown_view(Compositing::RemoteLayerWaitForFrame);
    void update_remote_layer_fit();

    u64 m_id { 0 };
    RemoteLayerChangeCallback m_on_remote_layer_change;
    IPC::ReplyScope m_resize_requests;
    Optional<u64> m_remote_layer_id;
    u64 m_compositor_generation_of_remote_layer { 0 };
    Vector<ViewImplementation*> m_views;
    ViewImplementation* m_shown_view { nullptr };
};

}
