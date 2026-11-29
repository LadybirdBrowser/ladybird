/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibFetch/Export.h>
#include <LibFetch/Fetch/Engine/FetchExecutor.h>

namespace Web::Fetch::Engine {

// Runs the engine as deferred work of the loop its services name.
class FETCH_API InlineFetchExecutor final : public FetchExecutor {
public:
    static NonnullRefPtr<InlineFetchExecutor> create(FetchExecutorServices, NonnullOwnPtr<EngineCommandSink>);

private:
    InlineFetchExecutor(FetchExecutorServices, NonnullOwnPtr<EngineCommandSink>);

    virtual bool post_task(Function<void()>) override;
};

}
