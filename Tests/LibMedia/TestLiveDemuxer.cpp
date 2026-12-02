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
#include <LibMediaCodecs/Codecs/H264.h>
#include <LibMediaCodecs/Codecs/NALUnit.h>
#include <LibMediaCodecs/Codecs/RawYUV.h>
#include <LibTest/TestCase.h>
#include <LibThreading/Thread.h>

#include "TestMediaCommon.h"

namespace {

constexpr u32 SAMPLE_RATE = 48'000;
constexpr auto DELAY = Media::LiveDemuxer::PLAYBACK_DELAY;

AnchoredClock advancing_clock_at(AK::Duration time)
{
    return AnchoredClock { time, Media::MediaTimeProgression::Advancing };
}

AnchoredClock stopped_clock_at(AK::Duration time)
{
    return AnchoredClock { time, Media::MediaTimeProgression::Stopped };
}

NonnullRefPtr<Media::LiveDemuxer> create_audio_demuxer(AnchoredClock const& clock)
{
    auto demuxer = Media::LiveDemuxer::create_for_audio(1, Audio::SampleSpecification(SAMPLE_RATE, Audio::ChannelMap::stereo()));
    demuxer->set_time_reader(clock.reader());
    return demuxer;
}

NonnullRefPtr<Media::LiveDemuxer> create_video_demuxer(AnchoredClock const& clock)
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

// RFC 6386, 9.1: A VP8 keyframe header for the given size.
void push_vp8_keyframe_of_size(Media::LiveDemuxer& demuxer, u16 width, u16 height, MonotonicTime captured_at)
{
    Array<u8, 10> keyframe { 0x10, 0x02, 0x00, 0x9d, 0x01, 0x2a, static_cast<u8>(width), static_cast<u8>(width >> 8), static_cast<u8>(height), static_cast<u8>(height >> 8) };
    demuxer.push_video_frame(Media::CodecID::VP8, Media::FrameFlags::Keyframe, captured_at, MUST(FixedArray<u8>::create(keyframe.span())));
}

void push_video_frame(Media::LiveDemuxer& demuxer, bool is_keyframe, MonotonicTime captured_at)
{
    if (is_keyframe) {
        push_vp8_keyframe_of_size(demuxer, 320, 240, captured_at);
        return;
    }
    // RFC 6386, 9.1: An interframe's tag has its lowest bit set.
    Array<u8, 3> interframe { 0x11, 0x02, 0x00 };
    demuxer.push_video_frame(Media::CodecID::VP8, Media::FrameFlags::None, captured_at, MUST(FixedArray<u8>::create(interframe.span())));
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

// An Annex B access unit as WebRTC delivers it: an access unit delimiter, the parameter sets of a 854x480 stream, and
// for a keyframe, the start of an IDR slice, or else the start of another slice.
static FixedArray<u8> h264_access_unit(bool is_keyframe)
{
    Vector<u8> data { 0, 0, 0, 1, 0x09, 0xf0 };
    if (is_keyframe) {
        data.extend({ 0, 0, 0, 1, 0x67, 0x42, 0xc0, 0x1f, 0xd9, 0x00, 0xd8, 0x3d, 0xe6, 0xff, 0xf0, 0x35, 0x50, 0x35, 0x61, 0x00, 0x00, 0x03, 0x00, 0x01, 0x00, 0x00, 0x03, 0x00, 0x3c, 0x0f, 0x18, 0x32, 0x48 });
        data.extend({ 0, 0, 1, 0x68, 0xcb, 0x8c, 0xb2 });
        data.extend({ 0, 0, 1, 0x65, 0x88, 0x84, 0x0e });
    } else {
        data.extend({ 0, 0, 1, 0x41, 0x9a, 0x02, 0x04 });
    }
    return MUST(FixedArray<u8>::create(data.span()));
}

static Vector<ReadonlyBytes> length_prefixed_nal_units(Media::CodedFrame const& frame)
{
    Vector<ReadonlyBytes> nal_units;
    Media::Codecs::NALUnitIterator iterator { frame.data(), 4 };
    for (auto nal_unit = iterator.next(); nal_unit.has_value(); nal_unit = iterator.next())
        nal_units.append(nal_unit.value());
    VERIFY(!iterator.has_error());
    return nal_units;
}

TEST_CASE(h264_is_handed_out_length_prefixed_with_a_configuration_record)
{
    Core::EventLoop loop;
    auto clock = advancing_clock_at(AK::Duration::from_seconds(1));
    auto demuxer = create_video_demuxer(clock);
    auto const& track = demuxer->track();
    demuxer->push_video_frame(Media::CodecID::H264, Media::FrameFlags::Keyframe, clock.anchor, h264_access_unit(true));
    demuxer->push_video_frame(Media::CodecID::H264, Media::FrameFlags::None, clock.anchor + milliseconds(33), h264_access_unit(false));
    demuxer->push_video_frame(Media::CodecID::H264, Media::FrameFlags::Keyframe, clock.anchor + milliseconds(66), h264_access_unit(true));

    auto tracks = TRY_OR_FAIL(demuxer->get_tracks_for_type(Media::TrackType::Video));
    EXPECT_EQ(tracks[0].video_data().pixel_width, 854u);
    EXPECT_EQ(tracks[0].video_data().pixel_height, 480u);

    auto keyframe = TRY_OR_FAIL(demuxer->get_next_sample_for_track(track));
    auto configuration = keyframe.new_codec_configuration();
    EXPECT(configuration.has_value());
    auto sets = Media::Codecs::H264::parse_parameter_sets_from_configuration_record(configuration.value());
    EXPECT(sets.has_value());
    EXPECT_EQ(sets.value().nal_unit_length_size, 4);
    EXPECT_EQ(sets.value().sequence.size(), 1u);
    EXPECT_EQ(sets.value().picture.size(), 1u);
    auto nal_units = length_prefixed_nal_units(keyframe);
    EXPECT_EQ(nal_units.size(), 4u);
    EXPECT_EQ(nal_units[1][0] & 0x1f, 7);
    EXPECT(nal_units[1] == sets.value().sequence[0]);
    EXPECT_EQ(nal_units[3][0] & 0x1f, 5);

    // The same parameter sets don't configure the decoder again.
    auto delta_frame = TRY_OR_FAIL(demuxer->get_next_sample_for_track(track));
    EXPECT(!delta_frame.new_codec_configuration().has_value());
    EXPECT_EQ(length_prefixed_nal_units(delta_frame).size(), 2u);
    EXPECT(!TRY_OR_FAIL(demuxer->get_next_sample_for_track(track)).new_codec_configuration().has_value());
}

TEST_CASE(an_h264_keyframe_needs_its_parameter_sets_to_start_from)
{
    Core::EventLoop loop;
    auto clock = advancing_clock_at(AK::Duration::from_seconds(1));
    auto demuxer = create_video_demuxer(clock);
    auto const& track = demuxer->track();
    size_t keyframe_requests = 0;
    demuxer->on_keyframe_needed = [&] { keyframe_requests++; };

    Array<u8, 8> idr_slice_alone { 0, 0, 0, 1, 0x65, 0x88, 0x84, 0x0e };
    demuxer->push_video_frame(Media::CodecID::H264, Media::FrameFlags::Keyframe, clock.anchor, MUST(FixedArray<u8>::create(idr_slice_alone.span())));
    loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    EXPECT_EQ(keyframe_requests, 1u);

    demuxer->push_video_frame(Media::CodecID::H264, Media::FrameFlags::Keyframe, clock.anchor + milliseconds(33), h264_access_unit(true));
    demuxer->end();
    auto keyframe = TRY_OR_FAIL(demuxer->get_next_sample_for_track(track));
    EXPECT_EQ(keyframe.presentation_timestamp(), AK::Duration::from_seconds(1) + milliseconds(33) + DELAY);
    EXPECT(keyframe.new_codec_configuration().has_value());
}

TEST_CASE(a_video_track_is_reported_with_the_size_of_its_first_keyframe)
{
    Core::EventLoop loop;
    auto clock = advancing_clock_at(AK::Duration::from_seconds(1));
    auto demuxer = create_video_demuxer(clock);

    IGNORE_USE_IN_ESCAPING_LAMBDA Atomic<bool> tracks_returned { false };
    IGNORE_USE_IN_ESCAPING_LAMBDA Vector<Media::Track> tracks;
    auto reader = Threading::Thread::construct("Reader"sv, [demuxer, &tracks, &tracks_returned]() -> intptr_t {
        tracks = MUST(demuxer->get_tracks_for_type(Media::TrackType::Video));
        tracks_returned = true;
        return 0;
    });
    reader->start();
    (void)Core::System::sleep_ms(20);
    EXPECT(!tracks_returned.load());

    // RFC 6386, 9.1: A VP8 keyframe of 640x360.
    Array<u8, 10> keyframe { 0x10, 0x02, 0x00, 0x9d, 0x01, 0x2a, 0x80, 0x02, 0x68, 0x01 };
    demuxer->push_video_frame(Media::CodecID::VP8, Media::FrameFlags::Keyframe, clock.anchor, MUST(FixedArray<u8>::create(keyframe.span())));
    (void)reader->join();
    EXPECT(tracks_returned.load());
    EXPECT_EQ(tracks.size(), 1u);
    EXPECT_EQ(tracks[0].video_data().pixel_width, 640u);
    EXPECT_EQ(tracks[0].video_data().pixel_height, 360u);
}

// A track that ended before it gave anything to play is still reported, so that it plays out its nothing.
TEST_CASE(a_video_track_that_ends_without_a_keyframe_is_reported_without_a_size)
{
    Core::EventLoop loop;
    auto clock = advancing_clock_at(AK::Duration::from_seconds(1));
    auto demuxer = create_video_demuxer(clock);
    push_video_frame(*demuxer, false, clock.anchor);
    demuxer->end();
    auto tracks = TRY_OR_FAIL(demuxer->get_tracks_for_type(Media::TrackType::Video));
    EXPECT_EQ(tracks.size(), 1u);
    EXPECT_EQ(tracks[0].video_data().pixel_width, 0u);
    auto end = demuxer->get_next_sample_for_track(demuxer->track());
    EXPECT(end.is_error());
    EXPECT_EQ(end.error().category(), Media::DecoderErrorCategory::EndOfStream);
}

static Optional<Gfx::IntSize> raw_frame_size(Media::CodedFrame const& frame)
{
    if (frame.codec_id() != Media::CodecID::RawYUV || !frame.new_codec_configuration().has_value())
        return {};
    auto format = Media::Codecs::RawYUVFormat::from_configuration(frame.new_codec_configuration().value());
    if (format.is_error())
        return {};
    return format.value().size;
}

TEST_CASE(a_disabled_video_track_shows_a_black_frame_at_the_size_of_its_keyframes)
{
    Core::EventLoop loop;
    auto clock = advancing_clock_at(AK::Duration::from_seconds(1));
    auto demuxer = create_video_demuxer(clock);
    auto const& track = demuxer->track();
    auto keyframe_requests = 0;
    demuxer->on_keyframe_needed = [&] { keyframe_requests++; };

    push_vp8_keyframe_of_size(*demuxer, 640, 360, clock.anchor);
    EXPECT_EQ(TRY_OR_FAIL(demuxer->get_next_sample_for_track(track)).codec_id(), Media::CodecID::VP8);

    demuxer->set_enabled(false);
    auto black = TRY_OR_FAIL(demuxer->get_next_sample_for_track(track));
    EXPECT(black.is_keyframe());
    EXPECT_EQ(raw_frame_size(black), Gfx::IntSize(640, 360));

    // What the track gives meanwhile isn't shown, but a keyframe of a new size changes the black frame's.
    push_video_frame(*demuxer, false, clock.anchor + milliseconds(10));
    push_vp8_keyframe_of_size(*demuxer, 640, 360, clock.anchor + milliseconds(20));
    push_vp8_keyframe_of_size(*demuxer, 1280, 720, clock.anchor + milliseconds(30));
    auto resized_black = TRY_OR_FAIL(demuxer->get_next_sample_for_track(track));
    EXPECT_EQ(raw_frame_size(resized_black), Gfx::IntSize(1280, 720));

    // Once enabled, the track goes on from its next keyframe, which is asked for.
    demuxer->set_enabled(true);
    loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    EXPECT_EQ(keyframe_requests, 1);
    push_video_frame(*demuxer, false, clock.anchor + milliseconds(40));
    push_vp8_keyframe_of_size(*demuxer, 1280, 720, clock.anchor + milliseconds(50));
    demuxer->end();
    auto keyframe = TRY_OR_FAIL(demuxer->get_next_sample_for_track(track));
    EXPECT_EQ(keyframe.codec_id(), Media::CodecID::VP8);
    EXPECT(keyframe.new_codec_configuration().has_value());
    EXPECT(keyframe.is_keyframe());
}

// A track whose source gives no frames while it is disabled says the size of its pictures instead.
TEST_CASE(a_video_track_disabled_from_the_start_is_reported_at_its_picture_size)
{
    Core::EventLoop loop;
    auto clock = advancing_clock_at(AK::Duration::from_seconds(1));
    auto demuxer = create_video_demuxer(clock);
    demuxer->set_enabled(false, Gfx::IntSize { 64, 36 });
    auto tracks = TRY_OR_FAIL(demuxer->get_tracks_for_type(Media::TrackType::Video));
    EXPECT_EQ(tracks.size(), 1u);
    EXPECT_EQ(tracks[0].video_data().pixel_width, 64u);
    EXPECT_EQ(raw_frame_size(TRY_OR_FAIL(demuxer->get_next_sample_for_track(demuxer->track()))), Gfx::IntSize(64, 36));

    demuxer->set_enabled(false, Gfx::IntSize { 128, 72 });
    EXPECT_EQ(raw_frame_size(TRY_OR_FAIL(demuxer->get_next_sample_for_track(demuxer->track()))), Gfx::IntSize(128, 72));
}

// A black frame lasts until a frame replaces it, so that a reader seeking past where it was placed, or a display that
// has fallen behind it, still shows it. The track's end doesn't wait for it.
TEST_CASE(a_black_frame_lasts_until_another_frame_replaces_it)
{
    Core::EventLoop loop;
    auto clock = stopped_clock_at(AK::Duration::from_seconds(1));
    auto demuxer = create_video_demuxer(clock);
    demuxer->set_enabled(false, Gfx::IntSize { 64, 36 });
    auto black = TRY_OR_FAIL(demuxer->get_next_sample_for_track(demuxer->track()));
    EXPECT(black.presentation_timestamp() + black.duration() > AK::Duration::from_seconds(60));

    demuxer->end();
    auto const& given_media = demuxer->scan_state().track_buffered_ranges[0].time_ranges;
    EXPECT(given_media.highest_end_time() < AK::Duration::from_seconds(2));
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

TEST_CASE(frames_that_arrive_while_a_keyframe_is_awaited_ask_for_it_now_and_then)
{
    Core::EventLoop loop;
    auto clock = advancing_clock_at(AK::Duration::from_seconds(1));
    auto demuxer = create_video_demuxer(clock);
    size_t keyframe_requests = 0;
    demuxer->on_keyframe_needed = [&] { keyframe_requests++; };

    for (i64 i = 0; i < 5; i++) {
        push_video_frame(*demuxer, false, MonotonicTime::now());
        loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    }
    EXPECT_EQ(keyframe_requests, 1u);
}

// A keyframe answers the requests made before it, so one that is needed afterwards is asked for at once.
TEST_CASE(a_keyframe_needed_after_one_has_arrived_is_asked_for_at_once)
{
    Core::EventLoop loop;
    auto clock = advancing_clock_at(AK::Duration::from_seconds(1));
    auto demuxer = create_video_demuxer(clock);
    size_t keyframe_requests = 0;
    demuxer->on_keyframe_needed = [&] { keyframe_requests++; };

    push_video_frame(*demuxer, false, MonotonicTime::now());
    loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    EXPECT_EQ(keyframe_requests, 1u);
    push_video_frame(*demuxer, true, MonotonicTime::now());

    // A frame captured too far past the live position is dropped, and the frames after it need a new keyframe.
    push_video_frame(*demuxer, false, MonotonicTime::now() + AK::Duration::from_seconds(10));
    loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    EXPECT_EQ(keyframe_requests, 2u);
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

TEST_CASE(a_disabled_video_track_gives_its_black_frame_again_to_a_reader_that_starts_over)
{
    Core::EventLoop loop;
    auto clock = advancing_clock_at(AK::Duration::from_seconds(1));
    auto demuxer = create_video_demuxer(clock);
    auto const& track = demuxer->track();
    demuxer->set_enabled(false, Gfx::IntSize { 64, 36 });
    EXPECT_EQ(raw_frame_size(TRY_OR_FAIL(demuxer->get_next_sample_for_track(track))), Gfx::IntSize(64, 36));
    demuxer->end();

    TRY_OR_FAIL(demuxer->seek_to_most_recent_keyframe(track, AK::Duration::zero(), Media::DemuxerSeekOptions::Force));
    EXPECT_EQ(raw_frame_size(TRY_OR_FAIL(demuxer->get_next_sample_for_track(track))), Gfx::IntSize(64, 36));
}
