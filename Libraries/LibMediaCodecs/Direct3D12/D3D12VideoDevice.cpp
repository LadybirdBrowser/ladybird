/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteString.h>
#include <AK/GenericShorthands.h>
#include <AK/Mutex.h>
#include <AK/NeverDestroyed.h>
#include <AK/Random.h>
#include <AK/StdLibExtras.h>
#include <LibMediaCodecs/Direct3D12/D3D12VideoDevice.h>
#include <LibMediaCodecs/GpuDeviceFailure.h>

#include <AK/Windows.h>
#include <d3d12.h>
#include <d3d12video.h>
#include <wrl/client.h>

namespace Media {

using Microsoft::WRL::ComPtr;

static D3D12VideoDevice* s_the;

namespace {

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

ProfileAndFormat profile_and_format_of(DecodeProfile decode_profile)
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

Optional<DecodeProfile> decode_profile_for(ParsedCodec const& codec)
{
    switch (codec.codec_id()) {
    case CodecID::VP9: {
        auto parameters = codec.vp9_parameters();
        if (!parameters.has_value() || parameters.value().profile == 0)
            return DecodeProfile::VP9;
        if (parameters.value().profile == 2 && parameters.value().bit_depth == 10)
            return DecodeProfile::VP9Profile2TenBit;
        return {};
    }
    case CodecID::AV1: {
        auto parameters = codec.av1_parameters();
        if (!parameters.has_value())
            return DecodeProfile::AV1;
        if (parameters.value().profile != 0 || parameters.value().bit_depth > 10)
            return {};
        if (parameters.value().bit_depth > 8)
            return DecodeProfile::AV1TenBit;
        return DecodeProfile::AV1;
    }
    case CodecID::H264: {
        auto parameters = codec.h264_parameters();
        if (!parameters.has_value())
            return DecodeProfile::H264;
        auto profile = parameters.value().profile();
        using Profile = Codecs::H264::Profile;
        if (!profile.has_value() || !first_is_one_of(profile.value(), Profile::Baseline, Profile::Main, Profile::High))
            return {};
        return DecodeProfile::H264;
    }
    case CodecID::H265: {
        auto parameters = codec.h265_parameters();
        if (!parameters.has_value())
            return DecodeProfile::HEVCMain;
        auto profile = parameters.value().profile();
        using Profile = Codecs::H265::Profile;
        if (profile == Profile::Main)
            return DecodeProfile::HEVCMain;
        if (profile == Profile::Main10)
            return DecodeProfile::HEVCMain10;
        return {};
    }
    default:
        return {};
    }
}

bool driver_decodes(ID3D12VideoDevice& video_device, DecodeProfile decode_profile)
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

ErrorOr<void> D3D12VideoDevice::create_for_process(Gfx::GpuDeviceIdentity const& identity)
{
    VERIFY(s_the == nullptr);

    auto adapter_luid = identity.direct3d_adapter_luid();
    if (!adapter_luid.has_value())
        return Error::from_string_literal("The GPU is not named by a Direct3D adapter's LUID");

    auto context = TRY(Gfx::create_direct3d_context(adapter_luid.value()));
    ComPtr<ID3D12VideoDevice> video_device;
    if (FAILED(context->device()->QueryInterface(IID_PPV_ARGS(&video_device))))
        return Error::from_string_literal("The adapter cannot decode video through Direct3D 12");

    u32 decodable_profiles = 0;
    for (u8 profile = 0; profile < to_underlying(DecodeProfile::Count); profile++) {
        if (driver_decodes(*video_device.Get(), static_cast<DecodeProfile>(profile)))
            decodable_profiles |= 1u << profile;
    }

    s_the = new D3D12VideoDevice(move(context), video_device.Detach(), decodable_profiles);
    return {};
}

D3D12VideoDevice* D3D12VideoDevice::the()
{
    return s_the;
}

D3D12VideoDevice::D3D12VideoDevice(NonnullRefPtr<Gfx::Direct3DContext> context, ID3D12VideoDevice* video_device, u32 decodable_profiles)
    : m_context(move(context))
    , m_video_device(video_device)
    , m_decodable_profiles(decodable_profiles)
{
}

bool D3D12VideoDevice::decodes(ParsedCodec const& codec) const
{
    auto decode_profile = decode_profile_for(codec);
    if (!decode_profile.has_value())
        return false;
    return (m_decodable_profiles & (1u << to_underlying(decode_profile.value()))) != 0;
}

void D3D12VideoDevice::end_process_if_removed() const
{
    auto reason = device()->GetDeviceRemovedReason();
    if (reason != S_OK)
        end_process_after_gpu_device_failure(ByteString::formatted("The Direct3D 12 device was removed with reason {:#x}", static_cast<u32>(reason)));
}

ErrorOr<u8> D3D12VideoDevice::bit_depth_of_video_texture(ID3D12Resource& texture)
{
    auto description = texture.GetDesc();
    if (description.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D || description.DepthOrArraySize != 1)
        return Error::from_string_literal("A video texture must be a single 2D texture");
    if (description.MipLevels != 1 || description.SampleDesc.Count != 1)
        return Error::from_string_literal("A video texture must have one mip level and one sample");
    if ((description.Flags & D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE) != 0)
        return Error::from_string_literal("A video texture must be one that shaders can sample");
    if (description.Format == DXGI_FORMAT_NV12)
        return 8;
    if (description.Format == DXGI_FORMAT_P010)
        return 10;
    return Error::from_string_literal("A video texture must be NV12 or P010");
}

ErrorOr<NonnullRefPtr<VideoSurface>> D3D12VideoDevice::share_texture(ID3D12Resource& texture) const
{
    auto bit_depth = TRY(bit_depth_of_video_texture(texture));

    HANDLE shared_handle = nullptr;
    auto result = device()->CreateSharedHandle(&texture, nullptr, GENERIC_ALL, nullptr, &shared_handle);
    if (FAILED(result))
        return Error::from_windows_error(result);

    auto description = texture.GetDesc();
    Gfx::IntSize size { static_cast<int>(description.Width), static_cast<int>(description.Height) };
    return VideoSurface::create_from_shared_texture(get_random<u64>(), Core::Handle::adopt(shared_handle), size, bit_depth);
}

}

static_assert(IsPOD<LadybirdMediaD3D12VideoDevice>);
static_assert(sizeof(LadybirdMediaD3D12VideoDevice) == 16);
static_assert(offsetof(LadybirdMediaD3D12VideoDevice, decodable_profiles) == 8);

bool ladybird_media_d3d12_video_device(LadybirdMediaD3D12VideoDevice* device)
{
    auto* the_device = Media::D3D12VideoDevice::the();
    if (the_device == nullptr)
        return false;
    *device = { .device = the_device->device(), .decodable_profiles = the_device->decodable_profiles() };
    return true;
}

bool ladybird_media_d3d12_video_device_create_for_testing()
{
    static NeverDestroyed<Mutex> mutex;
    MutexLocker locker { *mutex };
    if (Media::D3D12VideoDevice::the() != nullptr)
        return true;

    auto context = Gfx::create_direct3d_context();
    if (context.is_error())
        return false;
    auto adapter_luid = context.value()->adapter_luid();
    if (auto result = Media::D3D12VideoDevice::create_for_process(Gfx::GpuDeviceIdentity::from_direct3d_adapter_luid(adapter_luid)); result.is_error()) {
        warnln("Could not create a Direct3D 12 device for decoding video: {}", result.error());
        return false;
    }
    return true;
}
