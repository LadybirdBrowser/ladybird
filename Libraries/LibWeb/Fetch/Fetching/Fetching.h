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
#include <LibWeb/Fetch/Infrastructure/FetchAlgorithms.h>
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

// Script may see the response in the realm of another world than the main one, which the settings object does not tell
// apart. The body streams of the response are created in the body stream realm then.
WEB_API GC::Ref<Infrastructure::FetchController> fetch(HTML::EnvironmentSettingsObject&, Infrastructure::Request&, Infrastructure::FetchAlgorithms const&, UseParallelQueue use_parallel_queue = UseParallelQueue::No, CreateResponseBodyTransferLease = CreateResponseBodyTransferLease::No, GC::Ptr<GC::Cell> body_stream_realm = {});
using ProcessResponseConsumeBodyFunction = GC::Function<Infrastructure::FetchAlgorithms::ProcessResponseConsumeBodyFunction::FunctionType>;
// Runs the steps, the cell of a ProcessResponseConsumeBodySteps in Libraries/LibWeb/Bindings/Rust/src/fetch/fetching.rs.
GC::Ref<ProcessResponseConsumeBodyFunction> create_process_response_consume_body(GC::Cell& steps);
// The controller of the fetch the fetch params are for, on the agent that started the fetch, while the fetch runs.
[[nodiscard]] WEB_API GC::Ref<Infrastructure::FetchController> fetch_controller_of(Infrastructure::FetchParams const&);
void main_fetch(Infrastructure::FetchParams const&, ContentSecurityPolicy::ViolationReporter const&, Engine::KnownHSTSHostProvider&);
void populate_request_from_client(Infrastructure::Request&, Optional<HTML::FetchClient> const& client);
// Runs the steps of fetch response handover that follow the response's delivery to the agent that started the fetch.
void finish_fetch_response_handover(GC::Ref<Infrastructure::FetchController>, Engine::Event::ResponseDelivery);
// Creates an executor that runs a fetch engine on the current thread's event loop.
WEB_API NonnullRefPtr<Engine::FetchExecutor> create_inline_fetch_executor(NonnullRefPtr<Engine::NetworkActivityObservers const>);
// on_network_settled runs at most once: when the network completes the body, or with an error when the body fails
// or is stopped. report_network_activity, if given, hears the body's bytes and its end.
WEB_API GC::Ptr<Infrastructure::Body> adopt_navigation_response_body(HTML::EnvironmentSettingsObject&, Infrastructure::Response&, Optional<Utf16String> const& request_server_top_level_site, Requests::RequestTransferLeaseKey, RefPtr<Infrastructure::FetchTimingInfo>, GC::Ref<GC::Function<void(Optional<StringView> error)>> on_network_settled, GC::Ptr<GC::Function<void(Engine::Event::TransportActivity::Activity)>> report_network_activity);
WEB_API void clear_http_memory_cache();

}
