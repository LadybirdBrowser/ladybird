/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Atomic.h>
#include <LibCore/AccessBroker.h>

namespace Core {

// NB: Any thread may open a file, so any thread may ask for the broker.
static Atomic<AccessBroker*> s_access_broker { nullptr };

AccessBroker* AccessBroker::the()
{
    return s_access_broker.load(AK::MemoryOrder::memory_order_acquire);
}

void AccessBroker::install(AccessBroker& broker)
{
    AccessBroker* expected = nullptr;
    auto installed = s_access_broker.compare_exchange_strong(expected, &broker, AK::MemoryOrder::memory_order_acq_rel);
    VERIFY(installed);
}

}
