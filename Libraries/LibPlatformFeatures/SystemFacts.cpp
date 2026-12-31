/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/JsonValue.h>
#include <LibPlatformFeatures/SystemFacts.h>

namespace PlatformFeatures {

// Drivers name themselves however they like, so their strings are bounded before they reach reports. Vulkan's are at
// most 255 bytes, each of which may have become a three-byte replacement character.
static constexpr size_t maximum_string_length = 1024;

static JsonObject video_decode_to_json(VideoDecodeFacts const& facts)
{
    JsonObject object;
    object.set("supported"sv, facts.supported);
    object.set("dpb_and_output_coincide"sv, facts.dpb_and_output_coincide);
    object.set("dpb_and_output_distinct"sv, facts.dpb_and_output_distinct);
    object.set("dpb_supports_drm_format_modifiers"sv, facts.dpb_supports_drm_format_modifiers);
    return object;
}

static JsonObject ffmpeg_to_json(FFmpegFacts const& facts)
{
    JsonObject object;
    object.set("avcodec_version"sv, facts.avcodec_version);
    object.set("avutil_version"sv, facts.avutil_version);
    object.set("has_vulkan_decoder_for_its_version"sv, facts.has_vulkan_decoder_for_its_version);
    object.set("has_vaapi_decoder_for_its_version"sv, facts.has_vaapi_decoder_for_its_version);
    return object;
}

static JsonObject bit_depths_to_json(DecodableBitDepths const& facts)
{
    JsonObject object;
    object.set("decodes_8_bit"sv, facts.decodes_8_bit);
    object.set("decodes_10_bit"sv, facts.decodes_10_bit);
    return object;
}

static JsonObject vaapi_to_json(VAAPIFacts const& facts)
{
    JsonObject object;
    object.set("vendor"sv, facts.vendor);
    object.set("h264"sv, bit_depths_to_json(facts.h264));
    object.set("h265"sv, bit_depths_to_json(facts.h265));
    object.set("vp9"sv, bit_depths_to_json(facts.vp9));
    object.set("av1"sv, bit_depths_to_json(facts.av1));
    return object;
}

static JsonObject direct3d_to_json(Direct3DFacts const& facts)
{
    JsonObject object;
    object.set("vendor_id"sv, facts.vendor_id);
    object.set("device_id"sv, facts.device_id);
    object.set("device_name"sv, facts.device_name);
    object.set("driver_version"sv, facts.driver_version);
    object.set("is_software_rasterizer"sv, facts.is_software_rasterizer);
    object.set("shares_memory_with_cpu"sv, facts.shares_memory_with_cpu);
    object.set("h264"sv, bit_depths_to_json(facts.h264));
    object.set("h265"sv, bit_depths_to_json(facts.h265));
    object.set("vp9"sv, bit_depths_to_json(facts.vp9));
    object.set("av1"sv, bit_depths_to_json(facts.av1));
    return object;
}

String FFmpegFacts::avcodec_version_string() const
{
    return MUST(String::formatted("{}.{}.{}", avcodec_version >> 16, (avcodec_version >> 8) & 0xff, avcodec_version & 0xff));
}

Optional<u32> VAAPIFacts::mesa_version() const
{
    static constexpr auto prefix = "Mesa Gallium driver "sv;
    auto vendor_view = vendor.bytes_as_string_view();
    if (!vendor_view.starts_with(prefix))
        return {};
    auto version = vendor_view.substring_view(prefix.length());
    if (auto end = version.find_any_of(" -"sv); end.has_value())
        version = version.substring_view(0, *end);

    Array<u32, 3> parts {};
    size_t part_count = 0;
    for (auto part : version.split_view('.')) {
        if (part_count == parts.size())
            break;
        auto number = part.to_number<u32>();
        if (!number.has_value() || *number > 255)
            return {};
        parts[part_count++] = *number;
    }
    if (part_count < 2)
        return {};
    return packed_version(parts[0], parts[1], parts[2]);
}

Optional<StringView> OpenSSLFacts::openssl_version_from_curl_ssl_version(StringView ssl_version)
{
    // MultiSSL builds list every backend and parenthesize the inactive ones, in no particular order.
    for (auto backend : ssl_version.split_view(' ')) {
        if (backend.starts_with("OpenSSL/"sv))
            return backend.substring_view("OpenSSL/"sv.length());
    }
    return {};
}

static JsonObject openssl_to_json(OpenSSLFacts const& facts)
{
    JsonObject object;
    object.set("linked_version"sv, facts.linked_version);
    if (facts.curl_version.has_value())
        object.set("curl_version"sv, *facts.curl_version);
    return object;
}

JsonObject SystemFacts::to_json() const
{
    JsonObject object;
    if (gpu.has_value()) {
        JsonObject gpu_object;
        gpu_object.set("vendor_id"sv, gpu->vendor_id);
        gpu_object.set("device_id"sv, gpu->device_id);
        gpu_object.set("device_type"sv, gpu->device_type);
        gpu_object.set("device_name"sv, gpu->device_name);
        gpu_object.set("driver_id"sv, gpu->driver_id);
        gpu_object.set("driver_name"sv, gpu->driver_name);
        gpu_object.set("driver_info"sv, gpu->driver_info);
        gpu_object.set("driver_version"sv, gpu->driver_version);
        gpu_object.set("api_version"sv, gpu->api_version);
        gpu_object.set("device_identity"sv, gpu->device_identity);
        gpu_object.set("supports_ycbcr_sampling"sv, gpu->supports_ycbcr_sampling);
        if (gpu->cannot_decode_video_because.has_value())
            gpu_object.set("cannot_decode_video_because"sv, *gpu->cannot_decode_video_because);
        gpu_object.set("supports_video_maintenance2"sv, gpu->supports_video_maintenance2);
        gpu_object.set("h264"sv, video_decode_to_json(gpu->h264));
        gpu_object.set("h265"sv, video_decode_to_json(gpu->h265));
        gpu_object.set("vp9"sv, video_decode_to_json(gpu->vp9));
        gpu_object.set("av1"sv, video_decode_to_json(gpu->av1));
        object.set("gpu"sv, move(gpu_object));
    }
    if (vaapi.has_value())
        object.set("vaapi"sv, vaapi_to_json(*vaapi));
    if (direct3d.has_value())
        object.set("direct3d"sv, direct3d_to_json(*direct3d));
    if (bundled_ffmpeg.has_value())
        object.set("bundled_ffmpeg"sv, ffmpeg_to_json(*bundled_ffmpeg));
    if (system_ffmpeg.has_value())
        object.set("system_ffmpeg"sv, ffmpeg_to_json(*system_ffmpeg));
    if (openssl.has_value())
        object.set("openssl"sv, openssl_to_json(*openssl));
    return object;
}

static ErrorOr<bool> read_bool(JsonObject const& object, StringView key)
{
    auto value = object.get_bool(key);
    if (!value.has_value())
        return Error::from_string_literal("System facts are missing a boolean");
    return *value;
}

static ErrorOr<u32> read_u32(JsonObject const& object, StringView key)
{
    auto value = object.get_u32(key);
    if (!value.has_value())
        return Error::from_string_literal("System facts are missing a number");
    return *value;
}

static ErrorOr<String> read_string(JsonObject const& object, StringView key)
{
    auto value = object.get_string(key);
    if (!value.has_value())
        return Error::from_string_literal("System facts are missing a string");
    if (value->bytes().size() > maximum_string_length)
        return Error::from_string_literal("A string in the system facts is too long");
    return *value;
}

static ErrorOr<JsonObject const*> read_object(JsonObject const& object, StringView key)
{
    auto value = object.get_object(key);
    if (!value.has_value())
        return Error::from_string_literal("System facts are missing an object");
    return &value.value();
}

static ErrorOr<VideoDecodeFacts> video_decode_from_json(JsonObject const& object)
{
    VideoDecodeFacts facts;
    facts.supported = TRY(read_bool(object, "supported"sv));
    facts.dpb_and_output_coincide = TRY(read_bool(object, "dpb_and_output_coincide"sv));
    facts.dpb_and_output_distinct = TRY(read_bool(object, "dpb_and_output_distinct"sv));
    facts.dpb_supports_drm_format_modifiers = TRY(read_bool(object, "dpb_supports_drm_format_modifiers"sv));
    return facts;
}

static ErrorOr<FFmpegFacts> ffmpeg_from_json(JsonObject const& object)
{
    FFmpegFacts facts;
    facts.avcodec_version = TRY(read_u32(object, "avcodec_version"sv));
    facts.avutil_version = TRY(read_u32(object, "avutil_version"sv));
    facts.has_vulkan_decoder_for_its_version = TRY(read_bool(object, "has_vulkan_decoder_for_its_version"sv));
    facts.has_vaapi_decoder_for_its_version = TRY(read_bool(object, "has_vaapi_decoder_for_its_version"sv));
    return facts;
}

static ErrorOr<DecodableBitDepths> bit_depths_from_json(JsonObject const& object)
{
    DecodableBitDepths facts;
    facts.decodes_8_bit = TRY(read_bool(object, "decodes_8_bit"sv));
    facts.decodes_10_bit = TRY(read_bool(object, "decodes_10_bit"sv));
    return facts;
}

static ErrorOr<VAAPIFacts> vaapi_from_json(JsonObject const& object)
{
    VAAPIFacts facts;
    facts.vendor = TRY(read_string(object, "vendor"sv));
    facts.h264 = TRY(bit_depths_from_json(*TRY(read_object(object, "h264"sv))));
    facts.h265 = TRY(bit_depths_from_json(*TRY(read_object(object, "h265"sv))));
    facts.vp9 = TRY(bit_depths_from_json(*TRY(read_object(object, "vp9"sv))));
    facts.av1 = TRY(bit_depths_from_json(*TRY(read_object(object, "av1"sv))));
    return facts;
}

static ErrorOr<Direct3DFacts> direct3d_from_json(JsonObject const& object)
{
    Direct3DFacts facts;
    facts.vendor_id = TRY(read_u32(object, "vendor_id"sv));
    facts.device_id = TRY(read_u32(object, "device_id"sv));
    facts.device_name = TRY(read_string(object, "device_name"sv));
    facts.driver_version = TRY(read_string(object, "driver_version"sv));
    facts.is_software_rasterizer = TRY(read_bool(object, "is_software_rasterizer"sv));
    facts.shares_memory_with_cpu = TRY(read_bool(object, "shares_memory_with_cpu"sv));
    facts.h264 = TRY(bit_depths_from_json(*TRY(read_object(object, "h264"sv))));
    facts.h265 = TRY(bit_depths_from_json(*TRY(read_object(object, "h265"sv))));
    facts.vp9 = TRY(bit_depths_from_json(*TRY(read_object(object, "vp9"sv))));
    facts.av1 = TRY(bit_depths_from_json(*TRY(read_object(object, "av1"sv))));
    return facts;
}

static ErrorOr<OpenSSLFacts> openssl_from_json(JsonObject const& object)
{
    OpenSSLFacts facts;
    facts.linked_version = TRY(read_string(object, "linked_version"sv));
    if (object.has("curl_version"sv))
        facts.curl_version = TRY(read_string(object, "curl_version"sv));
    return facts;
}

ErrorOr<SystemFacts> SystemFacts::from_json(StringView json)
{
    auto value = TRY(JsonValue::from_string(json));
    if (!value.is_object())
        return Error::from_string_literal("System facts are not an object");
    return from_json(value.as_object());
}

ErrorOr<SystemFacts> SystemFacts::from_json(JsonObject const& object)
{
    SystemFacts facts;
    if (object.has("gpu"sv)) {
        auto const& gpu_object = *TRY(read_object(object, "gpu"sv));
        GpuFacts gpu;
        gpu.vendor_id = TRY(read_u32(gpu_object, "vendor_id"sv));
        gpu.device_id = TRY(read_u32(gpu_object, "device_id"sv));
        gpu.device_type = TRY(read_u32(gpu_object, "device_type"sv));
        gpu.device_name = TRY(read_string(gpu_object, "device_name"sv));
        gpu.driver_id = TRY(read_u32(gpu_object, "driver_id"sv));
        gpu.driver_name = TRY(read_string(gpu_object, "driver_name"sv));
        gpu.driver_info = TRY(read_string(gpu_object, "driver_info"sv));
        gpu.driver_version = TRY(read_u32(gpu_object, "driver_version"sv));
        gpu.api_version = TRY(read_u32(gpu_object, "api_version"sv));
        gpu.device_identity = TRY(read_string(gpu_object, "device_identity"sv));
        gpu.supports_ycbcr_sampling = TRY(read_bool(gpu_object, "supports_ycbcr_sampling"sv));
        if (gpu_object.has("cannot_decode_video_because"sv))
            gpu.cannot_decode_video_because = TRY(read_string(gpu_object, "cannot_decode_video_because"sv));
        gpu.supports_video_maintenance2 = TRY(read_bool(gpu_object, "supports_video_maintenance2"sv));
        gpu.h264 = TRY(video_decode_from_json(*TRY(read_object(gpu_object, "h264"sv))));
        gpu.h265 = TRY(video_decode_from_json(*TRY(read_object(gpu_object, "h265"sv))));
        gpu.vp9 = TRY(video_decode_from_json(*TRY(read_object(gpu_object, "vp9"sv))));
        gpu.av1 = TRY(video_decode_from_json(*TRY(read_object(gpu_object, "av1"sv))));
        facts.gpu = move(gpu);
    }
    if (object.has("vaapi"sv))
        facts.vaapi = TRY(vaapi_from_json(*TRY(read_object(object, "vaapi"sv))));
    if (object.has("direct3d"sv))
        facts.direct3d = TRY(direct3d_from_json(*TRY(read_object(object, "direct3d"sv))));
    if (object.has("bundled_ffmpeg"sv))
        facts.bundled_ffmpeg = TRY(ffmpeg_from_json(*TRY(read_object(object, "bundled_ffmpeg"sv))));
    if (object.has("system_ffmpeg"sv))
        facts.system_ffmpeg = TRY(ffmpeg_from_json(*TRY(read_object(object, "system_ffmpeg"sv))));
    if (object.has("openssl"sv))
        facts.openssl = TRY(openssl_from_json(*TRY(read_object(object, "openssl"sv))));
    return facts;
}

}
