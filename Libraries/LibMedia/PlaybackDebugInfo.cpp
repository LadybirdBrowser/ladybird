/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibMedia/PlaybackDebugInfo.h>

namespace Media {

void TrackDecodingDebugInfo::record_fallback(String decoder_name, DecoderError error)
{
    static constexpr size_t MAXIMUM_RECORDED_FALLBACKS = 8;
    if (fallbacks.size() == MAXIMUM_RECORDED_FALLBACKS)
        fallbacks.remove(0);
    fallbacks.append({ move(decoder_name), move(error) });
}

}

namespace IPC {

template<>
ErrorOr<void> encode(Encoder& encoder, Media::DecoderFallback const& fallback)
{
    TRY(encoder.encode(fallback.decoder_name));
    TRY(encoder.encode(fallback.error));
    return {};
}

template<>
ErrorOr<Media::DecoderFallback> decode(Decoder& decoder)
{
    auto decoder_name = TRY(decoder.decode<String>());
    auto error = TRY(decoder.decode<Media::DecoderError>());
    return Media::DecoderFallback { move(decoder_name), move(error) };
}

template<>
ErrorOr<void> encode(Encoder& encoder, Media::TrackDecodingDebugInfo const& decoding)
{
    TRY(encoder.encode(decoding.codec));
    TRY(encoder.encode(decoding.decoder_name));
    TRY(encoder.encode(decoding.fallbacks));
    TRY(encoder.encode(decoding.is_suspended));
    return {};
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
ErrorOr<void> encode(Encoder& encoder, Media::VideoFrameDebugInfo const& frame)
{
    TRY(encoder.encode(frame.metadata));
    return encoder.encode(frame.surface_format);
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
ErrorOr<void> encode(Encoder& encoder, Media::VideoTrackDebugInfo const& track)
{
    TRY(encoder.encode(track.track));
    TRY(encoder.encode(track.decoding));
    TRY(encoder.encode(track.last_frame));
    return {};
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
ErrorOr<void> encode(Encoder& encoder, Media::AudioTrackDebugInfo const& track)
{
    TRY(encoder.encode(track.track));
    TRY(encoder.encode(track.decoding));
    TRY(encoder.encode(track.decoded_sample_specification));
    return {};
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
ErrorOr<void> encode(Encoder& encoder, Media::DemuxerDebugInfo const& demuxer)
{
    TRY(encoder.encode(demuxer.name));
    TRY(encoder.encode(demuxer.scan_state));
    TRY(encoder.encode(demuxer.video_tracks));
    TRY(encoder.encode(demuxer.audio_tracks));
    return {};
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
ErrorOr<void> encode(Encoder& encoder, Media::AudioOutputDebugInfo const& output)
{
    TRY(encoder.encode(output.stream_name));
    TRY(encoder.encode(output.stream_sample_specification));
    TRY(encoder.encode(output.disabled_reason));
    return {};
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
ErrorOr<void> encode(Encoder& encoder, Media::PlaybackDebugInfo const& info)
{
    TRY(encoder.encode(info.demuxers));
    TRY(encoder.encode(info.audio_output));
    return {};
}

template<>
ErrorOr<Media::PlaybackDebugInfo> decode(Decoder& decoder)
{
    auto demuxers = TRY(decoder.decode<Vector<Media::DemuxerDebugInfo>>());
    auto audio_output = TRY(decoder.decode<Optional<Media::AudioOutputDebugInfo>>());
    return Media::PlaybackDebugInfo { move(demuxers), move(audio_output) };
}

}
