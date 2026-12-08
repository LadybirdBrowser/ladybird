/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibIPC/Decoder.h>
#include <LibMedia/PlaybackDebugInfo.h>

namespace IPC {

template<>
ErrorOr<Media::DecoderFallback> decode(Decoder& decoder)
{
    auto decoder_name = TRY(decoder.decode<String>());
    auto error = TRY(decoder.decode<Media::DecoderError>());
    return Media::DecoderFallback { move(decoder_name), move(error) };
}

template<>
ErrorOr<Media::TrackDecodingDebugInfo> decode(Decoder& decoder)
{
    auto codec = TRY(decoder.decode<Optional<Media::ParsedCodec>>());
    auto decoder_name = TRY(decoder.decode<Optional<String>>());
    auto fallbacks = TRY(decoder.decode<Vector<Media::DecoderFallback>>());
    auto is_suspended = TRY(decoder.decode<bool>());
    return Media::TrackDecodingDebugInfo { move(codec), move(decoder_name), move(fallbacks), is_suspended };
}

template<>
ErrorOr<Media::VideoFrameDebugInfo> decode(Decoder& decoder)
{
    Media::VideoFrameDebugInfo frame;
    frame.metadata = TRY(decoder.decode<Media::VideoFrameMetadata>());
    frame.surface_format = TRY(decoder.decode<Optional<String>>());
    return frame;
}

template<>
ErrorOr<Media::VideoTrackDebugInfo> decode(Decoder& decoder)
{
    auto track = TRY(decoder.decode<Media::Track>());
    auto decoding = TRY(decoder.decode<Media::TrackDecodingDebugInfo>());
    auto last_frame = TRY(decoder.decode<Optional<Media::VideoFrameDebugInfo>>());
    return Media::VideoTrackDebugInfo { move(track), move(decoding), move(last_frame) };
}

template<>
ErrorOr<Media::AudioTrackDebugInfo> decode(Decoder& decoder)
{
    auto track = TRY(decoder.decode<Media::Track>());
    auto decoding = TRY(decoder.decode<Media::TrackDecodingDebugInfo>());
    auto decoded_sample_specification = TRY(decoder.decode<Optional<Audio::SampleSpecification>>());
    return Media::AudioTrackDebugInfo { move(track), move(decoding), decoded_sample_specification };
}

template<>
ErrorOr<Media::DemuxerDebugInfo> decode(Decoder& decoder)
{
    auto name = TRY(decoder.decode<String>());
    auto scan_state = TRY(decoder.decode<Media::DemuxerScanState>());
    auto video_tracks = TRY(decoder.decode<Vector<Media::VideoTrackDebugInfo>>());
    auto audio_tracks = TRY(decoder.decode<Vector<Media::AudioTrackDebugInfo>>());
    return Media::DemuxerDebugInfo { move(name), move(scan_state), move(video_tracks), move(audio_tracks) };
}

template<>
ErrorOr<Media::AudioOutputDebugInfo> decode(Decoder& decoder)
{
    auto stream_name = TRY(decoder.decode<Optional<String>>());
    auto stream_sample_specification = TRY(decoder.decode<Optional<Audio::SampleSpecification>>());
    auto disabled_reason = TRY(decoder.decode<Optional<String>>());
    return Media::AudioOutputDebugInfo { move(stream_name), stream_sample_specification, move(disabled_reason) };
}

template<>
ErrorOr<Media::PlaybackDebugInfo> decode(Decoder& decoder)
{
    auto demuxers = TRY(decoder.decode<Vector<Media::DemuxerDebugInfo>>());
    auto audio_output = TRY(decoder.decode<Optional<Media::AudioOutputDebugInfo>>());
    return Media::PlaybackDebugInfo { move(demuxers), move(audio_output) };
}

}
