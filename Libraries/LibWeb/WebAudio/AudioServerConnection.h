/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Function.h>
#include <LibIPC/TransportHandle.h>
#include <LibWeb/Export.h>

namespace Web::WebAudio {

// Asks the Browser for a new connection to the AudioServer.
using AudioServerTransportFactory = Function<ErrorOr<IPC::TransportHandle>()>;

// The audio contexts of this process play through a connection that the factory makes. Called once, on the main thread.
WEB_API void set_audio_server_transport_factory(AudioServerTransportFactory);

// Closes the connection that the audio contexts of this process play through, as an AudioServer crash would.
void disconnect_audio_server();

}
