/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ThreadID.h>
#include <AK/WeakPtr.h>
#include <LibFetch/Fetch/Engine/EngineEventSink.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Export.h>
#include <LibWeb/Fetch/Infrastructure/FetchControllerRegistry.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/Fetch/Infrastructure/FetchControllerToken.h>

namespace Web::Fetch::Fetching {

// Receives a fetch's events on the agent that started the fetch, without keeping the fetch's controller alive. Drops an
// event that comes after the fetch's end, or once the controller is gone.
class WEB_API FetchEventSink final : public Engine::EngineEventSink {
public:
    explicit FetchEventSink(Infrastructure::FetchController const&);

    virtual void handle_event(Engine::EngineEvent) override;

private:
    [[nodiscard]] GC::Ptr<Infrastructure::FetchController> controller() const;

    Infrastructure::FetchControllerToken m_controller_token;
    WeakPtr<Infrastructure::FetchControllerRegistry> m_controller_registry;
    AK::ThreadID m_agent_thread_id { AK::ThreadID::current() };
    bool m_fetch_ended { false };
};

void report_response_completed_to_observers(Infrastructure::FetchController&, Infrastructure::Response const&, Infrastructure::FetchTimingInfo const&);

}
