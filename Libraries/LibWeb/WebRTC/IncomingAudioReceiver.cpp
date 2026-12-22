/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Debug.h>
#include <LibMediaCodecs/AudioBlock.h>
#include <LibWeb/HTML/DedicatedWorkerThreadLink.h>
#include <LibWeb/MediaCapture/MediaStreamTrack.h>
#include <LibWeb/MediaCapture/TrackMedia.h>
#include <LibWeb/WebRTC/IncomingAudioReceiver.h>
#include <LibWeb/WebRTC/RTCRtpReceiver.h>

namespace Web::WebRTC {

NonnullRefPtr<IncomingAudioReceiver> IncomingAudioReceiver::create(RTCRtpReceiver const& receiver)
{
    return adopt_ref(*new IncomingAudioReceiver(receiver));
}

IncomingAudioReceiver::IncomingAudioReceiver(RTCRtpReceiver const& receiver)
    : TransformedAudioSink(Direct {})
    , m_track(receiver.track()->media().audio_fanout())
    , m_source_log(FrameSourceLog::of(receiver))
{
}

IncomingAudioReceiver::~IncomingAudioReceiver() = default;

void IncomingAudioReceiver::add_source(u64 source_id)
{
    MutexLocker locker(m_mutex);
    m_sources.ensure(source_id);
}

void IncomingAudioReceiver::remove_source(u64 source_id)
{
    MutexLocker locker(m_mutex);
    m_sources.remove(source_id);
}

void IncomingAudioReceiver::receive_packet(u64 source_id, EncodedFrame frame, ReadonlySpan<u32> csrcs, Optional<u8> audio_level, ReadonlyBytes csrc_levels)
{
    MutexLocker locker(m_mutex);
    auto source = m_sources.find(source_id);
    if (source == m_sources.end() || m_route.has<Nowhere>())
        return;
    source->value.ssrc = frame.ssrc;
    m_source_log.received_frame(frame.ssrc, frame.rtp_timestamp, csrcs, audio_level, csrc_levels);

    if (auto const* transform = m_route.get_pointer<ToScriptTransform>())
        transform->worker->rtc_transform_encoded_frame(transform->transform_id, move(frame));
    else
        decode_and_give_to_track(source->value, frame);
}

void IncomingAudioReceiver::deliver_transformed_frame(EncodedFrame const& frame)
{
    for (auto& [_, source] : m_sources) {
        if (source.ssrc == frame.ssrc) {
            decode_and_give_to_track(source, frame);
            return;
        }
    }
}

void IncomingAudioReceiver::decode_and_give_to_track(Source& source, EncodedFrame const& frame)
{
    // RFC 3551, 6: PCMU and PCMA have the static payload types 0 and 8, and are sampled at 8000 Hz in one channel.
    //     Opus, the only other codec that is negotiated for audio, has a dynamic payload type, and always runs at
    //     48 kHz; the channel count comes from the stream.
    static constexpr u8 PCMU_PAYLOAD_TYPE = 0;
    static constexpr u8 PCMA_PAYLOAD_TYPE = 8;
    auto codec = frame.payload_type == PCMU_PAYLOAD_TYPE ? Media::CodecID::MuLaw
        : frame.payload_type == PCMA_PAYLOAD_TYPE        ? Media::CodecID::ALaw
                                                         : Media::CodecID::Opus;
    auto is_opus = codec == Media::CodecID::Opus;
    auto sample_specification = is_opus ? Audio::SampleSpecification(48000, Audio::ChannelMap::stereo()) : Audio::SampleSpecification(8000, Audio::ChannelMap::mono());

    if (!source.decoder.has_value() || source.decoder->codec != codec) {
        auto decoder_or_error = MediaClient::AudioDecoder::try_create(codec, sample_specification, {});
        if (decoder_or_error.is_error()) {
            dbgln("IncomingAudioReceiver: {} decoder init failed for ssrc={}: {}", codec, frame.ssrc, decoder_or_error.error().description());
            return;
        }
        source.decoder = Decoder { .codec = codec, .decoder = decoder_or_error.release_value(), .timing = {} };
    }
    auto& decoder = *source.decoder->decoder;
    auto captured_at = source.decoder->timing.capture_time_of(frame.rtp_timestamp, sample_specification.sample_rate(), MonotonicTime::now());

    auto timestamp = AK::Duration::from_time_units(frame.rtp_timestamp, 1, sample_specification.sample_rate());
    if (auto result = decoder.receive_coded_data(timestamp, frame.payload.bytes()); result.is_error()) {
        dbgln_if(WEBRTC_DEBUG, "IncomingAudioReceiver: {} receive_coded_data failed: {}", codec, result.error().description());
        return;
    }
    Media::AudioBlock block {};
    if (auto result = decoder.write_next_block(block); result.is_error() || block.is_empty())
        return;

    m_interleaved_samples.resize(block.sample_count());
    block.copy_to_interleaved(m_interleaved_samples.span());
    dbgln_if(WEBRTC_DEBUG, "IncomingAudioReceiver: decoded audio ssrc={} frames={} spec={}", frame.ssrc, block.frame_count(), block.sample_specification());
    m_source_log.delivered_frame(frame.ssrc, frame.rtp_timestamp);
    m_track->deliver(m_interleaved_samples.data(), block.frame_count(), block.channel_count(), block.sample_specification().sample_rate(), captured_at);
}

}
