/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Badge.h>
#include <AK/Function.h>
#include <AK/HashMap.h>
#include <LibCamera/CameraClientEndpoint.h>
#include <LibCamera/CameraServerEndpoint.h>
#include <LibCamera/CaptureStream.h>
#include <LibCamera/DeviceInfo.h>
#include <LibIPC/ChannelEnd.h>
#include <LibIPC/ConnectionToServer.h>

namespace Camera {

// A process's connection to the CameraServer, which opens the cameras this process may not.
class ClientConnection final
    : public IPC::ConnectionToServer<CameraClientEndpoint, CameraServerEndpoint>
    , public CameraClientEndpoint {
    C_OBJECT_ABSTRACT(ClientConnection);

public:
    // Gets the server's end of a new channel to the CameraServer, through the Browser. If there is no server to be had, the
    // end is dropped, and the connection dies.
    using ServerConnector = Function<void(IPC::ChannelEnd<CameraServerEndpoint>)>;
    static void set_server_connector(ServerConnector);
    static bool has_server_connector();
    // The process's connection, established on first use and replaced after it dies.
    static ErrorOr<NonnullRefPtr<ClientConnection>> acquire();
    static size_t capture_stream_count_for_testing();

    explicit ClientConnection(NonnullOwnPtr<IPC::Transport>);
    virtual ~ClientConnection() override;

    // Reports the cameras once a list is available and again on every change; an error says the server is gone, and is
    // the last report.
    using DeviceListCallback = Function<void(ErrorOr<Vector<DeviceInfo>>)>;
    void watch_devices(DeviceListCallback);
    // Has the server report its list again.
    void request_device_list();

    NonnullRefPtr<CaptureStream::CreatePromise> create_capture_stream(StringView device_id, u64 page_label, StreamRequest);
    void capture_stream_destroyed(Badge<CaptureStream>, u64 stream_id);

private:
    virtual void die() override;

    virtual void devices_changed(Vector<DeviceInfo> devices) override;
    virtual void capture_stream_closed(u64 stream_id) override;
    virtual void capture_stream_ended(u64 stream_id) override;

    size_t m_opening_stream_count { 0 };
    // The streams hold the connection, not the other way around; each leaves this as it is destroyed.
    HashMap<u64, CaptureStream*> m_streams;
    u64 m_next_stream_id { 1 };
    DeviceListCallback m_on_device_list;
    bool m_is_dead { false };
};

}
