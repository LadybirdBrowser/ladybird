/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullOwnPtr.h>
#include <AK/kmalloc.h>
#include <LibMediaCodecs/Codecs/H265.h>
#include <LibMediaCodecs/Codecs/VideoBitstreamMetadataTracker.h>
#include <LibMediaCodecs/CodedFrame.h>
#include <LibMediaCodecs/VideoDecoder.h>
#include <LibMediaCodecs/VideoFrame.h>

// Gives a decoder each frame with what MediaServer reads from the frame's bitstream for it: the frame's metadata, and,
// for a decoder that restricts H.265 streams to their base layer, video parameter sets that declare that layer alone.
class BitstreamReadingVideoDecoder final : public Media::VideoDecoder {
    AK_ALLOC_WITH_KMALLOC;

public:
    static NonnullOwnPtr<BitstreamReadingVideoDecoder> create(NonnullOwnPtr<Media::VideoDecoder> decoder, Media::CodecID codec_id, ReadonlyBytes codec_initialization_data)
    {
        return adopt_own(*new BitstreamReadingVideoDecoder(move(decoder), codec_id, codec_initialization_data));
    }

    Media::VideoDecoder& decoder() { return *m_decoder; }

    virtual void set_storage_freed_callback(Function<void()> callback) override { m_decoder->set_storage_freed_callback(move(callback)); }
    virtual void set_decode_completed_callback(Function<void(Media::DecodeCompletion)> callback) override { m_decoder->set_decode_completed_callback(move(callback)); }
    virtual bool has_any_decode_in_progress() const override { return m_decoder->has_any_decode_in_progress(); }
    virtual bool restricts_to_base_layer() const override { return m_decoder->restricts_to_base_layer(); }

    virtual Media::DecoderErrorOr<void> receive_coded_data(Media::CodedFrame const& coded_frame, Media::DecodeIntent intent) override
    {
        auto const& high_dynamic_range_metadata = m_metadata_tracker.apply_coded_frame(coded_frame);
        Media::VideoBitstreamMetadata metadata {
            .high_dynamic_range_metadata = high_dynamic_range_metadata,
            .declared_alpha_type = m_metadata_tracker.alpha_type_declared_by_frame(),
            .alpha_type_of_configuration = m_metadata_tracker.alpha_type_of_configuration(),
        };
        Optional<Media::CodedFrame> restricted_frame;
        if (m_base_layer_restriction.has_value())
            restricted_frame = MUST(m_base_layer_restriction.value().restricted_frame(coded_frame));
        auto frame = restricted_frame.has_value() ? restricted_frame.release_value() : coded_frame;
        frame.set_bitstream_metadata(metadata);
        return m_decoder->receive_coded_data(frame, intent);
    }

    virtual void signal_end_of_stream() override { m_decoder->signal_end_of_stream(); }

    virtual Media::DecoderErrorOr<NonnullRefPtr<Media::VideoFrame>> take_next_output(Media::ColorMetadata const& container_color_metadata, Optional<AK::Duration> target = {}) override
    {
        return m_decoder->take_next_output(container_color_metadata, target);
    }

    virtual void flush() override
    {
        m_metadata_tracker.forget_stream();
        m_decoder->flush();
    }

    virtual String name() const override { return m_decoder->name(); }

private:
    BitstreamReadingVideoDecoder(NonnullOwnPtr<Media::VideoDecoder> decoder, Media::CodecID codec_id, ReadonlyBytes codec_initialization_data)
        : m_decoder(move(decoder))
        , m_metadata_tracker(codec_id, codec_initialization_data)
    {
        if (m_decoder->restricts_to_base_layer()) {
            m_base_layer_restriction = Media::Codecs::H265::BaseLayerRestriction {};
            (void)MUST(m_base_layer_restriction.value().restricted_configuration(codec_initialization_data));
        }
    }

    NonnullOwnPtr<Media::VideoDecoder> m_decoder;
    Media::Codecs::VideoBitstreamMetadataTracker m_metadata_tracker;
    Optional<Media::Codecs::H265::BaseLayerRestriction> m_base_layer_restriction;
};

template<typename Decoder>
NonnullOwnPtr<Media::VideoDecoder> reading_bitstream_of(NonnullOwnPtr<Decoder> decoder, Media::CodecID codec_id, ReadonlyBytes codec_initialization_data)
{
    return BitstreamReadingVideoDecoder::create(move(decoder), codec_id, codec_initialization_data);
}
