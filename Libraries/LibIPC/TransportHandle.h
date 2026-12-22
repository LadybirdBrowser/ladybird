/*
 * Copyright (c) 2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/Error.h>
#include <AK/Function.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Platform.h>
#include <AK/Vector.h>
#include <LibIPC/Attachment.h>
#include <LibIPC/File.h>
#include <LibIPC/Forward.h>

#if defined(AK_OS_MACOS) || defined(AK_OS_IOS)
#    include <LibCore/MachPort.h>
#    include <LibIPC/TransportBootstrapMach.h>
#endif

struct LadybirdIPCTransportHandle;

namespace IPC {

struct TransportHandlePair;

class TransportHandle {
    AK_MAKE_NONCOPYABLE(TransportHandle);

public:
    AK_ALLOC_WITH_KMALLOC;

    TransportHandle() = default;
    TransportHandle(TransportHandle&&) = default;
    TransportHandle& operator=(TransportHandle&&) = default;

#if defined(AK_OS_MACOS) || defined(AK_OS_IOS)
    TransportHandle(Core::MachPort receive_right, Core::MachPort send_right);
#else
    explicit TransportHandle(File);

    // For a transport that hands over the start of a message that it has read off the socket. The rest of the message
    // is still on the socket, so the next owner has to go on from here.
    TransportHandle(File, ByteBuffer unprocessed_bytes, Vector<Attachment> unprocessed_attachments);
#endif

    ErrorOr<NonnullOwnPtr<Transport>> create_transport() const;

    // Gives what the handle owns to Rust: the callback takes ownership of it, and copies what it reads through the
    // structure before it returns. See TransportHandleFFI.h.
    ErrorOr<void> hand_over_to_rust(Function<void(LadybirdIPCTransportHandle)> const&) const;

    // What a child process takes up as its startup transport.
#if defined(AK_OS_MACOS) || defined(AK_OS_IOS)
    // The handle owns nothing after this.
    TransportBootstrapMachPorts take_startup_ports() const;
#else
    // The handle keeps its own, for another attempt if the launch fails. It has to go after a launch, or the other end
    // would not notice the loss of the child.
#    if defined(AK_OS_WINDOWS)
    ErrorOr<Core::Handle> duplicate_startup_handle() const;
#    else
    ErrorOr<Core::SocketHandle> duplicate_startup_handle() const;
#    endif
#endif

    // Both ends of a new channel, for a process that connects two others without touching the channel itself.
    static ErrorOr<TransportHandlePair> create_pair();

private:
#if defined(AK_OS_MACOS) || defined(AK_OS_IOS)
    mutable Core::MachPort m_receive_right;
    mutable Core::MachPort m_send_right;
#else
    mutable File m_file;
#endif
    mutable ByteBuffer m_unprocessed_bytes;
    mutable Vector<Attachment> m_unprocessed_attachments;

    template<typename U>
    friend ErrorOr<void> encode(Encoder&, U const&);

    template<typename U>
    friend ErrorOr<U> decode(Decoder&);
};

struct TransportHandlePair {
    TransportHandle first;
    TransportHandle second;
};

}
