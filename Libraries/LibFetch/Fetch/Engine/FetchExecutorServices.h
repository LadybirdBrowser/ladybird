/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullRefPtr.h>
#include <LibCore/EventLoop.h>
#include <LibFetch/Fetch/Engine/AuthenticationEntries.h>
#include <LibFetch/Fetch/Engine/KnownHSTSHostProvider.h>
#include <LibFetch/Fetch/Infrastructure/PreflightCache.h>

namespace Web::Fetch::Engine {

struct FetchExecutorServices {
    // Commands are posted to it; one posted after its death is dropped.
    NonnullRefPtr<Core::WeakEventLoopReference> event_loop;
    NonnullRefPtr<KnownHSTSHostProvider> known_hsts_host_provider;
    NonnullRefPtr<AuthenticationEntries> authentication_entries;
    NonnullRefPtr<Infrastructure::PreflightCache> preflight_cache;
};

}
