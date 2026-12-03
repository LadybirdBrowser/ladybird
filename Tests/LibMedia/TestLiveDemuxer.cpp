/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/Atomic.h>
#include <LibAudio/ChannelMap.h>
#include <LibAudio/SampleSpecification.h>
#include <LibCore/EventLoop.h>
#include <LibCore/System.h>
#include <LibMedia/LiveDemuxer.h>
#include <LibMedia/MediaTime.h>
#include <LibTest/TestCase.h>
#include <LibThreading/Thread.h>

namespace {

constexpr u32 SAMPLE_RATE = 48'000;
constexpr auto DELAY = Media::LiveDemuxer::PLAYBACK_DELAY;

AK::Duration milliseconds(i64 count)
{
    return AK::Duration::from_milliseconds(count);
}

// A clock that is at the given time at the given monotonic time, and is either stopped there or advancing from there.
struct Clock {
    Clock(AK::Duration time, Media::MediaTimeProgression progression)
        : writer(MUST(Media::MediaTimeWriter::create()))
    {
        writer.publish_monotonic_anchor(anchor, time, 1.0f, progression);
    }

    Media::MediaTimeReader reader() const { return MUST(Media::MediaTimeReader::create(writer.buffer())); }

    MonotonicTime anchor { MonotonicTime::now() };
    Media::MediaTimeWriter writer;
};

Clock advancing_clock_at(AK::Duration time)
{
    return Clock { time, Media::MediaTimeProgression::Advancing };
}

Clock stopped_clock_at(AK::Duration time)
{
    return Clock { time, Media::MediaTimeProgression::Stopped };
}

NonnullRefPtr<Media::LiveDemuxer> create_audio_demuxer(Clock const& clock)
{
    auto demuxer = Media::LiveDemuxer::create_for_audio(1, Audio::SampleSpecification(SAMPLE_RATE, Audio::ChannelMap::stereo()));
    demuxer->set_time_reader(clock.reader());
    return demuxer;
}

NonnullRefPtr<Media::LiveDemuxer> create_video_demuxer(Clock const& clock)
{
    auto demuxer = Media::LiveDemuxer::create_for_video(1);
    demuxer->set_time_reader(clock.reader());
    return demuxer;
}

void push_audio(Media::LiveDemuxer& demuxer, size_t frame_count, float value, MonotonicTime captured_at)
{
    Vector<float> samples;
    samples.resize(frame_count * 2);
    samples.fill(value);
    demuxer.push_audio({ samples.data(), samples.size() * sizeof(float) }, captured_at);
}

float first_sample_of(Media::CodedFrame const& frame)
{
    float sample = 0;
    VERIFY(frame.data().size() >= sizeof(float));
    __builtin_memcpy(&sample, frame.data().data(), sizeof(float));
    return sample;
}

void push_video_frame(Media::LiveDemuxer& demuxer, bool is_keyframe, MonotonicTime captured_at)
{
    Array<u8, 4> data { 1, 2, 3, 4 };
    demuxer.push_video_frame(Media::CodecID::VP8, is_keyframe ? Media::FrameFlags::Keyframe : Media::FrameFlags::None, captured_at, MUST(FixedArray<u8>::create(data.span())));
}

}

TEST_CASE(audio_plays_the_delay_after_it_was_captured)
{
    Core::EventLoop loop;
    auto clock = advancing_clock_at(AK::Duration::from_seconds(1));
    auto demuxer = create_audio_demuxer(clock);
    auto const& track = demuxer->track();

    push_audio(*demuxer, SAMPLE_RATE / 100, 0.5f, clock.anchor + milliseconds(20));

    auto block = TRY_OR_FAIL(demuxer->get_next_sample_for_track(track));
    EXPECT_EQ(block.codec_id(), Media::CodecID::F32LE);
    EXPECT_EQ(block.presentation_timestamp(), AK::Duration::from_seconds(1) + milliseconds(20) + DELAY);
    EXPECT_EQ(block.duration(), milliseconds(10));
    EXPECT_EQ(first_sample_of(block), 0.5f);
    // The first block starts a decode sequence.
    EXPECT(block.new_codec_configuration().has_value());
}

TEST_CASE(a_seek_places_media_from_where_the_clock_is_after_it)
{
    Core::EventLoop loop;
    auto clock = advancing_clock_at(AK::Duration::from_seconds(1));
    auto demuxer = create_audio_demuxer(clock);
    auto const& track = demuxer->track();

    push_audio(*demuxer, SAMPLE_RATE / 100, 0.5f, clock.anchor);
    EXPECT_EQ(TRY_OR_FAIL(demuxer->get_next_sample_for_track(track)).presentation_timestamp(), AK::Duration::from_seconds(1) + DELAY);

    // Resuming after a pause carries on from where the clock stopped, which media captured since is placed after.
    auto resumed_at = MonotonicTime::now();
    clock.writer.publish_monotonic_anchor(resumed_at, AK::Duration::from_seconds(3), 1.0f, Media::MediaTimeProgression::Advancing);
    TRY_OR_FAIL(demuxer->seek_to_most_recent_keyframe(track, AK::Duration::from_seconds(3), Media::DemuxerSeekOptions::None));
    push_audio(*demuxer, SAMPLE_RATE / 100, 0.5f, resumed_at);
    EXPECT_EQ(TRY_OR_FAIL(demuxer->get_next_sample_for_track(track)).presentation_timestamp(), AK::Duration::from_seconds(3) + DELAY);
}

TEST_CASE(audio_that_nearly_follows_on_from_the_audio_before_it_plays_right_after_it)
{
    Core::EventLoop loop;
    auto clock = advancing_clock_at(AK::Duration::from_seconds(1));
    auto demuxer = create_audio_demuxer(clock);
    auto const& track = demuxer->track();

    push_audio(*demuxer, SAMPLE_RATE / 100, 1.0f, clock.anchor);
    // Captured 2 ms after the first block ended, which is jitter.
    push_audio(*demuxer, SAMPLE_RATE / 100, 2.0f, clock.anchor + milliseconds(12));
    // Captured 50 ms after the second block ended, which is a gap.
    push_audio(*demuxer, SAMPLE_RATE / 100, 3.0f, clock.anchor + milliseconds(70));

    auto start = AK::Duration::from_seconds(1) + DELAY;
    EXPECT_EQ(TRY_OR_FAIL(demuxer->get_next_sample_for_track(track)).presentation_timestamp(), start);
    EXPECT_EQ(TRY_OR_FAIL(demuxer->get_next_sample_for_track(track)).presentation_timestamp(), start + milliseconds(10));
    EXPECT_EQ(TRY_OR_FAIL(demuxer->get_next_sample_for_track(track)).presentation_timestamp(), start + milliseconds(70));
}

TEST_CASE(audio_from_before_the_live_position_is_let_go_of)
{
    Core::EventLoop loop;
    auto clock = advancing_clock_at(AK::Duration::from_seconds(1));
    auto demuxer = create_audio_demuxer(clock);
    auto const& track = demuxer->track();

    auto now = MonotonicTime::now();
    push_audio(*demuxer, SAMPLE_RATE / 100, 1.0f, now - AK::Duration::from_seconds(2));
    push_audio(*demuxer, SAMPLE_RATE / 100, 2.0f, now - AK::Duration::from_seconds(1));
    push_audio(*demuxer, SAMPLE_RATE / 100, 3.0f, now);

    // The block that covers the live position is kept, along with what came after it.
    EXPECT_EQ(first_sample_of(TRY_OR_FAIL(demuxer->get_next_sample_for_track(track))), 2.0f);
    EXPECT_EQ(first_sample_of(TRY_OR_FAIL(demuxer->get_next_sample_for_track(track))), 3.0f);
}

TEST_CASE(media_from_far_past_the_live_position_is_not_held)
{
    Core::EventLoop loop;
    auto clock = advancing_clock_at(AK::Duration::from_seconds(1));
    auto audio_demuxer = create_audio_demuxer(clock);
    auto now = MonotonicTime::now();
    push_audio(*audio_demuxer, SAMPLE_RATE / 100, 1.0f, now + AK::Duration::from_seconds(60));
    push_audio(*audio_demuxer, SAMPLE_RATE / 100, 2.0f, now + AK::Duration::max());
    push_audio(*audio_demuxer, SAMPLE_RATE / 100, 3.0f, now);
    audio_demuxer->end();
    EXPECT_EQ(first_sample_of(TRY_OR_FAIL(audio_demuxer->get_next_sample_for_track(audio_demuxer->track()))), 3.0f);
    EXPECT(audio_demuxer->get_next_sample_for_track(audio_demuxer->track()).is_error());

    // The video after a frame that isn't held can't be decoded without a new keyframe.
    auto video_demuxer = create_video_demuxer(clock);
    size_t keyframe_requests = 0;
    video_demuxer->on_keyframe_needed = [&] { keyframe_requests++; };
    push_video_frame(*video_demuxer, true, now);
    push_video_frame(*video_demuxer, false, now + AK::Duration::from_seconds(60));
    loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    EXPECT_EQ(keyframe_requests, 1u);
    push_video_frame(*video_demuxer, false, now + milliseconds(33));
    video_demuxer->end();
    EXPECT(TRY_OR_FAIL(video_demuxer->get_next_sample_for_track(video_demuxer->track())).is_keyframe());
    EXPECT(video_demuxer->get_next_sample_for_track(video_demuxer->track()).is_error());
}

TEST_CASE(a_read_with_nothing_to_read_is_blocked_until_media_arrives)
{
    Core::EventLoop loop;
    auto clock = advancing_clock_at(AK::Duration::from_seconds(1));
    auto demuxer = create_audio_demuxer(clock);
    auto const& track = demuxer->track();
    IGNORE_USE_IN_ESCAPING_LAMBDA Atomic<bool> read_is_blocked { false };
    demuxer->set_read_blocked_change_handler_for_track(track, [&](Media::ReadBlocked blocked) {
        read_is_blocked = blocked == Media::ReadBlocked::Yes;
    });

    IGNORE_USE_IN_ESCAPING_LAMBDA Atomic<bool> read_returned { false };
    auto reader = Threading::Thread::construct("Reader"sv, [demuxer, &read_returned]() -> intptr_t {
        (void)demuxer->get_next_sample_for_track(demuxer->track());
        read_returned = true;
        return 0;
    });
    reader->start();
    while (!read_is_blocked.load())
        (void)Core::System::sleep_ms(1);
    EXPECT(!read_returned.load());

    push_audio(*demuxer, SAMPLE_RATE / 100, 0.5f, clock.anchor);
    (void)reader->join();
    EXPECT(read_returned.load());
    EXPECT(!read_is_blocked.load());
}

TEST_CASE(an_ended_audio_track_plays_out_what_it_has)
{
    Core::EventLoop loop;
    auto clock = stopped_clock_at(AK::Duration::zero());
    auto demuxer = create_audio_demuxer(clock);
    auto const& track = demuxer->track();

    push_audio(*demuxer, SAMPLE_RATE / 100, 0.5f, MonotonicTime::now());
    demuxer->end();
    EXPECT(demuxer->scan_state().reached_end_of_stream);

    auto block = TRY_OR_FAIL(demuxer->get_next_sample_for_track(track));
    EXPECT_EQ(first_sample_of(block), 0.5f);
    auto end = demuxer->get_next_sample_for_track(track);
    EXPECT(end.is_error());
    EXPECT_EQ(end.error().category(), Media::DecoderErrorCategory::EndOfStream);
}

TEST_CASE(video_starts_from_a_keyframe)
{
    Core::EventLoop loop;
    auto clock = advancing_clock_at(AK::Duration::from_seconds(1));
    auto demuxer = create_video_demuxer(clock);
    auto const& track = demuxer->track();
    size_t keyframe_requests = 0;
    demuxer->on_keyframe_needed = [&] { keyframe_requests++; };

    push_video_frame(*demuxer, false, clock.anchor);
    loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    EXPECT_EQ(keyframe_requests, 1u);

    push_video_frame(*demuxer, true, clock.anchor + milliseconds(33));
    push_video_frame(*demuxer, false, clock.anchor + milliseconds(66));
    demuxer->end();

    auto keyframe = TRY_OR_FAIL(demuxer->get_next_sample_for_track(track));
    EXPECT(keyframe.is_keyframe());
    EXPECT_EQ(keyframe.codec_id(), Media::CodecID::VP8);
    EXPECT_EQ(keyframe.presentation_timestamp(), AK::Duration::from_seconds(1) + milliseconds(33) + DELAY);

    auto delta_frame = TRY_OR_FAIL(demuxer->get_next_sample_for_track(track));
    EXPECT(!delta_frame.is_keyframe());
    EXPECT_EQ(delta_frame.presentation_timestamp(), AK::Duration::from_seconds(1) + milliseconds(66) + DELAY);
    EXPECT_EQ(delta_frame.duration(), milliseconds(33));

    auto end = demuxer->get_next_sample_for_track(track);
    EXPECT(end.is_error());
    EXPECT_EQ(end.error().category(), Media::DecoderErrorCategory::EndOfStream);
}

TEST_CASE(video_timestamps_always_increase)
{
    Core::EventLoop loop;
    auto clock = advancing_clock_at(AK::Duration::from_seconds(1));
    auto demuxer = create_video_demuxer(clock);
    auto const& track = demuxer->track();

    push_video_frame(*demuxer, true, clock.anchor + milliseconds(33));
    // Frames are decoded in the order they arrive, which their timestamps have to follow.
    push_video_frame(*demuxer, false, clock.anchor);

    auto first = TRY_OR_FAIL(demuxer->get_next_sample_for_track(track)).presentation_timestamp();
    EXPECT_EQ(TRY_OR_FAIL(demuxer->get_next_sample_for_track(track)).presentation_timestamp(), first + AK::Duration::from_microseconds(1));
}

TEST_CASE(video_is_held_from_the_keyframe_before_the_live_position)
{
    Core::EventLoop loop;
    auto clock = advancing_clock_at(AK::Duration::from_seconds(1));
    auto demuxer = create_video_demuxer(clock);
    auto const& track = demuxer->track();

    auto now = MonotonicTime::now();
    push_video_frame(*demuxer, true, now - AK::Duration::from_seconds(2));
    push_video_frame(*demuxer, false, now - milliseconds(1900));
    push_video_frame(*demuxer, true, now - AK::Duration::from_seconds(1));
    push_video_frame(*demuxer, false, now - milliseconds(900));
    push_video_frame(*demuxer, false, now);

    // The frames from the last keyframe before the live position on are what the live frame needs to be decoded.
    auto first = TRY_OR_FAIL(demuxer->get_next_sample_for_track(track));
    EXPECT(first.is_keyframe());
    auto keyframe_timestamp = AK::Duration::from_seconds(1) + (now - AK::Duration::from_seconds(1) - clock.anchor) + DELAY;
    EXPECT(first.presentation_timestamp() > keyframe_timestamp - milliseconds(1));
    EXPECT(first.presentation_timestamp() < keyframe_timestamp + milliseconds(1));
    auto second = TRY_OR_FAIL(demuxer->get_next_sample_for_track(track));
    EXPECT(!second.is_keyframe());
    EXPECT_EQ(second.presentation_timestamp() - first.presentation_timestamp(), milliseconds(100));
}

TEST_CASE(video_that_is_not_read_needs_a_new_keyframe)
{
    Core::EventLoop loop;
    auto clock = stopped_clock_at(AK::Duration::zero());
    auto demuxer = create_video_demuxer(clock);
    auto const& track = demuxer->track();
    size_t keyframe_requests = 0;
    demuxer->on_keyframe_needed = [&] { keyframe_requests++; };

    // The frames are all needed to decode the live frame, as they follow on from the only keyframe.
    auto first_captured_at = clock.anchor - AK::Duration::from_seconds(5);
    push_video_frame(*demuxer, true, first_captured_at);
    for (size_t i = 1; i <= Media::LiveDemuxer::MAXIMUM_QUEUED_VIDEO_FRAMES; i++)
        push_video_frame(*demuxer, false, first_captured_at + milliseconds(static_cast<i64>(i) * 33));
    loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    EXPECT_EQ(keyframe_requests, 1u);

    push_video_frame(*demuxer, true, MonotonicTime::now());
    auto frame = TRY_OR_FAIL(demuxer->get_next_sample_for_track(track));
    EXPECT(frame.is_keyframe());
    EXPECT(frame.presentation_timestamp() > AK::Duration::zero());
}

TEST_CASE(a_reader_that_starts_over_gets_a_keyframe)
{
    Core::EventLoop loop;
    auto clock = stopped_clock_at(AK::Duration::zero());
    auto demuxer = create_video_demuxer(clock);
    auto const& track = demuxer->track();
    size_t keyframe_requests = 0;
    demuxer->on_keyframe_needed = [&] { keyframe_requests++; };

    push_video_frame(*demuxer, true, clock.anchor);
    push_video_frame(*demuxer, false, clock.anchor + milliseconds(33));
    EXPECT(TRY_OR_FAIL(demuxer->get_next_sample_for_track(track)).is_keyframe());

    // The reader's decoder was reset, and what is left depends on the keyframe it no longer has.
    auto result = TRY_OR_FAIL(demuxer->seek_to_most_recent_keyframe(track, AK::Duration::zero(), Media::DemuxerSeekOptions::Force));
    EXPECT_EQ(result, Media::DemuxerSeekResult::MovedPosition);
    loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    EXPECT_EQ(keyframe_requests, 1u);

    push_video_frame(*demuxer, false, clock.anchor + milliseconds(66));
    push_video_frame(*demuxer, true, clock.anchor + milliseconds(99));
    EXPECT(TRY_OR_FAIL(demuxer->get_next_sample_for_track(track)).is_keyframe());
}

TEST_CASE(a_reader_that_starts_over_starts_from_the_keyframe_before_the_live_position)
{
    Core::EventLoop loop;
    auto clock = advancing_clock_at(AK::Duration::from_seconds(1));
    auto demuxer = create_video_demuxer(clock);
    auto const& track = demuxer->track();

    auto now = MonotonicTime::now();
    push_video_frame(*demuxer, true, now - DELAY - milliseconds(200));
    push_video_frame(*demuxer, false, now - DELAY - milliseconds(100));
    push_video_frame(*demuxer, false, now);
    push_video_frame(*demuxer, true, now + milliseconds(100));
    demuxer->end();

    // The frames up to the keyframe after the live position are still to be shown.
    TRY_OR_FAIL(demuxer->seek_to_most_recent_keyframe(track, AK::Duration::zero(), Media::DemuxerSeekOptions::Force));
    EXPECT(TRY_OR_FAIL(demuxer->get_next_sample_for_track(track)).is_keyframe());
    EXPECT(!TRY_OR_FAIL(demuxer->get_next_sample_for_track(track)).is_keyframe());
    EXPECT(!TRY_OR_FAIL(demuxer->get_next_sample_for_track(track)).is_keyframe());
    EXPECT(TRY_OR_FAIL(demuxer->get_next_sample_for_track(track)).is_keyframe());
}
