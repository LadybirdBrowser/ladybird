/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16String.h>
#include <AK/Vector.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibGC/HoldsNoCellEdges.h>
#include <LibHTTP/Header.h>
#include <LibIPC/Forward.h>
#include <LibURL/URL.h>
#include <LibWebCommon/Export.h>
#include <LibWebCommon/HTML/NavigationParamsDescriptor.h>
#include <LibWebCommon/HTML/Scripting/SerializedEnvironmentSettingsObject.h>
#include <LibWebCommon/HTML/SerializationRecords.h>
#include <LibWebCommon/HTML/WorkerAgentForward.h>
#include <LibWebCommon/HTML/WorkerTypes.h>
#include <LibWebCommon/StorageAPI/StorageKey.h>

namespace Web::HTML {

// Generous enough for a site that starts a worker per CPU core, as compute-heavy sites do. A worker on a thread costs
// less than a process, but still has a heap, JIT threads and connections to itself, and one page can start them all.
// The Browser allows this many per top-level site, and a WebContent process this many on its threads.
static constexpr size_t maximum_worker_count = 64;

struct WEBCOMMON_API WorkerAgentStartRequest {
    URL::URL url;
    AgentType agent_type { AgentType::DedicatedWorker };
    WorkerType type { WorkerType::Classic };
    RequestCredentials credentials { RequestCredentials::SameOrigin };
    String name;
    bool extended_lifetime { false };
    TransferDataEncoder outside_port;
    HostedEnvironmentSettings outside_settings;
    WorkerAgentOwnerToken owner_token { 0 };
};

using WorkerScriptBody = Variant<NavigationResponseBodyHandle, IPC::ChannelEnd<ServiceWorkerResponseBodySinkEndpoint>, Core::AnonymousBuffer>;

struct WEBCOMMON_API WorkerScriptResponse {
    GC_HOLDS_NO_CELL_EDGES;

    URL::URL url;
    u16 status { 200 };
    Vector<HTTP::Header> header_list;
    WorkerScriptBody body;
};

}

namespace IPC {

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::HTML::WorkerAgentStartRequest const&);

template<>
WEBCOMMON_API ErrorOr<Web::HTML::WorkerAgentStartRequest> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::HTML::WorkerScriptResponse const&);

template<>
WEBCOMMON_API ErrorOr<Web::HTML::WorkerScriptResponse> decode(Decoder&);

}
