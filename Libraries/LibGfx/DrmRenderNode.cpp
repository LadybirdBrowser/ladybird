/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGfx/DrmRenderNode.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>

#ifdef USE_VULKAN_DMABUF_IMAGES
#    include <fcntl.h>
#    include <sys/stat.h>
#    include <unistd.h>
#    ifdef AK_OS_LINUX
#        include <sys/sysmacros.h>
#    endif
#endif

namespace Gfx {

ByteString DrmRenderNode::to_byte_string() const
{
    return ByteString::formatted("{}:{}", major, minor);
}

Optional<DrmRenderNode> DrmRenderNode::from_string(StringView string)
{
    auto parts = string.split_view(':');
    if (parts.size() != 2)
        return {};
    auto major = parts[0].to_number<u32>(TrimWhitespace::No);
    auto minor = parts[1].to_number<u32>(TrimWhitespace::No);
    if (!major.has_value() || !minor.has_value())
        return {};
    return DrmRenderNode { *major, *minor };
}

#ifdef USE_VULKAN_DMABUF_IMAGES
Optional<DrmRenderNode> DrmRenderNode::from_device_path(char const* path)
{
    struct stat device {};
    if (!path || stat(path, &device) < 0 || !S_ISCHR(device.st_mode))
        return {};
    return DrmRenderNode { static_cast<u32>(major(device.st_rdev)), static_cast<u32>(minor(device.st_rdev)) };
}

ErrorOr<int> DrmRenderNode::open() const
{
    auto path = ByteString::formatted("/dev/dri/renderD{}", minor);
    int fd = ::open(path.characters(), O_RDWR | O_CLOEXEC);
    if (fd < 0)
        return Error::from_errno(errno);
    struct stat render_node_stat {};
    if (fstat(fd, &render_node_stat) < 0 || render_node_stat.st_rdev != makedev(major, minor)) {
        close(fd);
        return Error::from_string_literal("The render node is not at its usual path");
    }
    return fd;
}
#endif

}

namespace IPC {

template<>
ErrorOr<void> encode(Encoder& encoder, Gfx::DrmRenderNode const& render_node)
{
    TRY(encoder.encode(render_node.major));
    return encoder.encode(render_node.minor);
}

template<>
ErrorOr<Gfx::DrmRenderNode> decode(Decoder& decoder)
{
    auto major = TRY(decoder.decode<u32>());
    auto minor = TRY(decoder.decode<u32>());
    return Gfx::DrmRenderNode { major, minor };
}

}
