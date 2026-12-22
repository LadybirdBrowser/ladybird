/*
 * Copyright (c) 2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/System.h>
#include <LibIPC/Attachment.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibIPC/Transport.h>
#include <LibIPC/TransportHandle.h>
#include <LibIPC/TransportHandleFFI.h>

#if defined(AK_OS_WINDOWS)
#    include <LibIPC/HandleBroker.h>
#else
#    include <sys/socket.h>
#endif

namespace IPC {

static ErrorOr<void> encode_unprocessed(Encoder& encoder, ByteBuffer const& bytes, Vector<Attachment>& attachments)
{
    TRY(encoder.encode(bytes));
    TRY(encoder.encode_size(attachments.size()));
    for (auto& attachment : attachments)
        TRY(encoder.append_attachment(move(attachment)));
    attachments.clear();
    return {};
}

static ErrorOr<void> decode_unprocessed(Decoder& decoder, ByteBuffer& bytes, Vector<Attachment>& attachments)
{
    bytes = TRY(decoder.decode<ByteBuffer>());
    auto attachment_count = TRY(decoder.decode_size());
    if (attachment_count > decoder.attachments().size())
        return Error::from_string_literal("TransportHandle::decode: Missing attachments");
    TRY(attachments.try_ensure_capacity(attachment_count));
    for (size_t i = 0; i < attachment_count; ++i)
        attachments.unchecked_append(decoder.attachments().dequeue());
    return {};
}

#if defined(AK_OS_MACOS) || defined(AK_OS_IOS)

TransportHandle::TransportHandle(Core::MachPort receive_right, Core::MachPort send_right)
    : m_receive_right(move(receive_right))
    , m_send_right(move(send_right))
{
    VERIFY(MACH_PORT_VALID(m_receive_right.port()));
    // NB: The send right is MACH_PORT_DEAD if the peer closed its end while this handle was in flight. The transport
    // built from it has nobody to send to — but it still reads whatever the peer sent before closing, and then the
    // no-senders notification reports the peer gone. WebKit's Connection::receiveSourceEventHandler does the same for
    // a connection whose send right arrives dead.
    VERIFY(m_send_right.port() != MACH_PORT_NULL);
}

ErrorOr<NonnullOwnPtr<Transport>> TransportHandle::create_transport() const
{
    VERIFY(MACH_PORT_VALID(m_receive_right.port()));
    VERIFY(m_send_right.port() != MACH_PORT_NULL);
    return Transport::create(move(m_receive_right), move(m_send_right));
}

ErrorOr<void> TransportHandle::hand_over_to_rust(Function<void(LadybirdIPCTransportHandle)> const& hand_over) const
{
    VERIFY(MACH_PORT_VALID(m_receive_right.port()));
    VERIFY(m_send_right.port() != MACH_PORT_NULL);
    // Nothing has been read from a connection whose rights are still in a handle.
    if (!m_unprocessed_bytes.is_empty() || !m_unprocessed_attachments.is_empty())
        return Error::from_string_literal("TransportHandle: A Mach transport hands over nothing it read");
    hand_over({ .receive_right = m_receive_right.release(), .send_right = m_send_right.release() });
    return {};
}

TransportBootstrapMachPorts TransportHandle::take_startup_ports() const
{
    return { move(m_receive_right), move(m_send_right) };
}

ErrorOr<TransportHandlePair> TransportHandle::create_pair()
{
    auto port_a_receive_right = TRY(Core::MachPort::create_with_right(Core::MachPort::PortRight::Receive));
    auto port_a_send_right = TRY(port_a_receive_right.insert_right(Core::MachPort::MessageRight::MakeSend));
    auto port_b_receive_right = TRY(Core::MachPort::create_with_right(Core::MachPort::PortRight::Receive));
    auto port_b_send_right = TRY(port_b_receive_right.insert_right(Core::MachPort::MessageRight::MakeSend));

    // Either end may be written to before the other has constructed its transport.
    Transport::raise_receive_queue_limit(port_a_receive_right);
    Transport::raise_receive_queue_limit(port_b_receive_right);

    return TransportHandlePair {
        TransportHandle { move(port_a_receive_right), move(port_b_send_right) },
        TransportHandle { move(port_b_receive_right), move(port_a_send_right) },
    };
}

template<>
ErrorOr<void> encode(Encoder& encoder, TransportHandle const& handle)
{
    mach_port_t send_port = handle.m_send_right.port();
    mach_port_t receive_port = handle.m_receive_right.port();
    // NB: A dead send right is fine to pass along; the next owner finds the peer gone, same as this one did.
    if (send_port == MACH_PORT_NULL || receive_port == MACH_PORT_NULL || receive_port == MACH_PORT_DEAD)
        return Error::from_string_literal("TransportHandle::encode: Invalid Mach port(s)");

    TRY(encoder.append_attachment(Attachment::from_mach_port(move(handle.m_receive_right), Core::MachPort::MessageRight::MoveReceive)));
    TRY(encoder.append_attachment(Attachment::from_mach_port(move(handle.m_send_right), Core::MachPort::MessageRight::MoveSend)));
    return encode_unprocessed(encoder, handle.m_unprocessed_bytes, handle.m_unprocessed_attachments);
}

template<>
ErrorOr<TransportHandle> decode(Decoder& decoder)
{
    // The attachments come from the peer, so a message that lacks them, or carries other rights in their place, is
    // a malformed message to reject, not an invariant of ours to assert.
    auto& attachments = decoder.attachments();
    auto recv_attachment = TRY(attachments.try_dequeue());
    auto send_attachment = TRY(attachments.try_dequeue());
    if (recv_attachment.message_right() != Core::MachPort::MessageRight::MoveReceive)
        return Error::from_string_literal("TransportHandle::decode: Expected a receive right");
    if (send_attachment.message_right() != Core::MachPort::MessageRight::MoveSend)
        return Error::from_string_literal("TransportHandle::decode: Expected a send right");
    auto receive_right = recv_attachment.release_mach_port();
    auto send_right = send_attachment.release_mach_port();
    // The kernel passes a dead name along with whatever disposition the sender gave it, but a receive right can't have
    // died in flight the way a send right can.
    if (!MACH_PORT_VALID(receive_right.port()))
        return Error::from_string_literal("TransportHandle::decode: Expected a live receive right");
    if (send_right.port() == MACH_PORT_NULL)
        return Error::from_string_literal("TransportHandle::decode: Expected a send right");
    TransportHandle handle { move(receive_right), move(send_right) };
    TRY(decode_unprocessed(decoder, handle.m_unprocessed_bytes, handle.m_unprocessed_attachments));
    return handle;
}

#else

TransportHandle::TransportHandle(File file)
    : m_file(move(file))
{
}

TransportHandle::TransportHandle(File file, ByteBuffer unprocessed_bytes, Vector<Attachment> unprocessed_attachments)
    : m_file(move(file))
    , m_unprocessed_bytes(move(unprocessed_bytes))
    , m_unprocessed_attachments(move(unprocessed_attachments))
{
}

ErrorOr<NonnullOwnPtr<Transport>> TransportHandle::create_transport() const
{
#    if defined(AK_OS_WINDOWS)
    auto attachment = m_file.take_attachment();
    if (attachment.is_socket())
        return Transport::adopt_socket(attachment.release_socket(), move(m_unprocessed_bytes), move(m_unprocessed_attachments));
    if (!m_unprocessed_attachments.is_empty())
        return Error::from_string_literal("Transport: A Windows transport hands over no attachments");
    return Transport::adopt_pipe(attachment.release_handle(), move(m_unprocessed_bytes));
#    else
    return Transport::adopt_fd(m_file.take_fd(), move(m_unprocessed_bytes), move(m_unprocessed_attachments));
#    endif
}

ErrorOr<void> TransportHandle::hand_over_to_rust(Function<void(LadybirdIPCTransportHandle)> const& hand_over) const
{
#    if defined(AK_OS_WINDOWS)
    auto attachment = m_file.take_attachment();
    if (attachment.is_socket() || !m_unprocessed_attachments.is_empty())
        return Error::from_string_literal("TransportHandle: Rust takes over only a pipe that hands over no attachments");
    hand_over({
        .pipe = attachment.release_handle().release(),
        .unprocessed_bytes = m_unprocessed_bytes.data(),
        .unprocessed_bytes_size = m_unprocessed_bytes.size(),
    });
#    else
    Vector<int> unprocessed_attachments;
    unprocessed_attachments.ensure_capacity(m_unprocessed_attachments.size());
    for (auto& attachment : m_unprocessed_attachments)
        unprocessed_attachments.unchecked_append(attachment.to_fd());
    m_unprocessed_attachments.clear();
    hand_over({
        .socket = m_file.take_fd(),
        .unprocessed_bytes = m_unprocessed_bytes.data(),
        .unprocessed_bytes_size = m_unprocessed_bytes.size(),
        .unprocessed_attachments = unprocessed_attachments.data(),
        .unprocessed_attachment_count = unprocessed_attachments.size(),
    });
#    endif
    m_unprocessed_bytes.clear();
    return {};
}

#    if defined(AK_OS_WINDOWS)
ErrorOr<Core::Handle> TransportHandle::duplicate_startup_handle() const
#    else
ErrorOr<Core::SocketHandle> TransportHandle::duplicate_startup_handle() const
#    endif
{
    // NB: The handle can come from a renderer, and a child cannot be handed the start of a message.
    if (!m_unprocessed_bytes.is_empty() || !m_unprocessed_attachments.is_empty())
        return Error::from_string_literal("A startup channel cannot have been read from");
    auto file = TRY(m_file.clone());
#    if defined(AK_OS_WINDOWS)
    auto handle = file.take_handle();
#    else
    auto handle = Core::SocketHandle::adopt(file.take_fd());
#    endif
    if (!handle.is_valid())
        return Error::from_string_literal("A startup channel needs a handle");
    return handle;
}

ErrorOr<TransportHandlePair> TransportHandle::create_pair()
{
#    if defined(AK_OS_WINDOWS)
    // NB: A pipe has a name while it is made, which a process in a sandbox may not give anything, so the broker makes it.
    auto ends = TRY(HandleBroker::the().make_pipe(HandleBroker::Pipe::Duplex));
    return TransportHandlePair { TransportHandle { File::adopt_handle(move(ends[0])) }, TransportHandle { File::adopt_handle(move(ends[1])) } };
#    else
    auto sockets = TRY(Core::System::socketpair(AF_LOCAL, SOCK_STREAM | SOCK_CLOEXEC, 0));
    return TransportHandlePair { TransportHandle { File::adopt_socket(move(sockets[0])) }, TransportHandle { File::adopt_socket(move(sockets[1])) } };
#    endif
}

template<>
ErrorOr<void> encode(Encoder& encoder, TransportHandle const& handle)
{
    TRY(encoder.encode(handle.m_file));
    return encode_unprocessed(encoder, handle.m_unprocessed_bytes, handle.m_unprocessed_attachments);
}

template<>
ErrorOr<TransportHandle> decode(Decoder& decoder)
{
    TransportHandle handle { TRY(decoder.decode<File>()) };
    TRY(decode_unprocessed(decoder, handle.m_unprocessed_bytes, handle.m_unprocessed_attachments));
    return handle;
}

#endif

}
