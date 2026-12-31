/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Assertions.h>
#include <AK/StdLibExtras.h>
#include <AK/Types.h>

#include <AK/Windows.h>
#include <d3d12.h>
#include <d3d12video.h>

namespace Media {

enum class DecodeProfile : u8 {
    VP9,
    VP9Profile2TenBit,
    AV1,
    AV1TenBit,
    H264,
    HEVCMain,
    HEVCMain10,
    Count,
};

static_assert(to_underlying(DecodeProfile::VP9) == 0);
static_assert(to_underlying(DecodeProfile::VP9Profile2TenBit) == 1);
static_assert(to_underlying(DecodeProfile::AV1) == 2);
static_assert(to_underlying(DecodeProfile::AV1TenBit) == 3);
static_assert(to_underlying(DecodeProfile::H264) == 4);
static_assert(to_underlying(DecodeProfile::HEVCMain) == 5);
static_assert(to_underlying(DecodeProfile::HEVCMain10) == 6);
static_assert(to_underlying(DecodeProfile::Count) == 7);

struct ProfileAndFormat {
    GUID profile;
    DXGI_FORMAT format;
};

inline ProfileAndFormat profile_and_format_of(DecodeProfile decode_profile)
{
    switch (decode_profile) {
    case DecodeProfile::VP9:
        return { D3D12_VIDEO_DECODE_PROFILE_VP9, DXGI_FORMAT_NV12 };
    case DecodeProfile::VP9Profile2TenBit:
        return { D3D12_VIDEO_DECODE_PROFILE_VP9_10BIT_PROFILE2, DXGI_FORMAT_P010 };
    case DecodeProfile::AV1:
        return { D3D12_VIDEO_DECODE_PROFILE_AV1_PROFILE0, DXGI_FORMAT_NV12 };
    case DecodeProfile::AV1TenBit:
        return { D3D12_VIDEO_DECODE_PROFILE_AV1_PROFILE0, DXGI_FORMAT_P010 };
    case DecodeProfile::H264:
        return { D3D12_VIDEO_DECODE_PROFILE_H264, DXGI_FORMAT_NV12 };
    case DecodeProfile::HEVCMain:
        return { D3D12_VIDEO_DECODE_PROFILE_HEVC_MAIN, DXGI_FORMAT_NV12 };
    case DecodeProfile::HEVCMain10:
        return { D3D12_VIDEO_DECODE_PROFILE_HEVC_MAIN10, DXGI_FORMAT_P010 };
    case DecodeProfile::Count:
        break;
    }
    VERIFY_NOT_REACHED();
}

inline bool driver_decodes(ID3D12VideoDevice& video_device, DecodeProfile decode_profile)
{
    auto [profile, format] = profile_and_format_of(decode_profile);
    // The size only has to be one the driver decodes for every profile it supports.
    D3D12_FEATURE_DATA_VIDEO_DECODE_SUPPORT support {};
    support.Configuration.DecodeProfile = profile;
    support.Configuration.BitstreamEncryption = D3D12_BITSTREAM_ENCRYPTION_TYPE_NONE;
    support.Configuration.InterlaceType = D3D12_VIDEO_FRAME_CODED_INTERLACE_TYPE_NONE;
    support.Width = 1280;
    support.Height = 720;
    support.DecodeFormat = format;
    support.FrameRate = { 30, 1 };
    if (FAILED(video_device.CheckFeatureSupport(D3D12_FEATURE_VIDEO_DECODE_SUPPORT, &support, sizeof(support))))
        return false;
    return (support.SupportFlags & D3D12_VIDEO_DECODE_SUPPORT_FLAG_SUPPORTED) != 0;
}

}
