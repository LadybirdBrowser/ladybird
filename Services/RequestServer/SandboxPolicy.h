/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <LibSandbox/Policy.h>

namespace RequestServer {

// The process that launches a RequestServer reads this as well as the RequestServer itself. The disk cache directory
// is the only place on disk the RequestServer may write to, and it has none without a disk cache.
inline Sandbox::Policy sandbox_policy(Vector<ByteString> const& certificates, Vector<ByteString> const& substituted_files, Optional<StringView> disk_cache_directory)
{
    Sandbox::Policy policy {
        .name = "net"sv,
        .network_access = Sandbox::NetworkAccess::Allowed,
    };
    for (auto const& certificate : certificates)
        policy.allow(certificate, Sandbox::Access::ReadOnly);
    for (auto const& file : substituted_files)
        policy.allow(file, Sandbox::Access::ReadOnly);
    if (disk_cache_directory.has_value())
        policy.allow(*disk_cache_directory, Sandbox::Access::ReadWrite);
    return policy;
}

}
