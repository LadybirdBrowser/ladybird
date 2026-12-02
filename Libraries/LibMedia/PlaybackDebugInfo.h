/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/String.h>
#include <AK/Vector.h>
#include <LibAudio/SampleSpecification.h>
#include <LibIPC/Forward.h>
#include <LibMedia/DemuxerScanState.h>
#include <LibMedia/Export.h>
#include <LibMedia/Track.h>
#include <LibMediaCodecs/CodecParameters.h>
#include <LibMediaCodecs/DecoderError.h>
#include <LibMediaCodecs/VideoFrameMetadata.h>

namespace Media {

// A decoder that turned out not to be able to decode a stream, and was replaced by the next one.
struct DecoderFallback {
    String decoder_name;
    DecoderError error;
};

// Which decoder decodes a track, and the decoders that were replaced before it.
struct TrackDecodingDebugInfo {
    // Only the latest fallbacks are kept.
    void record_fallback(String decoder_name, DecoderError);

    Optional<ParsedCodec> codec;
    Optional<String> decoder_name;
    Vector<DecoderFallback> fallbacks;
    // A suspended track has released its decoder, and describes what it decodes again once it resumes.
    bool is_suspended { false };
};

struct VideoFrameDebugInfo {
    VideoFrameMetadata metadata;
    // The surface the frame was decoded into, as it describes itself. Empty if the frame is in shared memory.
    Optional<String> surface_format;
};

struct VideoTrackDebugInfo {
    Track track;
    TrackDecodingDebugInfo decoding;
    // The last frame that was decoded, until a seek.
    Optional<VideoFrameDebugInfo> last_frame;
};

struct AudioTrackDebugInfo {
    Track track;
    TrackDecodingDebugInfo decoding;
    // The format that the decoder outputs, before it is converted for the audio output.
    Optional<Audio::SampleSpecification> decoded_sample_specification;
};

// A demuxer's tracks, which share its buffered ranges.
struct DemuxerDebugInfo {
    String name;
    DemuxerScanState scan_state;
    Vector<VideoTrackDebugInfo> video_tracks;
    Vector<AudioTrackDebugInfo> audio_tracks;
};

struct AudioOutputDebugInfo {
    // The stream that the audio plays through, once it has been opened.
    Optional<String> stream_name;
    Optional<Audio::SampleSpecification> stream_sample_specification;
    // Set if the audio output could not be opened, and the audio is not played.
    Optional<String> disabled_reason;
};

struct PlaybackDebugInfo {
    Vector<DemuxerDebugInfo> demuxers;
    // Empty while there is no audio to play.
    Optional<AudioOutputDebugInfo> audio_output;
};

}

namespace IPC {

template<>
MEDIA_API ErrorOr<void> encode(Encoder&, Media::DecoderFallback const&);
template<>
MEDIA_API ErrorOr<Media::DecoderFallback> decode(Decoder&);

template<>
MEDIA_API ErrorOr<void> encode(Encoder&, Media::TrackDecodingDebugInfo const&);
template<>
MEDIA_API ErrorOr<Media::TrackDecodingDebugInfo> decode(Decoder&);

template<>
MEDIA_API ErrorOr<void> encode(Encoder&, Media::VideoFrameDebugInfo const&);
template<>
MEDIA_API ErrorOr<Media::VideoFrameDebugInfo> decode(Decoder&);

template<>
MEDIA_API ErrorOr<void> encode(Encoder&, Media::VideoTrackDebugInfo const&);
template<>
MEDIA_API ErrorOr<Media::VideoTrackDebugInfo> decode(Decoder&);

template<>
MEDIA_API ErrorOr<void> encode(Encoder&, Media::AudioTrackDebugInfo const&);
template<>
MEDIA_API ErrorOr<Media::AudioTrackDebugInfo> decode(Decoder&);

template<>
MEDIA_API ErrorOr<void> encode(Encoder&, Media::DemuxerDebugInfo const&);
template<>
MEDIA_API ErrorOr<Media::DemuxerDebugInfo> decode(Decoder&);

template<>
MEDIA_API ErrorOr<void> encode(Encoder&, Media::AudioOutputDebugInfo const&);
template<>
MEDIA_API ErrorOr<Media::AudioOutputDebugInfo> decode(Decoder&);

template<>
MEDIA_API ErrorOr<void> encode(Encoder&, Media::PlaybackDebugInfo const&);
template<>
MEDIA_API ErrorOr<Media::PlaybackDebugInfo> decode(Decoder&);

}
