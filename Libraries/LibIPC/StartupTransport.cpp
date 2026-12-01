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
#    include <LibCore/SystemServerTakeover.h>
#endif

#if defined(AK_OS_WINDOWS)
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
ErrorOr<int> take_over_startup_descriptor()
{
    auto broker_transport = TRY(Transport::adopt_fd(TRY(Core::take_over_descriptor_from_system_server("handle-broker"))));
    HandleBroker::install(make<HandleBrokerClient>(move(broker_transport)));
    return Core::take_over_descriptor_from_system_server("ipc");
}
#    endif

ErrorOr<NonnullOwnPtr<Transport>> take_over_startup_transport(StringView)
{
#    if defined(AK_OS_WINDOWS)
    return Transport::adopt_fd(TRY(take_over_startup_descriptor()));
#    else
    auto socket = TRY(Core::take_over_socket_from_system_server("ipc"));
    return Transport::from_socket(move(socket));
#    endif
}

#endif

}
