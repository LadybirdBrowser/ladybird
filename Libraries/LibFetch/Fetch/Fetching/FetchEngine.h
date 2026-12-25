/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullRefPtr.h>
#include <LibFetch/Export.h>
#include <LibFetch/Fetch/Engine/EngineCommandSink.h>
#include <LibFetch/Fetch/Engine/FetchEngineRecord.h>
#include <LibFetch/Fetch/Engine/FetchExecutor.h>
#include <LibFetch/Fetch/Engine/NetworkActivityObservers.h>

namespace Web::Fetch::Fetching {

// Handles the commands posted for the fetches of the agent on whose thread it runs.
class FETCH_API FetchEngine final : public Engine::EngineCommandSink {
public:
    FetchEngine(NonnullRefPtr<Engine::NetworkActivityObservers const>, NonnullOwnPtr<Engine::FetchEngineRecords::Agent>);

    virtual void attach_to_executor(Engine::FetchExecutor& executor) override { m_records.attach_to_executor(executor); }
    virtual void handle_command(Engine::EngineCommand) override;
    virtual void release_network_loaders() override { m_records.release_network_loaders(); }

private:
    NonnullRefPtr<Engine::NetworkActivityObservers const> m_network_activity_observers;
    Engine::FetchEngineRecords m_records;
};

}
