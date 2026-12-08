/*
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibMediaCodecs/Forward.h>

namespace Media {

class AudioDecoder;
class AudioOutputFactory;
class Demuxer;
class FrameScanTimeline;
class IncrementallyPopulatedStream;
class MediaStream;
class MediaStreamCursor;
class ReadonlyBytesCursor;
class Track;

struct PlaybackDebugInfo;

}

namespace Media::FFmpeg {

class FFmpegAudioConverter;
class FFmpegAudioDecoder;
class FFmpegAudioEncoder;

}
