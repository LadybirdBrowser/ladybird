/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/NonnullRefPtr.h>
#include <LibIPC/Transport.h>
#include <LibIPC/TransportHandle.h>

namespace IPC {

// The end of a channel whose holder receives the messages of the endpoint. It can be used at once: what is sent before
// the other end is taken up waits in the channel. If the other end is destroyed instead, the connection is lost.
template<typename LocalEndpoint>
class ChannelEnd {
public:
    AK_ALLOC_WITH_KMALLOC;

    using Handle = TransportHandle;

    explicit ChannelEnd(TransportHandle handle)
        : m_handle(move(handle))
    {
    }

    template<typename ConnectionType, typename... Args>
    requires(IsSame<typename ConnectionType::LocalEndpointType, LocalEndpoint>)
    ErrorOr<NonnullRefPtr<ConnectionType>> connect(Args&&... args) const
    {
        return make_connection<ConnectionType>(TRY(m_handle.create_transport()), forward<Args>(args)...);
    }

    // For a holder that hands the end to code that does not know its type.
    TransportHandle const& handle() const { return m_handle; }

private:
    template<typename ConnectionType, typename... Args>
    static NonnullRefPtr<ConnectionType> make_connection(Args&&... args)
    {
        if constexpr (requires { ConnectionType::construct(forward<Args>(args)...); })
            return ConnectionType::construct(forward<Args>(args)...);
        else
            return adopt_ref(*new ConnectionType(forward<Args>(args)...));
    }

    TransportHandle m_handle;
};

template<typename FirstEndpoint, typename SecondEndpoint>
struct Channel {
    ChannelEnd<FirstEndpoint> first;
    ChannelEnd<SecondEndpoint> second;
};

// For a process that connects two others.
template<typename FirstEndpoint, typename SecondEndpoint>
ErrorOr<Channel<FirstEndpoint, SecondEndpoint>> create_channel()
{
    auto handles = TRY(TransportHandle::create_pair());
    return Channel<FirstEndpoint, SecondEndpoint> {
        ChannelEnd<FirstEndpoint> { move(handles.first) },
        ChannelEnd<SecondEndpoint> { move(handles.second) },
    };
}

template<typename ConnectionType>
struct OpenedChannel {
    NonnullRefPtr<ConnectionType> connection;
    ChannelEnd<typename ConnectionType::PeerEndpointType> peer_end;
};

// For a process that keeps one end, as a connection that is made with the arguments after its transport.
template<typename ConnectionType, typename... Args>
ErrorOr<OpenedChannel<ConnectionType>> open_channel(Args&&... args)
{
    auto channel = TRY((create_channel<typename ConnectionType::LocalEndpointType, typename ConnectionType::PeerEndpointType>()));
    return OpenedChannel<ConnectionType> {
        TRY(channel.first.template connect<ConnectionType>(forward<Args>(args)...)),
        move(channel.second),
    };
}

}
