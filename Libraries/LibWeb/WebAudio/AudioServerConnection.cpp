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

static NeverDestroyed<AudioServerTransportFactory> s_transport_factory;

void set_audio_server_transport_factory(AudioServerTransportFactory factory)
{
    *s_transport_factory = move(factory);
    RustFFI::web_audio_install_audio_server_transport_factory();
}

void disconnect_audio_server()
{
    RustFFI::web_audio_disconnect_audio_server();
}

void RustFFI::web_audio_request_audio_server_transport(void* receiver, void (*receive)(void* receiver, LadybirdIPCTransportHandle handle))
{
    auto handle = (*s_transport_factory)();
    if (handle.is_error())
        return;
    auto result = handle.value().hand_over_to_rust([&](LadybirdIPCTransportHandle ffi_handle) {
        receive(receiver, ffi_handle);
    });
    if (result.is_error())
        dbgln("WebAudio: Unable to hand the AudioServer's transport over: {}", result.error());
}

}
