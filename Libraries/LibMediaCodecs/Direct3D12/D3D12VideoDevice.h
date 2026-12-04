/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Platform.h>

#ifdef AK_OS_WINDOWS

#    include <AK/Error.h>
#    include <AK/Noncopyable.h>
#    include <AK/NonnullRefPtr.h>
#    include <AK/kmalloc.h>
#    include <LibGfx/Direct3DContext.h>
#    include <LibGfx/GpuDeviceIdentity.h>
#    include <LibMediaCodecs/CodecParameters.h>
#    include <LibMediaCodecs/Export.h>
#    include <LibMediaCodecs/VideoSurface.h>

struct ID3D12Device;
struct ID3D12Resource;
struct ID3D12VideoDevice;

namespace Media {

// A Direct3D 12 device for decoding video into textures that another process samples. One serves every decoder in a
// process, and outlives every frame decoded on it.
class MEDIACODECS_API D3D12VideoDevice {
    AK_MAKE_NONCOPYABLE(D3D12VideoDevice);
    AK_MAKE_NONMOVABLE(D3D12VideoDevice);

public:
    AK_ALLOC_WITH_KMALLOC;

    // Decoding happens on the adapter that will display the frames, so it is named by the process that displays them.
    // The device is created before the sandbox applies, and is never destroyed.
    static ErrorOr<void> create_for_process(Gfx::GpuDeviceIdentity const&);
    static D3D12VideoDevice* the();

    ID3D12Device* device() const { return m_context->device(); }
    ID3D12VideoDevice* video_device() const { return m_video_device; }

    // Whether the driver decodes the stream's profile at its bit depth, into NV12 or P010.
    bool decodes(ParsedCodec const&) const;

    // No decoder can recover from the device being removed, so the process ends once it has been.
    void end_process_if_removed() const;

    // Shares an NV12 or P010 texture that frames are decoded into, so that another process can sample it.
    ErrorOr<NonnullRefPtr<VideoSurface>> share_texture(ID3D12Resource&) const;

    // Fails unless the texture is a single NV12 or P010 texture that can be sampled.
    static ErrorOr<u8> bit_depth_of_video_texture(ID3D12Resource&);

private:
    D3D12VideoDevice(NonnullRefPtr<Gfx::Direct3DContext>, ID3D12VideoDevice*, u32 decodable_profiles);

    NonnullRefPtr<Gfx::Direct3DContext> m_context;
    ID3D12VideoDevice* m_video_device { nullptr };
    // One bit for each DecodeProfile that the driver decodes.
    u32 m_decodable_profiles { 0 };
};

}

#endif
