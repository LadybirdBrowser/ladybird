/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/MediaClient/RustFFI.h>

namespace MediaClient {

class Client;
class DecoderError;
class RemoteLiveAudioSource;
class RemoteLivePictureSource;
class OwnedRemotePlaybackManager;
class RemotePlaybackManager;

using DecoderErrorCategory = RustFFI::DecoderErrorCategory;
using PlaybackMode = RustFFI::PlaybackMode;

}
