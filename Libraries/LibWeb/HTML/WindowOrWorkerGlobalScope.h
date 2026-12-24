/*
 * Copyright (c) 2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2023, Luke Wilde <lukew@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Forward.h>
#include <AK/Optional.h>
#include <LibGC/Ptr.h>
#include <LibURL/Origin.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/webappapis.html#windoworworkerglobalscope

WEB_API void clear_map_of_active_timers(EnvironmentSettingsObject&);

enum class CheckIfPerformanceBufferIsFull : u8 {
    No,
    Yes,
};

void queue_performance_entry(EnvironmentSettingsObject&, GC::Ref<PerformanceTimeline::PerformanceEntry> new_entry);
void add_performance_entry(EnvironmentSettingsObject&, GC::Ref<PerformanceTimeline::PerformanceEntry> new_entry, CheckIfPerformanceBufferIsFull = CheckIfPerformanceBufferIsFull::No);

WEB_API void forcibly_close_all_event_sources(EnvironmentSettingsObject&);

void close_all_idb_connections(EnvironmentSettingsObject&);

enum class AffectedAnyWebSockets : u8 {
    No,
    Yes,
};
AffectedAnyWebSockets make_disappear_all_web_sockets(EnvironmentSettingsObject&);

void set_has_pending_activity(EnvironmentSettingsObject&, DOM::EventTarget&, bool has_pending_activity);
bool has_pending_activity(EnvironmentSettingsObject&, DOM::EventTarget const&);
void clear_objects_with_pending_activity(EnvironmentSettingsObject&);

Optional<URL::Origin> window_or_worker_global_scope_extract_an_origin(EnvironmentSettingsObject const&);

WEB_API void set_experimental_interfaces_exposed(bool);
bool expose_experimental_interfaces();
bool expose_experimental_interface(EnvironmentSettingsObject const&, StringView name);

}
