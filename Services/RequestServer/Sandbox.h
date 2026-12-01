/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Error.h>
#include <AK/Optional.h>
#include <AK/Platform.h>
#include <AK/StringView.h>
#include <AK/Vector.h>
#include <RequestServer/SandboxPolicy.h>

#if !defined(AK_OS_LINUX) && !defined(AK_OS_MACOS)
#    include <LibSandbox/Sandbox.h>
#    include <RequestServer/ResourceSubstitutionMap.h>
#endif

namespace RequestServer {

#if defined(AK_OS_LINUX) || defined(AK_OS_MACOS)
// Linux and macOS have a process confine itself, and each has the RequestServer reach things of its own.
// The disk cache directory is the only place on disk this process may write to, and it has none without a disk cache.
[[nodiscard]] ErrorOr<void> apply_sandbox(StringView mach_server_name, Vector<ByteString> const& certificates, Optional<StringView> disk_cache_directory);
#else
[[nodiscard]] inline ErrorOr<void> apply_sandbox(StringView, Vector<ByteString> const& certificates, Optional<StringView> disk_cache_directory)
{
    auto substituted_files = g_resource_substitution_map ? g_resource_substitution_map->file_paths() : Vector<ByteString> {};
    return Sandbox::enter(sandbox_policy(certificates, substituted_files, disk_cache_directory));
}
#endif

}
