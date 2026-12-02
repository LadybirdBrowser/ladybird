/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AllOf.h>
#include <AK/CharacterTypes.h>
#include <AK/StringBuilder.h>
#include <LibGfx/LinuxDmaBufHandle.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>

#ifdef USE_VULKAN_DMABUF_IMAGES
#    include <libdrm/drm_fourcc.h>
#endif

namespace AK {

#ifdef USE_VULKAN_DMABUF_IMAGES
static Optional<StringView> modifier_vendor_name(u64 modifier)
{
    switch (fourcc_mod_get_vendor(modifier)) {
    case DRM_FORMAT_MOD_VENDOR_INTEL:
        return "Intel"sv;
    case DRM_FORMAT_MOD_VENDOR_AMD:
        return "AMD"sv;
    case DRM_FORMAT_MOD_VENDOR_NVIDIA:
        return "NVIDIA"sv;
    case DRM_FORMAT_MOD_VENDOR_SAMSUNG:
        return "Samsung"sv;
    case DRM_FORMAT_MOD_VENDOR_QCOM:
        return "Qualcomm"sv;
    case DRM_FORMAT_MOD_VENDOR_VIVANTE:
        return "Vivante"sv;
    case DRM_FORMAT_MOD_VENDOR_BROADCOM:
        return "Broadcom"sv;
    case DRM_FORMAT_MOD_VENDOR_ARM:
        return "Arm"sv;
    case DRM_FORMAT_MOD_VENDOR_ALLWINNER:
        return "Allwinner"sv;
    case DRM_FORMAT_MOD_VENDOR_AMLOGIC:
        return "Amlogic"sv;
#    ifdef DRM_FORMAT_MOD_VENDOR_MTK
    case DRM_FORMAT_MOD_VENDOR_MTK:
        return "MediaTek"sv;
#    endif
#    ifdef DRM_FORMAT_MOD_VENDOR_APPLE
    case DRM_FORMAT_MOD_VENDOR_APPLE:
        return "Apple"sv;
#    endif
    default:
        return {};
    }
}
#endif

ErrorOr<void> Formatter<Gfx::LinuxDmaBufFormat>::format(FormatBuilder& builder, Gfx::LinuxDmaBufFormat format)
{
    char fourcc[] = {
        static_cast<char>(format.drm_format & 0xff),
        static_cast<char>((format.drm_format >> 8) & 0xff),
        static_cast<char>((format.drm_format >> 16) & 0xff),
        static_cast<char>((format.drm_format >> 24) & 0xff),
    };
    auto fourcc_is_printable = all_of(ReadonlySpan<char> { fourcc }, [](char character) { return is_ascii_printable(character); });
    if (fourcc_is_printable)
        TRY(builder.builder().try_append(StringView { fourcc, sizeof(fourcc) }.trim_whitespace(TrimMode::Right)));
    else
        TRY(builder.builder().try_appendff("{:#08x}", format.drm_format));
    TRY(builder.builder().try_append(", "sv));

#ifdef USE_VULKAN_DMABUF_IMAGES
    if (format.modifier == DRM_FORMAT_MOD_LINEAR)
        return builder.builder().try_append("linear"sv);
    if (format.modifier == DRM_FORMAT_MOD_INVALID)
        return builder.builder().try_append("invalid modifier"sv);
    if (auto vendor = modifier_vendor_name(format.modifier); vendor.has_value())
        return builder.builder().try_appendff("{} {:#x}", *vendor, format.modifier & 0x00ff'ffff'ffff'ffffULL);
#endif
    return builder.builder().try_appendff("{:#016x}", format.modifier);
}

}

namespace IPC {

template<>
ErrorOr<void> encode(Encoder& encoder, Gfx::LinuxDmaBufHandle const& dma_buf)
{
    TRY(encoder.encode(dma_buf.size));
    TRY(encoder.encode(dma_buf.drm_format));
    TRY(encoder.encode(dma_buf.modifier));
    TRY(encoder.encode(dma_buf.planes.size()));
    for (auto const& plane : dma_buf.planes) {
        TRY(encoder.encode(plane.object_index));
        TRY(encoder.encode(plane.offset));
        TRY(encoder.encode(plane.pitch));
    }
    TRY(encoder.encode(dma_buf.objects.size()));
    for (auto const& object : dma_buf.objects)
        TRY(encoder.encode(TRY(IPC::File::clone_fd(object.fd()))));
    return {};
}

template<>
ErrorOr<Gfx::LinuxDmaBufHandle> decode(Decoder& decoder)
{
    Gfx::LinuxDmaBufHandle dma_buf;
    dma_buf.size = TRY(decoder.decode<Gfx::IntSize>());
    dma_buf.drm_format = TRY(decoder.decode<u32>());
    dma_buf.modifier = TRY(decoder.decode<u64>());

    auto plane_count = TRY(decoder.decode<size_t>());
    if (plane_count == 0 || plane_count > Gfx::LinuxDmaBufHandle::MAXIMUM_PLANE_COUNT)
        return Error::from_string_literal("dma-buf image has an unusable number of planes");
    for (size_t plane_index = 0; plane_index < plane_count; plane_index++) {
        Gfx::LinuxDmaBufPlane plane;
        plane.object_index = TRY(decoder.decode<u32>());
        plane.offset = TRY(decoder.decode<u32>());
        plane.pitch = TRY(decoder.decode<u32>());
        dma_buf.planes.unchecked_append(plane);
    }

    auto object_count = TRY(decoder.decode<size_t>());
    if (object_count == 0 || object_count > Gfx::LinuxDmaBufHandle::MAXIMUM_PLANE_COUNT)
        return Error::from_string_literal("dma-buf image has an unusable number of objects");
    for (size_t object_index = 0; object_index < object_count; object_index++)
        dma_buf.objects.unchecked_append(TRY(decoder.decode<IPC::File>()));

    for (auto const& plane : dma_buf.planes) {
        if (plane.object_index >= dma_buf.objects.size())
            return Error::from_string_literal("dma-buf image plane refers to an object it does not have");
    }
    return dma_buf;
}

}
