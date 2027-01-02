/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibIPC/ChannelEnd.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/Page/CompositorContextId.h>

class RenderClockClientEndpoint;

// What the process around LibWeb calls of the render clock, which is in Rust/src/render_state/clock/render_clock.rs.
namespace Web::Compositor {

// Has the clock ask the compositor for display ticks over the channel, in place of the previous one.
WEB_API void attach_render_clock(IPC::ChannelEnd<RenderClockClientEndpoint> const&, u64 registration);

// The link hears of the context's next display tick, or of a refusal where none can come.
WEB_API void wait_for_display_tick(CompositorContextId, HTML::DedicatedWorkerThreadLink&);
WEB_API void stop_waiting_for_display_tick(HTML::DedicatedWorkerThreadLink&);

WEB_API void stop_ticking_render_clock_by_hand_for_testing();

}
