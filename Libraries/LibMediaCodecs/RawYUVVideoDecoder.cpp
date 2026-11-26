/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibMediaCodecs/CodecParameters.h>
#include <LibMediaCodecs/RawYUVVideoDecoder.h>
#include <LibMediaCodecs/VideoFrame.h>
#include <LibMediaCodecs/VideoFrameMetadata.h>

namespace Media {

Optional<DecoderCapabilities> RawYUVVideoDecoder::capabilities(ParsedCodec const& codec)
{
    if (codec.codec_id() != CodecID::RawYUV)
        return {};
    return DecoderCapabilities { .smooth = true, .power_efficient = true };
}

DecoderErrorOr<NonnullOwnPtr<VideoDecoder>> RawYUVVideoDecoder::create(CodecID codec_id, ReadonlyBytes codec_initialization_data)
{
    if (codec_id != CodecID::RawYUV)
        return DecoderError::format(DecoderErrorCategory::NotImplemented, "Raw YUV decoder can't decode {}", codec_id);
    auto format = Codecs::RawYUVFormat::from_configuration(codec_initialization_data);
    if (format.is_error())
        return DecoderError::format(DecoderErrorCategory::Corrupted, "Invalid raw YUV configuration: {}", format.error());
    auto frame_pool = DECODER_TRY_ALLOC(VideoFramePool::create());
    return DECODER_TRY_ALLOC(adopt_nonnull_own_or_enomem(new (nothrow) RawYUVVideoDecoder(format.release_value(), move(frame_pool))));
}

RawYUVVideoDecoder::RawYUVVideoDecoder(Codecs::RawYUVFormat format, NonnullRefPtr<VideoFramePool> frame_pool)
    : m_format(format)
    , m_frame_pool(move(frame_pool))
{
}

RawYUVVideoDecoder::~RawYUVVideoDecoder() = default;

void RawYUVVideoDecoder::set_storage_freed_callback(Function<void()> callback)
{
    m_frame_pool->set_slot_freed_callback(move(callback));
}

DecoderErrorOr<void> RawYUVVideoDecoder::receive_coded_data(CodedFrame const& coded_frame, DecodeIntent intent)
{
    if (auto configuration = coded_frame.new_codec_configuration(); configuration.has_value()) {
        auto format = Codecs::RawYUVFormat::from_configuration(configuration.value());
        if (format.is_error())
            return DecoderError::format(DecoderErrorCategory::Corrupted, "Invalid raw YUV configuration: {}", format.error());
        m_format = format.release_value();
    }
    // Every raw frame stands alone, so one that is only a reference needs nothing done.
    if (intent == DecodeIntent::Reference)
        return {};
    auto layout = DECODER_TRY_ALLOC(frame_plane_layout(m_format.size, m_format.bit_depth, m_format.subsampling));
    if (!coded_frame.data().is_empty() && coded_frame.data().size() != layout.total_byte_count)
        return DecoderError::corrupted("Raw YUV frame is not the size of its planes"sv);
    m_pending_frames.enqueue({ coded_frame.presentation_timestamp(), coded_frame.duration(), m_format, DECODER_TRY_ALLOC(FixedArray<u8>::create(coded_frame.data())) });
    return {};
}

DecoderErrorOr<NonnullRefPtr<VideoFrame>> RawYUVVideoDecoder::take_next_output(ColorMetadata const& container_color_metadata, Optional<AK::Duration>)
{
    if (m_pending_frames.is_empty()) {
        if (m_reached_end_of_stream)
            return DecoderError::with_description(DecoderErrorCategory::EndOfStream, "Every raw frame has been taken"sv);
        return DecoderError::with_description(DecoderErrorCategory::NeedsMoreInput, "No raw frame is waiting"sv);
    }
    auto const& pending = m_pending_frames.head();
    auto layout = DECODER_TRY_ALLOC(frame_plane_layout(pending.format.size, pending.format.bit_depth, pending.format.subsampling));
    auto acquired_slot = m_frame_pool->try_acquire(layout.total_byte_count);
    if (!acquired_slot.has_value())
        return DecoderError::with_description(DecoderErrorCategory::TryAgain, "Every video frame slot is held elsewhere"sv);
    if (pending.data.is_empty())
        pending.format.fill_with_black(acquired_slot->bytes);
    else
        pending.data.span().copy_to(acquired_slot->bytes);

    ColorMetadata color_metadata;
    color_metadata.cicp = pending.format.cicp;
    color_metadata.adopt_specified_values(container_color_metadata);
    auto frame = DECODER_TRY_ALLOC(try_make_ref_counted<VideoFrame>(pending.timestamp, pending.duration, pending.format.size.to_type<u32>(), pending.format.bit_depth, pending.format.subsampling, move(color_metadata), acquired_slot->storage, Optional<Gfx::AlphaType> {}));
    m_pending_frames.dequeue();
    return frame;
}

void RawYUVVideoDecoder::flush()
{
    m_pending_frames.clear();
    m_reached_end_of_stream = false;
}

}
