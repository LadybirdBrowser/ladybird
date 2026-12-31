/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16View.h>
#include <LibGfx/Direct3DContext.h>
#include <LibMediaCodecs/Direct3D12/D3D12DecodeProfile.h>
#include <SystemProbe/Direct3DDescription.h>

#include <AK/Windows.h>
#include <d3d12.h>
#include <d3d12video.h>
#include <dxgi1_4.h>
#include <wrl/client.h>

using Media::DecodeProfile;
using Microsoft::WRL::ComPtr;

static String describe_driver_version(IDXGIAdapter1& adapter)
{
    // Asking whether an adapter supports IDXGIDevice is how DXGI gives the version of its driver.
    LARGE_INTEGER version {};
    if (FAILED(adapter.CheckInterfaceSupport(__uuidof(IDXGIDevice), &version)))
        return {};
    return MUST(String::formatted("{}.{}.{}.{}", HIWORD(version.HighPart), LOWORD(version.HighPart), HIWORD(version.LowPart), LOWORD(version.LowPart)));
}

static void describe_video_decoding(PlatformFeatures::Direct3DFacts& facts, ID3D12Device& device)
{
    ComPtr<ID3D12VideoDevice> video_device;
    if (FAILED(device.QueryInterface(IID_PPV_ARGS(&video_device))))
        return;
    auto decodes = [&](DecodeProfile profile) { return Media::driver_decodes(*video_device.Get(), profile); };
    facts.h264 = { .decodes_8_bit = decodes(DecodeProfile::H264), .decodes_10_bit = false };
    facts.h265 = { .decodes_8_bit = decodes(DecodeProfile::HEVCMain), .decodes_10_bit = decodes(DecodeProfile::HEVCMain10) };
    facts.vp9 = { .decodes_8_bit = decodes(DecodeProfile::VP9), .decodes_10_bit = decodes(DecodeProfile::VP9Profile2TenBit) };
    facts.av1 = { .decodes_8_bit = decodes(DecodeProfile::AV1), .decodes_10_bit = decodes(DecodeProfile::AV1TenBit) };
}

Optional<PlatformFeatures::Direct3DFacts> describe_gpu_through_direct3d(Optional<Gfx::GpuDeviceIdentity> const& preferred_device)
{
    Optional<u64> adapter_luid;
    if (preferred_device.has_value())
        adapter_luid = preferred_device->direct3d_adapter_luid();
    auto context = Gfx::create_direct3d_context(adapter_luid);
    if (context.is_error()) {
        warnln("Could not create a Direct3D 12 device: {}", context.error());
        return {};
    }
    auto& adapter = *context.value()->adapter();
    auto& device = *context.value()->device();

    DXGI_ADAPTER_DESC1 description {};
    if (FAILED(adapter.GetDesc1(&description)))
        return {};

    PlatformFeatures::Direct3DFacts facts;
    facts.vendor_id = description.VendorId;
    facts.device_id = description.DeviceId;
    Utf16View device_name { reinterpret_cast<char16_t const*>(description.Description), wcsnlen(description.Description, ARRAYSIZE(description.Description)) };
    if (auto name = device_name.to_utf8(); !name.is_error())
        facts.device_name = name.release_value();
    facts.driver_version = describe_driver_version(adapter);
    facts.is_software_rasterizer = (description.Flags & DXGI_ADAPTER_FLAG_SOFTWARE) != 0;

    D3D12_FEATURE_DATA_ARCHITECTURE architecture {};
    if (SUCCEEDED(device.CheckFeatureSupport(D3D12_FEATURE_ARCHITECTURE, &architecture, sizeof(architecture))))
        facts.shares_memory_with_cpu = architecture.UMA;
    describe_video_decoding(facts, device);
    return facts;
}
