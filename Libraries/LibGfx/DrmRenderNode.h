/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Error.h>
#include <AK/Optional.h>
#include <AK/StringView.h>
#include <AK/Types.h>
#include <LibIPC/Forward.h>

namespace Gfx {

// The DRM render node through which a process reaches a GPU outside of the graphics API, by its device numbers. It is
// passed between processes on any platform, but only opens where the system has render nodes.
struct DrmRenderNode {
    u32 major { 0 };
    u32 minor { 0 };

    bool operator==(DrmRenderNode const&) const = default;

    // As major:minor.
    ByteString to_byte_string() const;
    static Optional<DrmRenderNode> from_string(StringView);

#ifdef USE_VULKAN_DMABUF_IMAGES
    static Optional<DrmRenderNode> from_device_path(char const*);

    // Opens the node for reading and writing, which only succeeds if it is the device these numbers name.
    ErrorOr<int> open() const;
#endif
};

}

namespace IPC {

template<>
ErrorOr<void> encode(Encoder&, Gfx::DrmRenderNode const&);

template<>
ErrorOr<Gfx::DrmRenderNode> decode(Decoder&);

}
