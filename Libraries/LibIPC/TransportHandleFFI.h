/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/Platform.h>
#include <AK/Types.h>
#include <AK/Vector.h>
#include <LibIPC/Attachment.h>
#include <LibIPC/File.h>
#include <LibIPC/TransportHandle.h>

extern "C" {

// One end of a connection as Rust hands it to C++, which is owned by whatever it is passed to. The bytes and the
// array of attachments are only read during the call.
struct LadybirdIPCTransportHandle {
#if defined(AK_OS_MACOS) || defined(AK_OS_IOS)
    u32 receive_right;
    u32 send_right;
#elif defined(AK_OS_WINDOWS)
    void* pipe;
    u8 const* unprocessed_bytes;
    size_t unprocessed_bytes_size;
#else
    int socket;
    u8 const* unprocessed_bytes;
    size_t unprocessed_bytes_size;
    // File descriptors.
    int const* unprocessed_attachments;
    size_t unprocessed_attachment_count;
#endif
};
}

namespace IPC {

inline TransportHandle transport_handle_from_ffi(LadybirdIPCTransportHandle handle)
{
#if defined(AK_OS_MACOS) || defined(AK_OS_IOS)
    return {
        Core::MachPort::adopt_right(handle.receive_right, Core::MachPort::PortRight::Receive),
        Core::MachPort::adopt_right(handle.send_right, Core::MachPort::PortRight::Send),
    };
#elif defined(AK_OS_WINDOWS)
    auto unprocessed_bytes = MUST(ByteBuffer::copy(handle.unprocessed_bytes, handle.unprocessed_bytes_size));
    return { File::adopt_handle(Core::Handle::adopt(handle.pipe, Core::Handle::IO::Overlapped)), move(unprocessed_bytes), {} };
#else
    auto unprocessed_bytes = MUST(ByteBuffer::copy(handle.unprocessed_bytes, handle.unprocessed_bytes_size));
    Vector<Attachment> unprocessed_attachments;
    for (size_t i = 0; i < handle.unprocessed_attachment_count; i++)
        unprocessed_attachments.append(Attachment::from_fd(handle.unprocessed_attachments[i]));
    return { File::adopt_fd(handle.socket), move(unprocessed_bytes), move(unprocessed_attachments) };
#endif
}

}
