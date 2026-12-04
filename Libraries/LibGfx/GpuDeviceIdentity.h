/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/ByteString.h>
#include <AK/Optional.h>
#include <AK/StringView.h>
#include <LibIPC/Forward.h>

namespace Gfx {

// Names a GPU across processes, since memory that one process shares from a GPU can only be imported on the same one.
// The bytes are whatever the graphics API identifies the device and its driver by. They are only compared, except for
// Direct3D's, which name the adapter to open.
struct GpuDeviceIdentity {
    static constexpr size_t MAXIMUM_BYTE_COUNT = 64;

    ByteBuffer bytes;

    bool operator==(GpuDeviceIdentity const&) const = default;

    ByteString to_byte_string() const;
    static Optional<GpuDeviceIdentity> from_string(StringView);

    // Direct3D names an adapter by its LUID, which stays the same until the system restarts or the driver is replaced.
    static GpuDeviceIdentity from_direct3d_adapter_luid(u64);
    Optional<u64> direct3d_adapter_luid() const;
};

}

namespace IPC {

template<>
ErrorOr<void> encode(Encoder&, Gfx::GpuDeviceIdentity const&);

template<>
ErrorOr<Gfx::GpuDeviceIdentity> decode(Decoder&);

}
