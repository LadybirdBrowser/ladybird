/*
 * Copyright (c) 2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGfx/SharedImage.h>
#include <LibIPC/Attachment.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#ifdef USE_VULKAN_DMABUF_IMAGES
#    include <LibGfx/VulkanImage.h>
#endif

namespace Gfx {

#ifdef AK_OS_MACOS
SharedImage::SharedImage(Core::MachPort&& port)
    : m_port(move(port))
{
}
#else
SharedImage::SharedImage(ShareableBitmap shareable_bitmap)
    : m_data(move(shareable_bitmap))
{
}

SharedImage::SharedImage(LinuxDmaBufHandle&& dmabuf)
    : m_data(move(dmabuf))
{
}

#    ifdef USE_VULKAN_DMABUF_IMAGES
SharedImage duplicate_shared_image(VulkanImage const& vulkan_image)
{
    return SharedImage { duplicate_linux_dmabuf_handle(vulkan_image) };
}

LinuxDmaBufHandle duplicate_linux_dmabuf_handle(VulkanImage const& vulkan_image)
{
    VERIFY(vulkan_image.info.format == VK_FORMAT_B8G8R8A8_UNORM);
    auto fd = vulkan_image.get_dma_buf_fd();
    VERIFY(fd >= 0);
    LinuxDmaBufHandle dma_buf;
    dma_buf.size = IntSize(static_cast<int>(vulkan_image.info.extent.width), static_cast<int>(vulkan_image.info.extent.height));
    dma_buf.drm_format = vk_format_to_drm_format(vulkan_image.info.format);
    dma_buf.modifier = vulkan_image.info.modifier;
    dma_buf.objects.append(IPC::File::adopt_fd(fd));
    dma_buf.planes.append({ .object_index = 0, .offset = 0, .pitch = static_cast<u32>(vulkan_image.info.row_pitch) });
    return dma_buf;
}
#    endif
#endif

}

namespace IPC {

#ifndef AK_OS_MACOS
enum class SharedImageBackingType : u8 {
    ShareableBitmap,
    LinuxDmaBuf,
};
#endif

template<>
ErrorOr<void> encode(Encoder& encoder, Gfx::SharedImage const& shared_image)
{
#ifdef AK_OS_MACOS
    TRY(encoder.append_attachment(Attachment::from_mach_port(TRY(shared_image.m_port.copy_send_right()), Core::MachPort::MessageRight::MoveSend)));
#else
    return shared_image.m_data.visit(
        [&](Gfx::ShareableBitmap const& shareable_bitmap) -> ErrorOr<void> {
            TRY(encoder.encode(SharedImageBackingType::ShareableBitmap));
            TRY(encoder.encode(shareable_bitmap));
            return {};
        },
        [&](Gfx::LinuxDmaBufHandle const& dmabuf) -> ErrorOr<void> {
            TRY(encoder.encode(SharedImageBackingType::LinuxDmaBuf));
            TRY(encoder.encode(dmabuf));
            return {};
        });
#endif
    return {};
}

template<>
ErrorOr<Gfx::SharedImage> decode(Decoder& decoder)
{
#ifdef AK_OS_MACOS
    auto attachment = decoder.attachments().dequeue();
    VERIFY(attachment.message_right() == Core::MachPort::MessageRight::MoveSend);
    return Gfx::SharedImage { attachment.release_mach_port() };
#else
    switch (TRY(decoder.decode<SharedImageBackingType>())) {
    case SharedImageBackingType::ShareableBitmap:
        return Gfx::SharedImage { TRY(decoder.decode<Gfx::ShareableBitmap>()) };
    case SharedImageBackingType::LinuxDmaBuf:
        return Gfx::SharedImage { TRY(decoder.decode<Gfx::LinuxDmaBufHandle>()) };
    }

    return Error::from_string_literal("IPC decode: Invalid shared image backing type");
#endif
}

}
