/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/JsonObject.h>
#include <AK/Optional.h>
#include <AK/String.h>

namespace PlatformFeatures {

// What the GPU can do when decoding one codec through Vulkan, for its most common 8-bit 4:2:0 profile.
struct VideoDecodeFacts {
    bool supported { false };
    // VK_VIDEO_DECODE_CAPABILITY_DPB_AND_OUTPUT_COINCIDE_BIT_KHR and _DISTINCT_BIT_KHR.
    bool dpb_and_output_coincide { false };
    bool dpb_and_output_distinct { false };
    // Whether any format for images used only as references can be tiled under a DRM format modifier.
    bool dpb_supports_drm_format_modifiers { false };

    bool operator==(VideoDecodeFacts const&) const = default;
};

// The GPU that presents, as Vulkan describes it.
struct GpuFacts {
    u32 vendor_id { 0 };
    u32 device_id { 0 };
    // VkPhysicalDeviceType, which tells hardware GPUs apart from CPU software rasterizers such as llvmpipe.
    u32 device_type { 0 };
    String device_name;
    // VkDriverId, which tells apart drivers for the same vendor's hardware.
    u32 driver_id { 0 };
    String driver_name;
    String driver_info;
    // Encoded by each driver in its own way, so it is only compared alongside the driver ID.
    u32 driver_version { 0 };
    u32 api_version { 0 };
    String device_identity;

    bool supports_ycbcr_sampling { false };
    // Set when the device lacks something decoding through FFmpeg needs.
    Optional<String> cannot_decode_video_because;
    bool supports_video_maintenance2 { false };
    VideoDecodeFacts h264;
    VideoDecodeFacts h265;
    VideoDecodeFacts vp9;
    VideoDecodeFacts av1;

    bool operator==(GpuFacts const&) const = default;
};

// Versions are packed like FFmpeg's AV_VERSION_INT, so that they compare as numbers.
constexpr u32 packed_version(u32 major, u32 minor, u32 micro) { return major << 16 | minor << 8 | micro; }

struct FFmpegFacts {
    static constexpr u32 version(u32 major, u32 minor, u32 micro) { return packed_version(major, minor, micro); }

    u32 avcodec_version { 0 };
    u32 avutil_version { 0 };
    // Whether this build has a Vulkan decoder compiled against headers that match the library's version.
    bool has_vulkan_decoder_for_its_version { false };
    // The same for the VA-API decoder.
    bool has_vaapi_decoder_for_its_version { false };

    String avcodec_version_string() const;

    bool operator==(FFmpegFacts const&) const = default;
};

// The OpenSSL that Ladybird links, and the one that curl uses. RequestServer configures curl's SSL_CTX through its own
// OpenSSL, which is only sound when the two are the same library: a system curl can load another one, for instance once
// the system has moved on to a newer OpenSSL than the one Ladybird was built against.
struct OpenSSLFacts {
    // As major.minor.patch, which is how curl names the OpenSSL it uses.
    String linked_version;
    // Empty when curl uses another TLS library.
    Optional<String> curl_version;

    bool operator==(OpenSSLFacts const&) const = default;

    bool curl_uses_another_openssl() const { return curl_version.has_value() && *curl_version != linked_version; }

    // Picks the OpenSSL version out of curl_version_info()'s ssl_version, which names the TLS library curl uses first, as
    // in "OpenSSL/3.5.1" or "OpenSSL/3.5.1 (GnuTLS/3.8.9)". Empty when that library is not OpenSSL.
    static Optional<StringView> openssl_version_from_curl_ssl_version(StringView);
};

// Which 4:2:0 bit depths a driver decodes one codec's most common profiles into.
struct DecodableBitDepths {
    bool decodes_8_bit { false };
    bool decodes_10_bit { false };

    bool supported() const { return decodes_8_bit || decodes_10_bit; }

    bool operator==(DecodableBitDepths const&) const = default;
};

// The VA-API driver for the GPU that presents.
struct VAAPIFacts {
    String vendor;
    DecodableBitDepths h264;
    DecodableBitDepths h265;
    DecodableBitDepths vp9;
    DecodableBitDepths av1;

    bool operator==(VAAPIFacts const&) const = default;

    // The version of Mesa a Gallium driver names in its vendor string, as in "Mesa Gallium driver 24.2.3-arch1.1 for
    // AMD Radeon RX 6800 (radeonsi, ...)". Empty for other drivers.
    Optional<u32> mesa_version() const;
};

// The GPU that the Compositor picks through Direct3D, unless something names another.
struct Direct3DFacts {
    u32 vendor_id { 0 };
    u32 device_id { 0 };
    String device_name;
    // In the form that Windows gives it for every vendor, which can differ from the one the vendor advertises.
    String driver_version;
    bool is_software_rasterizer { false };
    bool shares_memory_with_cpu { false };
    DecodableBitDepths h264;
    DecodableBitDepths h265;
    DecodableBitDepths vp9;
    DecodableBitDepths av1;

    bool operator==(Direct3DFacts const&) const = default;
};

// Everything the blocklist decides from, collected by the system probe.
struct SystemFacts {
    Optional<GpuFacts> gpu;
    Optional<VAAPIFacts> vaapi;
    Optional<Direct3DFacts> direct3d;
    Optional<FFmpegFacts> bundled_ffmpeg;
    Optional<FFmpegFacts> system_ffmpeg;
    Optional<OpenSSLFacts> openssl;
    // Set instead of the facts when the probe crashed, hung or reported something unreadable. Never serialized.
    Optional<String> probe_failure;

    bool operator==(SystemFacts const&) const = default;

    JsonObject to_json() const;
    static ErrorOr<SystemFacts> from_json(StringView);
    static ErrorOr<SystemFacts> from_json(JsonObject const&);
};

}
