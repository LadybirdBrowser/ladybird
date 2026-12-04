/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/GenericShorthands.h>
#include <LibMediaCodecs/CodedFrame.h>
#include <LibMediaCodecs/PairedVideoDecoders.h>
#include <LibMediaCodecs/VideoFrame.h>

namespace Media {

PairedVideoDecoders::PairedVideoDecoders(NonnullOwnPtr<VideoDecoder> color_decoder, NonnullOwnPtr<VideoDecoder> alpha_decoder)
    : m_color_decoder(move(color_decoder))
    , m_alpha_decoder(move(alpha_decoder))
{
}

void PairedVideoDecoders::set_storage_freed_callback(Function<void()> callback)
{
    auto shared = make_ref_counted<SharedCallback<>>();
    shared->callback = move(callback);
    for (auto* decoder : { m_color_decoder.ptr(), m_alpha_decoder.ptr() }) {
        decoder->set_storage_freed_callback([shared] {
            if (shared->callback)
                shared->callback();
        });
    }
}

void PairedVideoDecoders::set_decode_completed_callback(Function<void(DecodeCompletion)> callback)
{
    auto shared = make_ref_counted<SharedCallback<DecodeCompletion>>();
    shared->callback = move(callback);
    for (auto* decoder : { m_color_decoder.ptr(), m_alpha_decoder.ptr() }) {
        decoder->set_decode_completed_callback([shared](DecodeCompletion completion) {
            if (shared->callback)
                shared->callback(completion);
        });
    }
}

bool PairedVideoDecoders::has_any_decode_in_progress() const
{
    if (m_color_frames_awaiting_alpha.is_empty())
        return m_color_decoder->has_any_decode_in_progress();
    // A frame is only handed out once it is known what alpha it has, which the alpha decoder may yet say.
    if (!m_color_frames_awaiting_alpha.head().was_submitted_with_alpha)
        return true;
    return m_color_decoder->has_any_decode_in_progress() || !m_alpha_frames_awaiting_color.is_empty() || m_alpha_decoder->has_any_decode_in_progress();
}

DecoderErrorOr<void> PairedVideoDecoders::receive_coded_data(CodedFrame const& color, Optional<CodedFrame const&> alpha, DecodeIntent intent)
{
    // The alpha goes first. If its decoder refuses it, the colour decoder has not taken a frame that the decoder
    // replacing the pair is given again.
    auto timestamp = color.presentation_timestamp();
    if (alpha.has_value())
        TRY(m_alpha_decoder->receive_coded_data(alpha.value(), intent));
    TRY(m_color_decoder->receive_coded_data(color, intent));

    if (intent == DecodeIntent::Output)
        m_submitted_frames_had_alpha.ensure(timestamp.to_nanoseconds()).append(alpha.has_value());
    return {};
}

void PairedVideoDecoders::signal_end_of_stream()
{
    m_color_decoder->signal_end_of_stream();
    m_alpha_decoder->signal_end_of_stream();
}

void PairedVideoDecoders::flush()
{
    m_color_decoder->flush();
    m_alpha_decoder->flush();
    m_color_frames_awaiting_alpha.clear();
    m_alpha_frames_awaiting_color.clear();
    m_submitted_frames_had_alpha.clear();
}

DecoderErrorOr<PairedVideoDecoders::StoppedFor> PairedVideoDecoders::take_ready_frames(VideoDecoder& decoder, ColorMetadata const& container_color_metadata, Optional<AK::Duration> target, Function<void(NonnullRefPtr<VideoFrame>)> const& take_frame)
{
    while (true) {
        auto frame_or_error = decoder.take_next_output(container_color_metadata, target);
        if (!frame_or_error.is_error()) {
            take_frame(frame_or_error.release_value());
            continue;
        }
        if (first_is_one_of(frame_or_error.error().category(), DecoderErrorCategory::EndOfStream, DecoderErrorCategory::NeedsMoreInput, DecoderErrorCategory::TryAgain))
            return StoppedFor { frame_or_error.release_error() };
        return frame_or_error.release_error();
    }
}

bool PairedVideoDecoders::take_record_of_submitted_frame(AK::Duration timestamp)
{
    auto key = timestamp.to_nanoseconds();
    // A frame that was submitted with no record of it here is taken to have alpha, which it is then matched to.
    auto was_submitted_with_alpha = true;
    if (auto submitted = m_submitted_frames_had_alpha.get(key); submitted.has_value()) {
        // A frame that is never handed out, as a hidden one is not, may share the timestamp of one that is. It leaves
        // its record behind, so a record of alpha is taken ahead of one of none.
        auto index_with_alpha = submitted.value().find_first_index(true);
        was_submitted_with_alpha = submitted.value().take(index_with_alpha.value_or(0));
        if (submitted.value().is_empty())
            m_submitted_frames_had_alpha.remove(key);
    }
    // Frames come out in the order of their timestamps, so those from before this one never will.
    m_submitted_frames_had_alpha.remove_all_matching([&](auto submitted_timestamp, auto const&) { return submitted_timestamp < key; });
    return was_submitted_with_alpha;
}

DecoderErrorOr<PairedVideoDecoders::Output> PairedVideoDecoders::take_next_output(ColorMetadata const& container_color_metadata, Optional<AK::Duration> target)
{
    // Every frame that either decoder has ready is taken, so that neither is kept from taking more coded data by a frame
    // that waits on the other decoder.
    auto alpha_decoder_stopped_for = TRY(take_ready_frames(*m_alpha_decoder, {}, target, [&](auto frame) {
        m_alpha_frames_awaiting_color.enqueue(move(frame));
    }));
    auto color_decoder_stopped_for = TRY(take_ready_frames(*m_color_decoder, container_color_metadata, target, [&](auto frame) {
        auto was_submitted_with_alpha = take_record_of_submitted_frame(frame->timestamp());
        m_color_frames_awaiting_alpha.enqueue({ move(frame), was_submitted_with_alpha });
    }));
    if (m_color_frames_awaiting_alpha.is_empty())
        return move(color_decoder_stopped_for.error);

    auto hand_out = [&](RefPtr<VideoFrame> alpha) {
        return Output { m_color_frames_awaiting_alpha.dequeue().frame, move(alpha) };
    };
    if (!m_color_frames_awaiting_alpha.head().was_submitted_with_alpha)
        return hand_out(nullptr);
    auto color_timestamp = m_color_frames_awaiting_alpha.head().frame->timestamp();

    while (!m_alpha_frames_awaiting_color.is_empty()) {
        auto alpha_timestamp = m_alpha_frames_awaiting_color.head()->timestamp();
        if (alpha_timestamp == color_timestamp)
            return hand_out(m_alpha_frames_awaiting_color.dequeue());
        // An alpha frame from after this frame is kept for the frame it belongs to, and one from before it belongs to
        // a frame that was never handed out.
        if (alpha_timestamp > color_timestamp)
            return hand_out(nullptr);
        (void)m_alpha_frames_awaiting_color.dequeue();
    }

    // An alpha stream that ends early leaves the frames after it without alpha.
    if (alpha_decoder_stopped_for.error.category() == DecoderErrorCategory::EndOfStream)
        return hand_out(nullptr);
    return move(alpha_decoder_stopped_for.error);
}

}
