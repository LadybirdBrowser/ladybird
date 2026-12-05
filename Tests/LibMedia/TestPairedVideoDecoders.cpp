/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Queue.h>
#include <LibMediaCodecs/CodedFrame.h>
#include <LibMediaCodecs/PairedVideoDecoders.h>
#include <LibMediaCodecs/SeparateAlphaVideoDecoder.h>
#include <LibMediaCodecs/VideoFrame.h>
#include <LibMediaCodecs/VideoFramePool.h>
#include <LibTest/TestCase.h>

namespace {

// What a test sets on a decoder it has handed over to the pair.
struct Script {
    // The frames a decoder holds back, as one that reorders its pictures does until more have arrived.
    size_t held_back_frame_count { 0 };
    bool refuses_coded_data { false };
    // Even a frame decoded only to be referenced counts.
    bool refuses_coded_data_while_a_frame_waits { false };
    size_t flush_count { 0 };
    size_t received_frame_count { 0 };
    // The frames received next that are decoded but never handed out, as a hidden frame is.
    size_t hidden_frame_count { 0 };
    Function<void()> storage_freed_callback;
    Function<void(Media::DecodeCompletion)> decode_completed_callback;
};

// Hands out a blank frame for every coded frame it was given to output, in the order they came.
class ScriptedVideoDecoder final : public Media::VideoDecoder {
public:
    AK_ALLOC_WITH_KMALLOC;

    static constexpr Gfx::Size<u32> FRAME_SIZE { 16, 16 };

    explicit ScriptedVideoDecoder(Script& script)
        : m_script(script)
        , m_frame_pool(MUST(Media::VideoFramePool::create()))
    {
    }

    virtual void set_storage_freed_callback(Function<void()> callback) override { m_script.storage_freed_callback = move(callback); }
    virtual void set_decode_completed_callback(Function<void(Media::DecodeCompletion)> callback) override { m_script.decode_completed_callback = move(callback); }
    virtual bool has_any_decode_in_progress() const override { return output_is_ready(); }

    virtual Media::DecoderErrorOr<void> receive_coded_data(Media::CodedFrame const& coded_frame, Media::DecodeIntent intent) override
    {
        if (m_script.refuses_coded_data)
            return Media::DecoderError::with_description(Media::DecoderErrorCategory::NotImplemented, "The decoder refuses its stream"sv);
        if (m_script.refuses_coded_data_while_a_frame_waits && frame_is_ready())
            return Media::DecoderError::with_description(Media::DecoderErrorCategory::TryAgain, "A decoded frame waits to be taken"sv);
        m_script.received_frame_count++;
        if (m_script.hidden_frame_count > 0) {
            m_script.hidden_frame_count--;
            return {};
        }
        m_frames.enqueue({ coded_frame.presentation_timestamp(), intent == Media::DecodeIntent::Output });
        return {};
    }

    virtual void signal_end_of_stream() override { m_reached_end_of_stream = true; }

    virtual Media::DecoderErrorOr<NonnullRefPtr<Media::VideoFrame>> take_next_output(Media::ColorMetadata const& container_color_metadata, Optional<AK::Duration>) override
    {
        while (frame_is_ready() && !m_frames.head().is_output)
            m_frames.dequeue();
        if (!output_is_ready()) {
            if (m_reached_end_of_stream)
                return Media::DecoderError::with_description(Media::DecoderErrorCategory::EndOfStream, "Every frame has been taken"sv);
            return Media::DecoderError::with_description(Media::DecoderErrorCategory::NeedsMoreInput, "No frame is ready"sv);
        }
        auto slot = m_frame_pool->try_acquire(FRAME_SIZE.width() * FRAME_SIZE.height() * 3 / 2);
        if (!slot.has_value())
            return Media::DecoderError::with_description(Media::DecoderErrorCategory::TryAgain, "Every video frame slot is held elsewhere"sv);
        return make_ref_counted<Media::VideoFrame>(m_frames.dequeue().timestamp, AK::Duration::from_milliseconds(10), FRAME_SIZE, 8, Media::Subsampling::yuv420(), container_color_metadata, move(slot->storage), Optional<Gfx::AlphaType> {});
    }

    virtual void flush() override
    {
        m_frames.clear();
        m_reached_end_of_stream = false;
        m_script.flush_count++;
    }

    virtual String name() const override { return "Scripted test decoder"_string; }

private:
    struct DecodedFrame {
        AK::Duration timestamp;
        bool is_output { false };
    };

    bool frame_is_ready() const
    {
        if (m_frames.is_empty())
            return false;
        return m_reached_end_of_stream || m_frames.size() > m_script.held_back_frame_count;
    }

    bool output_is_ready() const { return frame_is_ready() && m_frames.head().is_output; }

    Script& m_script;
    NonnullRefPtr<Media::VideoFramePool> m_frame_pool;
    Queue<DecodedFrame> m_frames;
    bool m_reached_end_of_stream { false };
};

struct Pair {
    Script color;
    Script alpha;
    Media::PairedVideoDecoders decoders { make<ScriptedVideoDecoder>(color), make<ScriptedVideoDecoder>(alpha) };
};

Media::CodedFrame coded_frame_at(i64 milliseconds)
{
    auto timestamp = AK::Duration::from_milliseconds(milliseconds);
    return { Media::CodecID::H265, timestamp, timestamp, AK::Duration::from_milliseconds(10), Media::FrameFlags::None, MUST(FixedArray<u8>::create(1)) };
}

Media::DecoderErrorOr<void> receive_frame_with_alpha(Media::PairedVideoDecoders& decoders, i64 milliseconds)
{
    auto color = coded_frame_at(milliseconds);
    auto alpha = coded_frame_at(milliseconds);
    return decoders.receive_coded_data(color, alpha, Media::DecodeIntent::Output);
}

Media::DecoderErrorOr<void> receive_frame_without_alpha(Media::PairedVideoDecoders& decoders, i64 milliseconds)
{
    return decoders.receive_coded_data(coded_frame_at(milliseconds), {}, Media::DecodeIntent::Output);
}

void expect_no_output_without_more_input(Media::PairedVideoDecoders& decoders)
{
    auto output = decoders.take_next_output({});
    EXPECT(output.is_error());
    if (output.is_error())
        EXPECT_EQ(output.error().category(), Media::DecoderErrorCategory::NeedsMoreInput);
}

}

TEST_CASE(frames_are_handed_out_with_the_alpha_frame_of_their_timestamp)
{
    Pair pair;
    for (i64 milliseconds : { 0, 10, 20 })
        MUST(receive_frame_with_alpha(pair.decoders, milliseconds));

    for (i64 milliseconds : { 0, 10, 20 }) {
        auto output = MUST(pair.decoders.take_next_output({}));
        EXPECT_EQ(output.color->timestamp(), AK::Duration::from_milliseconds(milliseconds));
        EXPECT(output.alpha != nullptr);
        if (output.alpha != nullptr)
            EXPECT_EQ(output.alpha->timestamp(), output.color->timestamp());
    }
    expect_no_output_without_more_input(pair.decoders);
}

TEST_CASE(a_frame_submitted_without_alpha_is_handed_out_without_an_alpha_frame)
{
    Pair pair;
    MUST(receive_frame_with_alpha(pair.decoders, 0));
    MUST(receive_frame_without_alpha(pair.decoders, 10));
    MUST(receive_frame_with_alpha(pair.decoders, 20));

    EXPECT(MUST(pair.decoders.take_next_output({})).alpha != nullptr);
    auto without_alpha = MUST(pair.decoders.take_next_output({}));
    EXPECT_EQ(without_alpha.color->timestamp(), AK::Duration::from_milliseconds(10));
    EXPECT(without_alpha.alpha == nullptr);
    // The alpha frame that was ready meanwhile is the next frame's.
    auto with_alpha = MUST(pair.decoders.take_next_output({}));
    EXPECT_EQ(with_alpha.color->timestamp(), AK::Duration::from_milliseconds(20));
    EXPECT(with_alpha.alpha != nullptr);
}

TEST_CASE(a_frame_waits_for_its_alpha_frame_to_be_decoded)
{
    Pair pair;
    pair.alpha.held_back_frame_count = 1;
    MUST(receive_frame_with_alpha(pair.decoders, 0));

    // The frame's colour is ready, but its alpha takes another coded frame to come out.
    expect_no_output_without_more_input(pair.decoders);
    EXPECT(!pair.decoders.has_any_decode_in_progress());

    MUST(receive_frame_with_alpha(pair.decoders, 10));
    EXPECT(pair.decoders.has_any_decode_in_progress());
    auto output = MUST(pair.decoders.take_next_output({}));
    EXPECT_EQ(output.color->timestamp(), AK::Duration::zero());
    EXPECT(output.alpha != nullptr);
}

TEST_CASE(the_end_of_the_stream_brings_out_the_frames_held_back)
{
    Pair pair;
    pair.alpha.held_back_frame_count = 1;
    MUST(receive_frame_with_alpha(pair.decoders, 0));
    MUST(receive_frame_with_alpha(pair.decoders, 10));
    pair.decoders.signal_end_of_stream();

    EXPECT(MUST(pair.decoders.take_next_output({})).alpha != nullptr);
    EXPECT(MUST(pair.decoders.take_next_output({})).alpha != nullptr);
    auto end = pair.decoders.take_next_output({});
    EXPECT(end.is_error());
    if (end.is_error())
        EXPECT_EQ(end.error().category(), Media::DecoderErrorCategory::EndOfStream);
}

// A seek decodes the frames before its target only to be referenced, and the alpha decoder has to be emptied of those
// as much as the colour decoder is.
TEST_CASE(frames_decoded_only_for_reference_are_taken_from_both_decoders)
{
    Pair pair;
    pair.color.refuses_coded_data_while_a_frame_waits = true;
    pair.alpha.refuses_coded_data_while_a_frame_waits = true;
    for (i64 milliseconds = 0; milliseconds < 30; milliseconds += 10) {
        auto color = coded_frame_at(milliseconds);
        auto alpha = coded_frame_at(milliseconds);
        MUST(pair.decoders.receive_coded_data(color, alpha, Media::DecodeIntent::Reference));
        expect_no_output_without_more_input(pair.decoders);
    }

    MUST(receive_frame_with_alpha(pair.decoders, 30));
    auto output = MUST(pair.decoders.take_next_output({}));
    EXPECT_EQ(output.color->timestamp(), AK::Duration::from_milliseconds(30));
    EXPECT(output.alpha != nullptr);
}

TEST_CASE(either_decoder_refusing_its_stream_is_reported_as_it_was)
{
    {
        Pair pair;
        pair.alpha.refuses_coded_data = true;
        auto result = receive_frame_with_alpha(pair.decoders, 0);
        EXPECT(result.is_error());
        if (result.is_error())
            EXPECT_EQ(result.error().category(), Media::DecoderErrorCategory::NotImplemented);
    }
    {
        Pair pair;
        pair.color.refuses_coded_data = true;
        auto result = receive_frame_with_alpha(pair.decoders, 0);
        EXPECT(result.is_error());
        if (result.is_error())
            EXPECT_EQ(result.error().category(), Media::DecoderErrorCategory::NotImplemented);
    }
}

TEST_CASE(a_flush_forgets_the_frames_of_both_decoders)
{
    Pair pair;
    pair.alpha.held_back_frame_count = 1;
    MUST(receive_frame_with_alpha(pair.decoders, 0));
    MUST(receive_frame_without_alpha(pair.decoders, 10));
    // The colour of the first frame is held here while its alpha is awaited.
    expect_no_output_without_more_input(pair.decoders);

    pair.decoders.flush();
    EXPECT_EQ(pair.color.flush_count, 1u);
    EXPECT_EQ(pair.alpha.flush_count, 1u);
    expect_no_output_without_more_input(pair.decoders);

    // A frame at the timestamp of one that was submitted without alpha before the flush has alpha now.
    MUST(receive_frame_with_alpha(pair.decoders, 10));
    MUST(receive_frame_with_alpha(pair.decoders, 20));
    auto output = MUST(pair.decoders.take_next_output({}));
    EXPECT_EQ(output.color->timestamp(), AK::Duration::from_milliseconds(10));
    EXPECT(output.alpha != nullptr);
}

TEST_CASE(the_callbacks_of_both_decoders_reach_the_one_given_to_the_pair)
{
    Pair pair;
    size_t storage_freed_count = 0;
    size_t decode_completed_count = 0;
    pair.decoders.set_storage_freed_callback([&] { storage_freed_count++; });
    pair.decoders.set_decode_completed_callback([&](Media::DecodeCompletion) { decode_completed_count++; });

    pair.color.storage_freed_callback();
    pair.alpha.storage_freed_callback();
    pair.color.decode_completed_callback(Media::DecodeCompletion::ProducedOutput);
    pair.alpha.decode_completed_callback(Media::DecodeCompletion::ProducedOutput);
    EXPECT_EQ(storage_freed_count, 2u);
    EXPECT_EQ(decode_completed_count, 2u);
}

TEST_CASE(a_frame_never_handed_out_does_not_take_the_alpha_from_a_later_frame_of_its_timestamp)
{
    Pair pair;
    // The first frame is decoded only for reference after it was submitted for output, as a seek would have it.
    TRY_OR_FAIL(receive_frame_without_alpha(pair.decoders, 0));
    pair.decoders.flush();
    TRY_OR_FAIL(receive_frame_with_alpha(pair.decoders, 0));
    EXPECT(TRY_OR_FAIL(pair.decoders.take_next_output({})).alpha != nullptr);
}

TEST_CASE(a_colour_frame_that_waits_for_its_alpha_does_not_keep_the_colour_decoder_from_more_data)
{
    Pair pair;
    pair.color.refuses_coded_data_while_a_frame_waits = true;
    pair.alpha.held_back_frame_count = 2;

    for (auto milliseconds : { 0, 10, 20 }) {
        TRY_OR_FAIL(receive_frame_with_alpha(pair.decoders, milliseconds));
        if (milliseconds < 20)
            expect_no_output_without_more_input(pair.decoders);
    }
    auto output = TRY_OR_FAIL(pair.decoders.take_next_output({}));
    EXPECT_EQ(output.color->timestamp(), AK::Duration::zero());
    EXPECT(output.alpha != nullptr);
}

TEST_CASE(a_frame_never_handed_out_leaves_the_record_of_alpha_to_the_frame_of_its_timestamp)
{
    Pair pair;
    // A hidden frame comes without alpha and is never handed out, and the frame shown after it has its timestamp.
    pair.color.hidden_frame_count = 1;
    TRY_OR_FAIL(receive_frame_without_alpha(pair.decoders, 0));
    TRY_OR_FAIL(receive_frame_with_alpha(pair.decoders, 0));
    EXPECT(TRY_OR_FAIL(pair.decoders.take_next_output({})).alpha != nullptr);
}

TEST_CASE(frames_of_one_timestamp_keep_whether_each_had_alpha)
{
    Pair pair;
    TRY_OR_FAIL(receive_frame_with_alpha(pair.decoders, 0));
    TRY_OR_FAIL(receive_frame_without_alpha(pair.decoders, 0));
    EXPECT(TRY_OR_FAIL(pair.decoders.take_next_output({})).alpha != nullptr);
    EXPECT(TRY_OR_FAIL(pair.decoders.take_next_output({})).alpha == nullptr);
}

namespace {

struct DecoderWithSeparateAlpha {
    Script color;
    Script alpha;
    Media::SeparateAlphaVideoDecoder decoder { make<ScriptedVideoDecoder>(color), make<ScriptedVideoDecoder>(alpha) };
};

// The head of a VP9 keyframe, and an inter frame.
constexpr Array<u8, 16> vp9_keyframe { 0x82, 0x49, 0x83, 0x42, 0x00, 0x35, 0x50, 0x1d, 0xf6, 0x12, 0x38, 0x24, 0x1c, 0x18, 0xb8, 0x10 };
constexpr Array<u8, 4> vp9_inter_frame { 0x86, 0x00, 0x00, 0x00 };

Media::CodedFrame vp9_frame_at(i64 milliseconds, Media::FrameFlags flags, Optional<ReadonlyBytes> alpha_data)
{
    auto timestamp = AK::Duration::from_milliseconds(milliseconds);
    Media::CodedFrame frame { Media::CodecID::VP9, timestamp, timestamp, AK::Duration::from_milliseconds(10), flags, MUST(FixedArray<u8>::create(1)) };
    if (alpha_data.has_value())
        frame.set_alpha_data(MUST(FixedArray<u8>::create(alpha_data.value())));
    return frame;
}

}

TEST_CASE(the_alpha_of_a_frame_is_attached_to_its_picture)
{
    DecoderWithSeparateAlpha pair;
    TRY_OR_FAIL(pair.decoder.receive_coded_data(vp9_frame_at(0, Media::FrameFlags::Keyframe, vp9_keyframe.span()), Media::DecodeIntent::Output));
    TRY_OR_FAIL(pair.decoder.receive_coded_data(vp9_frame_at(10, Media::FrameFlags::None, vp9_inter_frame.span()), Media::DecodeIntent::Output));
    for (auto milliseconds : { 0, 10 }) {
        auto frame = TRY_OR_FAIL(pair.decoder.take_next_output({}));
        EXPECT_EQ(frame->timestamp(), AK::Duration::from_milliseconds(milliseconds));
        EXPECT(frame->attached_alpha().has_value());
        EXPECT(frame->alpha_type() == Gfx::AlphaType::Unpremultiplied);
    }
}

TEST_CASE(a_keyframe_whose_alpha_is_not_a_keyframe_is_corrupted)
{
    DecoderWithSeparateAlpha pair;
    auto result = pair.decoder.receive_coded_data(vp9_frame_at(0, Media::FrameFlags::Keyframe, vp9_inter_frame.span()), Media::DecodeIntent::Output);
    EXPECT(result.is_error());
    if (result.is_error())
        EXPECT_EQ(result.error().category(), Media::DecoderErrorCategory::Corrupted);
    EXPECT_EQ(pair.color.received_frame_count, 0u);
}

TEST_CASE(a_frame_without_alpha_is_opaque)
{
    DecoderWithSeparateAlpha pair;
    TRY_OR_FAIL(pair.decoder.receive_coded_data(vp9_frame_at(0, Media::FrameFlags::Keyframe, vp9_keyframe.span()), Media::DecodeIntent::Output));
    TRY_OR_FAIL(pair.decoder.receive_coded_data(vp9_frame_at(10, Media::FrameFlags::None, {}), Media::DecodeIntent::Output));
    EXPECT(TRY_OR_FAIL(pair.decoder.take_next_output({}))->alpha_type().has_value());
    EXPECT(!TRY_OR_FAIL(pair.decoder.take_next_output({}))->alpha_type().has_value());
}
