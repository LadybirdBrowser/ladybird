/*
 * Copyright (c) 2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/EventLoop.h>
#include <LibMedia/DecoderRegistrations.h>
#include <LibMedia/DemuxerRegistry.h>
#include <LibMedia/MediaClock.h>
#include <LibMedia/MonotonicMediaClock.h>
#include <LibMedia/PipelineStatus.h>
#include <LibMedia/Processors/AudioMixer.h>
#include <LibMedia/Processors/AudioTimeStretchProcessor.h>
#include <LibMedia/Producers/DecodedAudioProducer.h>
#include <LibMedia/Producers/DecodedVideoProducer.h>
#include <LibMedia/Sinks/DisplayingVideoSink.h>
#include <LibMediaCodecs/VideoFrame.h>
#include <LibTest/TestCase.h>

#include "TestMediaCommon.h"

TEST_SETUP
{
    Media::install_video_decoders({ Media::hardware_video_decoders(), Media::ffmpeg_video_decoders() });
    Media::install_audio_decoders({ Media::audio_decoders() });
}

TEST_CASE(audio_mixer_seek_during_playback_rewakes_consumer)
{
    auto& loop = never_destroyed_event_loop();

    auto stream = load_test_file("WAV/tone_44100_5_1_underspecified.wav"sv);
    auto demuxer = create_demuxer(stream);
    auto tracks = TRY_OR_FAIL(demuxer->get_tracks_for_type(Media::TrackType::Audio));
    VERIFY(!tracks.is_empty());

    auto producer = TRY_OR_FAIL(Media::DecodedAudioProducer::try_create(loop, demuxer, tracks[0]));

    auto mixer = TRY_OR_FAIL(Media::AudioMixer::try_create());
    TRY_OR_FAIL(mixer->set_output_sample_specification(tracks[0].audio_data().sample_specification));
    TRY_OR_FAIL(mixer->connect_input(producer));

    bool consumer_woken = false;
    mixer->set_wake_handler([&] { consumer_woken = true; });

    mixer->start();

    // Play until the mixer is producing data, mirroring steady playback (its wake-forwarding state is
    // now latched as it would be then).
    EXPECT(pump_until(loop, [&] { return mixer->peek().status == Media::PipelineStatus::HaveData; }));
    mixer->consume();

    // Seek mid-playback. The consumer is now waiting to be woken (it is not polling anymore), so the
    // mixer must forward the producer's post-seek wake downstream or the seek never resolves.
    consumer_woken = false;
    mixer->seek(AK::Duration::zero());

    EXPECT(pump_until(loop, [&] { return consumer_woken; }));
}

template<typename Node>
static bool seek_to_resume_and_pump_until_data(Core::EventLoop& loop, Node& node, AK::Duration timestamp)
{
    node.seek(timestamp);
    return pump_until(loop, [&] {
        auto status = node.peek().status;
        if (status == Media::PipelineStatus::Suspended) {
            node.seek(timestamp);
            return false;
        }
        return status == Media::PipelineStatus::HaveData;
    });
}

// The producer may suspend before the sink takes a frame, and the sink only resumes it on demand.
static bool pump_until_the_sink_displays_a_frame(Core::EventLoop& loop, Media::DisplayingVideoSink& sink, Media::DecodedVideoProducer& producer, Media::MediaClock const& clock)
{
    return pump_until(loop, [&] {
        (void)sink.update(MonotonicTime::now());
        if (sink.current_frame() != nullptr)
            return true;
        if (producer.peek().status == Media::PipelineStatus::Suspended)
            sink.seek(clock.time_reader().current_time());
        return false;
    });
}

TEST_CASE(audio_mixer_forwards_a_suspended_input)
{
    auto& loop = never_destroyed_event_loop();

    auto stream = load_test_file("WAV/tone_44100_stereo.wav"sv);
    auto demuxer = create_demuxer(stream);
    auto tracks = TRY_OR_FAIL(demuxer->get_tracks_for_type(Media::TrackType::Audio));
    VERIFY(!tracks.is_empty());

    auto producer = TRY_OR_FAIL(Media::DecodedAudioProducer::try_create(loop, demuxer, tracks[0], SHORT_AUTO_SUSPEND_TIMEOUT));

    auto mixer = TRY_OR_FAIL(Media::AudioMixer::try_create());
    TRY_OR_FAIL(mixer->set_output_sample_specification(tracks[0].audio_data().sample_specification));
    TRY_OR_FAIL(mixer->connect_input(producer));
    mixer->start();

    // Leave the output unconsumed, so that the suspension arrives while data is buffered.
    EXPECT(seek_to_resume_and_pump_until_data(loop, *mixer, AK::Duration::zero()));

    EXPECT(pump_until(loop, [&] {
        sleep_past_the_idle_timeout();
        return producer->peek().status == Media::PipelineStatus::Suspended;
    }));

    // The mixer drops what it holds and reports the suspension, leaving the resume to its consumer's seek.
    auto output = mixer->peek();
    EXPECT_EQ(output.status, Media::PipelineStatus::Suspended);
    EXPECT(output.block == nullptr);

    EXPECT(seek_to_resume_and_pump_until_data(loop, *mixer, AK::Duration::zero()));
}

TEST_CASE(audio_time_stretch_processor_forwards_a_suspended_input)
{
    auto& loop = never_destroyed_event_loop();

    auto stream = load_test_file("WAV/tone_44100_stereo.wav"sv);
    auto demuxer = create_demuxer(stream);
    auto tracks = TRY_OR_FAIL(demuxer->get_tracks_for_type(Media::TrackType::Audio));
    VERIFY(!tracks.is_empty());

    auto producer = TRY_OR_FAIL(Media::DecodedAudioProducer::try_create(loop, demuxer, tracks[0], SHORT_AUTO_SUSPEND_TIMEOUT));

    auto stretcher = TRY_OR_FAIL(Media::AudioTimeStretchProcessor::try_create());
    TRY_OR_FAIL(stretcher->set_output_sample_specification(tracks[0].audio_data().sample_specification));
    TRY_OR_FAIL(stretcher->connect_input(producer));
    stretcher->start();

    // Leave the output unconsumed, so that the suspension arrives while data is buffered.
    EXPECT(seek_to_resume_and_pump_until_data(loop, *stretcher, AK::Duration::zero()));

    EXPECT(pump_until(loop, [&] {
        sleep_past_the_idle_timeout();
        return producer->peek().status == Media::PipelineStatus::Suspended;
    }));

    // The stretcher drops what it holds and reports the suspension, leaving the resume to its consumer's seek.
    auto output = stretcher->peek();
    EXPECT_EQ(output.status, Media::PipelineStatus::Suspended);
    EXPECT(output.block == nullptr);

    EXPECT(seek_to_resume_and_pump_until_data(loop, *stretcher, AK::Duration::zero()));
}

// The output frame is numbered apart from the media time once it ran at a rate other than 1, so a seek that continues an
// already written output must keep numbering from that output.
TEST_CASE(audio_time_stretch_processor_continues_output_at_the_requested_frame)
{
    auto& loop = never_destroyed_event_loop();

    auto stream = load_test_file("WAV/tone_44100_stereo.wav"sv);
    auto demuxer = create_demuxer(stream);
    auto tracks = TRY_OR_FAIL(demuxer->get_tracks_for_type(Media::TrackType::Audio));
    VERIFY(!tracks.is_empty());
    auto producer = TRY_OR_FAIL(Media::DecodedAudioProducer::try_create(loop, demuxer, tracks[0]));

    auto stretcher = TRY_OR_FAIL(Media::AudioTimeStretchProcessor::try_create());
    TRY_OR_FAIL(stretcher->set_output_sample_specification(tracks[0].audio_data().sample_specification));
    TRY_OR_FAIL(stretcher->connect_input(producer));
    stretcher->set_playback_rate(2.0f);
    stretcher->start();

    auto media_target = AK::Duration::from_seconds(1);
    i64 output_frame = 10'000;
    stretcher->seek_continuing_at_output_frame(media_target, output_frame);

    Optional<Media::AudioBlockTiming> timing_at_output_frame;
    EXPECT(pump_until(loop, [&] {
        auto output = stretcher->peek();
        if (output.status != Media::PipelineStatus::HaveData)
            return false;
        auto timing = output.block->timing();
        stretcher->consume();
        if (timing.end_frame_index() <= output_frame)
            return false;
        timing_at_output_frame = timing;
        return true;
    }));
    VERIFY(timing_at_output_frame.has_value());
    EXPECT(timing_at_output_frame->contains_frame_index(output_frame));
    auto media_time_at_output_frame = timing_at_output_frame->media_time_at_frame_index(output_frame);
    EXPECT(media_time_at_output_frame > media_target - AK::Duration::from_milliseconds(2));
    EXPECT(media_time_at_output_frame < media_target + AK::Duration::from_milliseconds(2));
}

TEST_CASE(displaying_video_sink_reports_a_suspended_input_while_unticked)
{
    auto& loop = never_destroyed_event_loop();

    auto stream = load_test_file("big_buck_bunny_5s.webm"sv);
    auto demuxer = create_demuxer(stream);
    auto tracks = TRY_OR_FAIL(demuxer->get_tracks_for_type(Media::TrackType::Video));
    VERIFY(!tracks.is_empty());

    auto producer = TRY_OR_FAIL(Media::DecodedVideoProducer::try_create(loop, demuxer, tracks[0], SHORT_AUTO_SUSPEND_TIMEOUT));

    auto clock = TRY_OR_FAIL(Media::MonotonicMediaClock::try_create());
    auto sink = TRY_OR_FAIL(Media::DisplayingVideoSink::try_create(clock->time_reader()));
    Optional<Media::PipelineStatus> last_dispatched_status;
    sink->set_state_change_handler([&](Media::PipelineStatus status, Media::PipelineCheckpoint) { last_dispatched_status = status; });
    TRY_OR_FAIL(sink->connect_input(producer));
    sink->set_ticking(true);

    EXPECT(pump_until_the_sink_displays_a_frame(loop, *sink, *producer, *clock));

    // With no further ticks, the suspension wake is the sink's only signal, and it must forward
    // the status to its user.
    EXPECT(pump_until(loop, [&] { return last_dispatched_status == Media::PipelineStatus::Suspended; }));
}

TEST_CASE(displaying_video_sink_demand_seeks_a_suspended_input)
{
    auto& loop = never_destroyed_event_loop();

    auto stream = load_test_file("big_buck_bunny_5s.webm"sv);
    auto demuxer = create_demuxer(stream);
    auto tracks = TRY_OR_FAIL(demuxer->get_tracks_for_type(Media::TrackType::Video));
    VERIFY(!tracks.is_empty());

    auto producer = TRY_OR_FAIL(Media::DecodedVideoProducer::try_create(loop, demuxer, tracks[0], SHORT_AUTO_SUSPEND_TIMEOUT));

    auto clock = TRY_OR_FAIL(Media::MonotonicMediaClock::try_create());
    auto sink = TRY_OR_FAIL(Media::DisplayingVideoSink::try_create(clock->time_reader()));
    TRY_OR_FAIL(sink->connect_input(producer));
    sink->set_ticking(true);

    // Display the first frame, then leave the sink unticked until the producer suspends.
    EXPECT(pump_until_the_sink_displays_a_frame(loop, *sink, *producer, *clock));
    EXPECT(pump_until(loop, [&] {
        sleep_past_the_idle_timeout();
        return producer->peek().status == Media::PipelineStatus::Suspended;
    }));

    // Ticks while the displayed frame still covers the paused clock leave the input suspended.
    (void)sink->update(MonotonicTime::now());
    loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    EXPECT_EQ(producer->peek().status, Media::PipelineStatus::Suspended);

    // Seeking past the cached frames seeks the input, resuming decoding at the new position.
    auto initial_frame = sink->current_frame();
    clock->seek(AK::Duration::from_seconds(1));
    sink->seek(AK::Duration::from_seconds(1));
    EXPECT(pump_until(loop, [&] {
        (void)sink->update(MonotonicTime::now());
        return sink->current_frame() != nullptr && sink->current_frame() != initial_frame;
    }));
    EXPECT(sink->current_frame()->timestamp() > initial_frame->timestamp());
}
