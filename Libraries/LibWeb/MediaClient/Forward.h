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
class RemoteLiveSource;
class RemoteMediaStream;
class RemotePlaybackManager;
class Track;

using AvailableData = RustFFI::AvailableData;
using DecoderErrorCategory = RustFFI::DecoderErrorCategory;
using MediaSupport = RustFFI::MediaSupport;
using PlaybackMode = RustFFI::PlaybackMode;
using PlaybackState = RustFFI::PlaybackState;
using SeekDecision = RustFFI::SeekDecision;
using SeekMode = RustFFI::SeekMode;
using TrackType = RustFFI::TrackType;

}
