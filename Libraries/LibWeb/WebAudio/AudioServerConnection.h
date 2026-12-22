/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Function.h>
#include <LibIPC/ChannelEnd.h>
#include <LibWeb/Export.h>

class AudioServerEndpoint;

namespace Web::WebAudio {

// Gets the server's end of a new channel to the AudioServer, through the Browser.
using AudioServerConnector = Function<void(IPC::ChannelEnd<AudioServerEndpoint>)>;

// The audio contexts of this process play through a connection that the connector makes. Called once, on the main thread.
WEB_API void set_audio_server_connector(AudioServerConnector);

// Closes the connection that the audio contexts of this process play through, as an AudioServer crash would.
void disconnect_audio_server();

}
