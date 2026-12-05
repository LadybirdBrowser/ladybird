/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <LibFetch/Fetch/Infrastructure/FetchParams.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Responses.h>
#include <LibGC/Function.h>
#include <LibGC/Ptr.h>
#include <LibIPC/TransportHandle.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/HTML/SerializationRecords.h>
#include <LibWebCommon/ServiceWorker/ServiceWorkerTypes.h>

namespace Web::ServiceWorker {

// Handle Fetch returns null, for the request to go to the network, or a response.
using HandleFetchCallback = GC::Ref<GC::Function<void(RefPtr<Fetch::Infrastructure::Response>)>>;

// The steps to run if a fetch is stopped, aborted or terminated before Handle Fetch returns for its request. Handle
// Fetch never returns after them.
using HandleFetchCancelSteps = GC::Ptr<GC::Function<void(Optional<HTML::IPCSerializationRecord> const&)>>;

WEB_API HandleFetchCancelSteps handle_fetch(Page&, NonnullRefPtr<Fetch::Infrastructure::FetchParams const>, NonnullRefPtr<Fetch::Infrastructure::Request>, HandleFetchCallback);
WEB_API void service_worker_match_finished(ServiceWorkerRequestId, Optional<ServiceWorkerControllerMatch>);
WEB_API void service_worker_fetch_channel_ready(ServiceWorkerRequestId, bool should_skip_fetch_events, Optional<IPC::TransportHandle>);

// For an agent that goes away, whose waiting fetches would keep roots beyond the end of its heap.
void forget_handle_fetch_state_of_this_agent();

}
