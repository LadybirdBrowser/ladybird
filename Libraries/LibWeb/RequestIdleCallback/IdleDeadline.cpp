/*
 * Copyright (c) 2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>

namespace Web::RequestIdleCallback {

// Called by Bindings/Rust/src/request_idle_callback/idle_deadline.rs.
extern "C" double web_request_idle_callback_idle_deadline_deadline(HTML::EnvironmentSettingsObject&);

double web_request_idle_callback_idle_deadline_deadline(HTML::EnvironmentSettingsObject& settings_object)
{
    // NB: The event loop deadline uses the shared monotonic clock, while now is relative to the global's time origin.
    return HighResolutionTime::relative_high_resolution_time(HTML::main_thread_event_loop().compute_deadline(), settings_object);
}

}
