/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>

namespace Web::Fetch::Infrastructure {

// Names one fetch controller, and only within the registry that issued it.
class FetchControllerToken {
public:
    FetchControllerToken(u64 registry_id, u64 serial)
        : m_registry_id(registry_id)
        , m_serial(serial)
    {
    }

    [[nodiscard]] u64 registry_id() const { return m_registry_id; }
    [[nodiscard]] u64 serial() const { return m_serial; }

    bool operator==(FetchControllerToken const&) const = default;

private:
    u64 m_registry_id { 0 };
    u64 m_serial { 0 };
};

}
