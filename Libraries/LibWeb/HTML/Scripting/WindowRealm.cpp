/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/Scripting/WindowRealm.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowProxy.h>

namespace Web::HTML {

NonnullOwnPtr<JS::ExecutionContext> create_window_realm(GC::Ptr<Window>& window, BrowsingContext& browsing_context, CrossOriginIsolationMode agent_cluster_cross_origin_isolation_mode)
{
    // For the global object, create a new Window object.
    window = Window::create();
    // For the global this binding, use browsingContext's WindowProxy object.
    return Bindings::create_a_new_javascript_realm(agent_cluster_cross_origin_isolation_mode, *window, browsing_context);
}

}
