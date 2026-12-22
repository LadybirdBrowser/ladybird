/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <LibIPC/TransportHandleFFI.h>
#include <LibWeb/WebAudio/AudioServerConnection.h>
#include <LibWeb/WebAudio/RustFFI.h>

namespace Web::WebAudio {

static NeverDestroyed<AudioServerConnector> s_audio_server_connector;

void set_audio_server_connector(AudioServerConnector connector)
{
    *s_audio_server_connector = move(connector);
    RustFFI::web_audio_install_audio_server_connector();
}

void disconnect_audio_server()
{
    RustFFI::web_audio_disconnect_audio_server();
}

void RustFFI::web_audio_connect_to_audio_server(LadybirdIPCTransportHandle client)
{
    (*s_audio_server_connector)(IPC::ChannelEnd<AudioServerEndpoint> { IPC::transport_handle_from_ffi(client) });
}

}
