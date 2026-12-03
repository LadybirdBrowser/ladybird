/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibIPC/StartupTransport.h>
#include <LibIPC/Transport.h>

#if defined(AK_OS_MACOS)
#    include <LibIPC/TransportBootstrapMach.h>
#else
#    include <LibCore/InheritedHandles.h>
#endif

#if !defined(AK_OS_MACOS) && !defined(AK_OS_WINDOWS)
#    include <LibCore/Socket.h>
#endif

#if defined(AK_OS_WINDOWS)
#    include <LibCore/AccessBroker.h>
#    include <LibIPC/HandleBroker.h>
#endif

namespace IPC {

#if defined(AK_OS_MACOS)

ErrorOr<NonnullOwnPtr<Transport>> take_over_startup_transport(StringView mach_server_name)
{
    auto ports = TRY(bootstrap_transport_from_mach_server(mach_server_name));
    return Transport::create(move(ports.receive_right), move(ports.send_right));
}

#else

#    if defined(AK_OS_WINDOWS)
// NB: A process takes over what it was spawned with on its main thread, before it starts any other.
static bool s_took_over_handle_broker { false };

ErrorOr<void> take_over_startup_handle_broker()
{
    if (s_took_over_handle_broker)
        return {};

    auto channel = TRY(Core::take_inherited_handle("handle-broker"sv));
    auto broker = TRY(HandleBrokerClient::create(to_fd(channel.release())));
    // NB: The broker lives for as long as this process does.
    Core::AccessBroker::install(*broker);
    HandleBroker::install(move(broker));
    s_took_over_handle_broker = true;
    return {};
}

ErrorOr<Core::Handle> take_over_startup_descriptor()
{
    TRY(take_over_startup_handle_broker());
    return Core::take_inherited_handle("ipc"sv);
}
#    endif

ErrorOr<NonnullOwnPtr<Transport>> take_over_startup_transport(StringView)
{
#    if defined(AK_OS_WINDOWS)
    return Transport::adopt_pipe(TRY(take_over_startup_descriptor()));
#    else
    auto socket = TRY(Core::LocalSocket::adopt(TRY(Core::take_inherited_socket("ipc"sv))));
    return Transport::from_socket(move(socket));
#    endif
}

#endif

}
