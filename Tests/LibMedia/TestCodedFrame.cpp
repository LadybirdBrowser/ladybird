/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <LibMediaCodecs/CodedFrame.h>
#include <LibTest/TestCase.h>

TEST_CASE(a_frame_that_borrows_its_data_reads_its_callers_and_a_copy_of_it_owns_a_copy)
{
    Array<u8, 3> data { 1, 2, 3 };
    Array<u8, 1> configuration { 4 };
    Array<u8, 2> alpha_data { 9, 9 };
    Media::CodedFrame::BorrowedData borrowed_data {
        .data = data,
        .new_codec_configuration = configuration.span(),
        .alpha_data = alpha_data,
    };
    auto frame = Media::CodedFrame::borrowing(Media::CodecID::VP9, AK::Duration::from_milliseconds(40), AK::Duration::from_milliseconds(20), AK::Duration::from_milliseconds(10), Media::FrameFlags::Keyframe, borrowed_data);
    frame.set_leading_discard(AK::Duration::from_milliseconds(5));
    frame.set_maximum_scene_luminance(400.0f);

    EXPECT_EQ(frame.data().data(), data.data());
    EXPECT_EQ(frame.data().size(), data.size());
    EXPECT_EQ(frame.new_codec_configuration().value().data(), configuration.data());
    EXPECT_EQ(frame.alpha_data().value().data(), alpha_data.data());

    Media::CodedFrame moved_frame { move(frame) };
    EXPECT_EQ(moved_frame.data().data(), data.data());
    EXPECT_EQ(moved_frame.alpha_data().value().data(), alpha_data.data());

    Media::CodedFrame copy { moved_frame };
    EXPECT(copy.data().data() != data.data());
    EXPECT_EQ(copy.data(), data.span());
    EXPECT(copy.new_codec_configuration().value().data() != configuration.data());
    EXPECT_EQ(copy.new_codec_configuration().value(), configuration.span());
    EXPECT(copy.alpha_data().value().data() != alpha_data.data());
    EXPECT_EQ(copy.alpha_data().value(), alpha_data.span());
    EXPECT_EQ(copy.presentation_timestamp(), AK::Duration::from_milliseconds(40));
    EXPECT_EQ(copy.leading_discard(), AK::Duration::from_milliseconds(5));
    EXPECT_EQ(copy.maximum_scene_luminance(), Optional<float> { 400.0f });
    EXPECT(copy.is_keyframe());

    // A copy can be given data of its own, and assigning over a frame replaces whichever kind it was.
    copy.set_alpha_data(MUST(FixedArray<u8>::create({ 7 })));
    EXPECT_EQ(copy.alpha_data().value().size(), 1u);
    moved_frame = move(copy);
    EXPECT_EQ(moved_frame.alpha_data().value()[0], 7);
    EXPECT(moved_frame.data().data() != data.data());
}

TEST_CASE(a_frame_that_borrows_no_configuration_or_alpha_has_none)
{
    Array<u8, 1> data { 1 };
    Media::CodedFrame::BorrowedData borrowed_data { .data = data, .new_codec_configuration = {}, .alpha_data = {} };
    auto frame = Media::CodedFrame::borrowing(Media::CodecID::Opus, AK::Duration::zero(), AK::Duration::zero(), AK::Duration::zero(), Media::FrameFlags::None, borrowed_data);
    EXPECT(!frame.new_codec_configuration().has_value());
    EXPECT(!frame.alpha_data().has_value());

    Media::CodedFrame copy { frame };
    EXPECT(!copy.new_codec_configuration().has_value());
    EXPECT(!copy.alpha_data().has_value());
    EXPECT_EQ(copy.data(), data.span());
}
