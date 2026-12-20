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
class RemoteLiveSource;
class RemoteMediaStream;
class OwnedRemotePlaybackManager;
class RemotePlaybackManager;
class Track;

using DecoderErrorCategory = RustFFI::DecoderErrorCategory;
using MediaSupport = RustFFI::MediaSupport;
using PlaybackMode = RustFFI::PlaybackMode;
using PlaybackState = RustFFI::PlaybackState;
using TrackType = RustFFI::TrackType;

}
