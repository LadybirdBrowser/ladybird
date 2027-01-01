/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/Compositor/CompositorRustFFI.h>
#include <LibWeb/Compositor/RenderClock.h>
#include <LibWeb/HTML/DedicatedWorkerThreadLink.h>

namespace Web::Compositor {

void attach_render_clock(IPC::ChannelEnd<RenderClockClientEndpoint> const& end, u64 registration)
{
    if (auto result = end.handle().hand_over_to_rust([registration](auto handle) { RustFFI::render_clock_attach(handle, registration); }); result.is_error())
        dbgln("Failed to attach the render clock to the compositor: {}", result.error());
}

void wait_for_display_tick(CompositorContextId context_id, HTML::DedicatedWorkerThreadLink& link)
{
    RustFFI::render_clock_wait_for_display_tick(context_id.value(), &link);
}

void stop_waiting_for_display_tick(HTML::DedicatedWorkerThreadLink& link)
{
    RustFFI::render_clock_stop_waiting_for_display_tick(&link);
}

void stop_ticking_render_clock_by_hand_for_testing()
{
    RustFFI::render_clock_set_ticked_by_hand_for_testing(false);
}

static HTML::DedicatedWorkerThreadLink& link_from_ffi(void* link)
{
    return *static_cast<HTML::DedicatedWorkerThreadLink*>(link);
}

void RustFFI::web_dedicated_worker_thread_link_ref(void* link)
{
    link_from_ffi(link).ref();
}

void RustFFI::web_dedicated_worker_thread_link_unref(void* link)
{
    link_from_ffi(link).unref();
}

void RustFFI::web_dedicated_worker_thread_link_heard_of_display_tick(void* link, bool ticked)
{
    if (ticked)
        link_from_ffi(link).display_ticked();
    else
        link_from_ffi(link).display_tick_was_refused();
}

}
