/*
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Forward.h>
#include <AK/RefPtr.h>
#include <LibFetch/Fetch/Fetching/EngineFetching.h>
#include <LibGC/Forward.h>
#include <LibGC/Ptr.h>
#include <LibRequests/RequestTransferLease.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/Scripting/FetchClient.h>

namespace Web::Fetch::Fetching {

enum class UseParallelQueue {
    Yes,
    No,
};

enum class CreateResponseBodyTransferLease {
    Yes,
    No,
};

WEB_API GC::Ref<Infrastructure::FetchController> fetch(HTML::EnvironmentSettingsObject&, Infrastructure::Request&, Infrastructure::FetchAlgorithms const&, UseParallelQueue use_parallel_queue = UseParallelQueue::No, CreateResponseBodyTransferLease = CreateResponseBodyTransferLease::No);
// Fetch, started by script, whose realm the steps create the response's body streams in. It may be that of another
// world than the main one, which the settings object of its principal realm does not tell apart.
WEB_API GC::Ref<Infrastructure::FetchController> fetch(HTML::EnvironmentSettingsObject&, Infrastructure::Request&, Infrastructure::FetchAlgorithms const&, GC::Ref<GC::Function<GC::Ref<Streams::ReadableStream>()>> create_body_stream_steps);
// The controller of the fetch the fetch params are for, on the agent that started the fetch, while the fetch runs.
[[nodiscard]] WEB_API GC::Ref<Infrastructure::FetchController> fetch_controller_of(Infrastructure::FetchParams const&);
void main_fetch(Infrastructure::FetchParams const&, ContentSecurityPolicy::ViolationReporter const&, Engine::KnownHSTSHostProvider&);
void populate_request_from_client(Infrastructure::Request&, Optional<HTML::FetchClient> const& client);
// Marks resource timing as the report timing steps of a fetch of the request do, for a response that the request's
// client took from the HTTP memory cache without a fetch.
enum class TimingAllowPassed : u8 {
    No,
    Yes,
};
// NB: The status and header list are those of the stored response. Of a response that is opaque to the client, the
//     entry tells neither.
enum class ResponseIsOpaque : u8 {
    No,
    Yes,
};
void mark_resource_timing_of_stored_response(HTML::EnvironmentSettingsObject&, Infrastructure::Request const&, Infrastructure::Status, HTTP::HeaderList const&, u64 body_size, TimingAllowPassed, ResponseIsOpaque);
// Runs the steps of fetch response handover that follow the response's delivery to the agent that started the fetch.
void finish_fetch_response_handover(GC::Ref<Infrastructure::FetchController>, Engine::Event::ResponseDelivery);
// Creates an executor that runs a fetch engine on the current thread's event loop.
WEB_API NonnullRefPtr<Engine::FetchExecutor> create_inline_fetch_executor(NonnullRefPtr<Engine::NetworkActivityObservers const>);
// on_network_settled runs at most once: when the network completes the body, or with an error when the body fails
// or is stopped. report_network_activity, if given, hears the body's bytes and its end.
WEB_API GC::Ptr<Infrastructure::Body> adopt_navigation_response_body(HTML::EnvironmentSettingsObject&, Infrastructure::Response&, Optional<Utf16String> const& request_server_top_level_site, Requests::RequestTransferLeaseKey, RefPtr<Infrastructure::FetchTimingInfo>, GC::Ref<GC::Function<void(Optional<StringView> error)>> on_network_settled, GC::Ptr<GC::Function<void(Engine::Event::TransportActivity::Activity)>> report_network_activity);
WEB_API void clear_http_memory_cache();

}
