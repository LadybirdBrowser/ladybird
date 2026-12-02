/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Math.h>
#include <AK/Vector.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibCore/Timer.h>
#include <LibIPC/Transport.h>
#include <LibMedia/DecoderRegistrations.h>
#include <LibMedia/DemuxerRegistry.h>
#include <LibMedia/IncrementallyPopulatedStream.h>
#include <LibMedia/LiveDemuxer.h>
#include <LibMedia/PlaybackManager.h>
#include <LibMedia/Sinks/AudioOutputFactory.h>
#include <LibMedia/Sinks/DisplayingVideoSink.h>
#include <LibMedia/VideoPresentation/VideoPresentationClientConnection.h>
#include <LibMedia/VideoPresentation/VideoPresentationServerConnection.h>
#include <LibTest/TestCase.h>

#include "TestMediaCommon.h"

namespace {

TEST_SETUP
{
    Media::install_audio_decoders({ Media::audio_decoders() });
}

ByteBuffer read_fixture(StringView path)
{
    auto file = MUST(Core::File::open(path, Core::File::OpenMode::Read));
    return MUST(file->read_until_eof());
}

bool spin_until(Core::EventLoop& loop, Function<bool()> condition, AK::Duration timeout)
{
    auto deadline_expired = false;
    auto deadline_timer = Core::Timer::create_single_shot(timeout, [&] { deadline_expired = true; });
    deadline_timer->start();
    loop.spin_until([&] { return condition() || deadline_expired; });
    return !deadline_expired;
}

// Playing out at the download head pauses the output, whose discard reseeks the input and thereby aborts the blocked
// read. That must not pass for the data arriving, or playback resumes into the same block and loops.
TEST_CASE(buffering_at_the_download_head_holds_until_data_arrives)
{
    auto& loop = never_destroyed_event_loop();
    auto file_data = read_fixture("bbb_without_stream_info.mp3"sv);

    // At 128 kb/s, about the first second of audio arrives, then nothing more.
    constexpr size_t served_size = 16'000;
    auto stream = Media::IncrementallyPopulatedStream::create_empty();
    stream->set_expected_size(file_data.size());
    stream->add_chunk_at(0, file_data.bytes().trim(served_size));
    stream->set_data_request_callback([](Optional<u64>) { });

    auto manager = Media::PlaybackManager::create(Media::AudioOutputFactory::create_null());
    Vector<Media::PlaybackState> states;
    manager->on_playback_state_change = [&] { states.append(manager->state()); };

    bool source_added = false;
    manager->add_media_source(stream)->when_resolved([&](auto&) { source_added = true; });
    EXPECT(spin_until(loop, [&] { return source_added; }, AK::Duration::from_seconds(2)));
    if (manager->audio_tracks().is_empty()) {
        FAIL("Expected an audio track");
        return;
    }
    manager->enable_an_audio_track(manager->audio_tracks()[0], Media::PlaybackManager::ResumeEndedPlayback::No);
    manager->start();
    manager->play();

    EXPECT(spin_until(loop, [&] { return states.contains_slow(Media::PlaybackState::Playing); }, AK::Duration::from_seconds(2)));
    EXPECT(spin_until(loop, [&] { return manager->state() == Media::PlaybackState::Buffering; }, AK::Duration::from_seconds(3)));

    auto transitions_when_buffering_began = states.size();
    spin_until(loop, [] { return false; }, AK::Duration::from_milliseconds(300));
    EXPECT_EQ(states.size(), transitions_when_buffering_began);
    EXPECT_EQ(manager->state(), Media::PlaybackState::Buffering);

    stream->add_chunk_at(served_size, file_data.bytes().slice(served_size));
    stream->close();
    EXPECT(spin_until(loop, [&] { return manager->state() == Media::PlaybackState::Playing; }, AK::Duration::from_seconds(2)));

    manager->on_playback_state_change = nullptr;
    stream->set_data_request_callback(nullptr);
}

OwnPtr<Media::PlaybackManager> play_to_end(Core::EventLoop& loop)
{
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(read_fixture("Ogg/sine_opus_1005ms.ogg"sv));
    auto manager = Media::PlaybackManager::create(Media::AudioOutputFactory::create_null());

    bool source_added = false;
    manager->add_media_source(stream)->when_resolved([&](auto&) { source_added = true; });
    if (!spin_until(loop, [&] { return source_added; }, AK::Duration::from_seconds(2)) || manager->audio_tracks().is_empty())
        return {};
    manager->enable_an_audio_track(manager->audio_tracks()[0], Media::PlaybackManager::ResumeEndedPlayback::No);
    manager->start();
    manager->play();
    if (!spin_until(loop, [&] { return manager->state() == Media::PlaybackState::Playing; }, AK::Duration::from_seconds(2)))
        return {};

    manager->seek(manager->duration() - AK::Duration::from_milliseconds(100), Media::SeekMode::Accurate);
    if (!spin_until(loop, [&] { return manager->state() == Media::PlaybackState::Ended; }, AK::Duration::from_seconds(2)))
        return {};
    return manager;
}

// A media element that loops seeks back to the start once playback ends, and expects playback to continue.
TEST_CASE(seek_after_playing_to_the_end_continues_playing)
{
    auto& loop = never_destroyed_event_loop();
    auto manager = play_to_end(loop);
    if (!manager) {
        FAIL("Expected playback to end");
        return;
    }

    manager->seek(AK::Duration::zero(), Media::SeekMode::Accurate);
    EXPECT(spin_until(loop, [&] { return manager->state() != Media::PlaybackState::Seeking; }, AK::Duration::from_seconds(2)));
    EXPECT_EQ(manager->state(), Media::PlaybackState::Playing);
}

TEST_CASE(seek_after_pausing_at_the_end_stays_paused)
{
    auto& loop = never_destroyed_event_loop();
    auto manager = play_to_end(loop);
    if (!manager) {
        FAIL("Expected playback to end");
        return;
    }

    manager->pause();
    manager->seek(AK::Duration::zero(), Media::SeekMode::Accurate);
    EXPECT(spin_until(loop, [&] { return manager->state() != Media::PlaybackState::Seeking; }, AK::Duration::from_seconds(2)));
    EXPECT_EQ(manager->state(), Media::PlaybackState::Paused);
}

TEST_CASE(debug_info_describes_each_track_under_its_demuxer)
{
    auto& loop = never_destroyed_event_loop();
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(read_fixture("Ogg/sine_opus_1005ms.ogg"sv));
    auto manager = Media::PlaybackManager::create(Media::AudioOutputFactory::create_null());

    bool source_added = false;
    manager->add_media_source(stream)->when_resolved([&](auto&) { source_added = true; });
    if (!spin_until(loop, [&] { return source_added; }, AK::Duration::from_seconds(2)) || manager->audio_tracks().is_empty()) {
        FAIL("Expected an audio track");
        return;
    }
    manager->enable_an_audio_track(manager->audio_tracks()[0], Media::PlaybackManager::ResumeEndedPlayback::No);
    manager->start();
    manager->play();
    EXPECT(spin_until(loop, [&] { return manager->state() == Media::PlaybackState::Playing; }, AK::Duration::from_seconds(2)));

    // The first report comes as soon as reporting starts, and the next once the tracks have had time to describe themselves.
    Vector<Media::PlaybackDebugInfo> reports;
    manager->set_debug_info_reporter([&](Media::PlaybackDebugInfo info) { reports.append(move(info)); });
    EXPECT(spin_until(loop, [&] { return reports.size() >= 2; }, AK::Duration::from_seconds(2)));
    manager->set_debug_info_reporter(nullptr);
    Optional<Media::PlaybackDebugInfo> info;
    if (!reports.is_empty())
        info = reports.last();
    if (!info.has_value() || info->demuxers.size() != 1 || info->demuxers[0].audio_tracks.size() != 1) {
        FAIL("Expected one demuxer with one audio track");
        return;
    }

    auto const& demuxer = info->demuxers[0];
    EXPECT_EQ(demuxer.name, "Ogg Demuxer"sv);
    auto const& audio_track = demuxer.audio_tracks[0];
    EXPECT_EQ(audio_track.decoding.codec.map([](auto const& codec) { return codec.codec_id(); }), Media::CodecID::Opus);
    EXPECT(audio_track.decoding.decoder_name.has_value());
    EXPECT(audio_track.decoding.fallbacks.is_empty());
    EXPECT(audio_track.decoded_sample_specification.has_value());

    VERIFY(info->audio_output.has_value());
    EXPECT_EQ(info->audio_output->stream_name, "Null"sv);
    EXPECT(info->audio_output->stream_sample_specification.has_value());
}

// A live source needs nothing but the playback it is added to: no other process, and no connection to one.
TEST_CASE(a_live_source_plays_as_it_is_given_audio)
{
    auto& loop = never_destroyed_event_loop();
    auto manager = Media::PlaybackManager::create(Media::AudioOutputFactory::create_null(), Media::PlaybackMode::Live);

    Audio::SampleSpecification sample_specification { 48'000, Audio::ChannelMap::mono() };
    auto live_source = Media::LiveDemuxer::create_for_audio(1, sample_specification);
    bool source_added = false;
    manager->add_live_source(live_source)->when_resolved([&](auto&) { source_added = true; });
    EXPECT(spin_until(loop, [&] { return source_added; }, AK::Duration::from_seconds(2)));
    if (manager->audio_tracks().is_empty()) {
        FAIL("Expected an audio track");
        return;
    }
    manager->enable_an_audio_track(manager->audio_tracks()[0], Media::PlaybackManager::ResumeEndedPlayback::No);
    manager->start();
    manager->play();

    Vector<float> samples;
    samples.resize(4'800);
    auto feed = Core::Timer::create_repeating(AK::Duration::from_milliseconds(100), [&] {
        live_source->push_audio({ samples.data(), samples.size() * sizeof(float) }, MonotonicTime::now() - AK::Duration::from_milliseconds(100));
    });
    feed->start();
    EXPECT(spin_until(loop, [&] { return manager->current_time() >= AK::Duration::from_milliseconds(500); }, AK::Duration::from_seconds(5)));
    EXPECT_EQ(manager->state(), Media::PlaybackState::Playing);

    feed->stop();
    live_source->end();
    EXPECT(spin_until(loop, [&] { return manager->state() == Media::PlaybackState::Ended; }, AK::Duration::from_seconds(5)));
}

// A source's tracks keep their identifiers from the media data, so adding the same media again after removing it must
// not find them already present.
TEST_CASE(removed_media_source_can_be_added_again)
{
    auto& loop = never_destroyed_event_loop();
    auto file_data = read_fixture("Ogg/sine_opus_1005ms.ogg"sv);
    auto manager = Media::PlaybackManager::create(Media::AudioOutputFactory::create_null());

    RefPtr<Media::Demuxer> demuxer;
    manager->add_media_source(Media::IncrementallyPopulatedStream::create_from_buffer(file_data))->when_resolved([&](auto& added_tracks) { demuxer = added_tracks.demuxer; });
    EXPECT(spin_until(loop, [&] { return demuxer != nullptr; }, AK::Duration::from_seconds(2)));
    if (!demuxer || manager->audio_tracks().is_empty()) {
        FAIL("Expected an audio track");
        return;
    }
    manager->enable_an_audio_track(manager->audio_tracks()[0], Media::PlaybackManager::ResumeEndedPlayback::No);
    manager->start();
    manager->play();
    EXPECT(spin_until(loop, [&] { return manager->state() == Media::PlaybackState::Playing; }, AK::Duration::from_seconds(2)));

    manager->remove_media_source(*demuxer);
    EXPECT(manager->audio_tracks().is_empty());
    EXPECT(!manager->preferred_audio_track().has_value());
    EXPECT(manager->buffered_time_ranges().time_ranges.is_empty());

    bool added_again = false;
    bool rejected = false;
    manager->add_media_source(Media::IncrementallyPopulatedStream::create_from_buffer(file_data))
        ->when_resolved([&](auto&) { added_again = true; })
        .when_rejected([&](auto&) { rejected = true; });
    EXPECT(spin_until(loop, [&] { return added_again || rejected; }, AK::Duration::from_seconds(2)));
    EXPECT(added_again);
    EXPECT_EQ(manager->audio_tracks().size(), 1u);
}

TEST_CASE(media_source_removed_while_being_added_is_abandoned)
{
    auto& loop = never_destroyed_event_loop();
    auto file_data = read_fixture("Ogg/sine_opus_1005ms.ogg"sv);
    auto demuxer = MUST(Media::create_demuxer(Media::IncrementallyPopulatedStream::create_from_buffer(file_data)));
    auto manager = Media::PlaybackManager::create(Media::AudioOutputFactory::create_null());

    bool settled = false;
    manager->add_media_source(demuxer)
        ->when_resolved([&](auto&) { settled = true; })
        .when_rejected([&](auto&) { settled = true; });
    manager->remove_media_source(*demuxer);
    spin_until(loop, [] { return false; }, AK::Duration::from_milliseconds(300));
    EXPECT(!settled);
    EXPECT(manager->audio_tracks().is_empty());

    bool added_again = false;
    manager->add_media_source(MUST(Media::create_demuxer(Media::IncrementallyPopulatedStream::create_from_buffer(file_data))))->when_resolved([&](auto&) { added_again = true; });
    EXPECT(spin_until(loop, [&] { return added_again; }, AK::Duration::from_seconds(2)));
    EXPECT(!settled);
    EXPECT_EQ(manager->audio_tracks().size(), 1u);
}

// Live media plays in real time whether or not any of it arrives.
TEST_CASE(a_live_playback_keeps_time_without_data)
{
    auto& loop = never_destroyed_event_loop();
    auto manager = Media::PlaybackManager::create(Media::AudioOutputFactory::create_null(), Media::PlaybackMode::Live);

    auto live_source = Media::LiveDemuxer::create_for_audio(1, Audio::SampleSpecification { 48'000, Audio::ChannelMap::mono() });
    bool source_added = false;
    manager->add_live_source(live_source)->when_resolved([&](auto&) { source_added = true; });
    EXPECT(spin_until(loop, [&] { return source_added; }, AK::Duration::from_seconds(2)));
    if (manager->audio_tracks().is_empty()) {
        FAIL("Expected an audio track");
        return;
    }
    manager->enable_an_audio_track(manager->audio_tracks()[0], Media::PlaybackManager::ResumeEndedPlayback::No);
    manager->start();
    manager->play();
    // With no media arriving, nothing else wakes the loop to look at the time.
    auto poll = Core::Timer::create_repeating(AK::Duration::from_milliseconds(10), [] { });
    poll->start();

    EXPECT(spin_until(loop, [&] { return manager->current_time() >= AK::Duration::from_milliseconds(300); }, AK::Duration::from_seconds(5)));
    EXPECT_EQ(manager->state(), Media::PlaybackState::Playing);

    // The rate of live media can't be changed.
    manager->set_playback_rate(2.0f);
    // Each read of the clock is bracketed by the wall clock, so that a stall between them can't fail a correct clock.
    auto wall_clock_before_first_read = MonotonicTime::now();
    auto before = manager->current_time();
    auto wall_clock_after_first_read = MonotonicTime::now();
    spin_until(loop, [] { return false; }, AK::Duration::from_milliseconds(200));
    auto wall_clock_before_second_read = MonotonicTime::now();
    auto elapsed = manager->current_time() - before;
    auto wall_clock_after_second_read = MonotonicTime::now();
    EXPECT(elapsed <= wall_clock_after_second_read - wall_clock_before_first_read + AK::Duration::from_milliseconds(5));
    EXPECT(elapsed + AK::Duration::from_milliseconds(5) >= wall_clock_before_second_read - wall_clock_after_first_read);

    live_source->end();
}

// Paused live media whose sources have all ended has ended, as playing would go on from after all of it.
TEST_CASE(a_paused_live_playback_ends_once_its_sources_have)
{
    auto& loop = never_destroyed_event_loop();
    auto manager = Media::PlaybackManager::create(Media::AudioOutputFactory::create_null(), Media::PlaybackMode::Live);
    auto live_source = Media::LiveDemuxer::create_for_audio(1, Audio::SampleSpecification { 48'000, Audio::ChannelMap::mono() });
    bool source_added = false;
    manager->add_live_source(live_source)->when_resolved([&](auto&) { source_added = true; });
    EXPECT(spin_until(loop, [&] { return source_added; }, AK::Duration::from_seconds(2)));
    if (manager->audio_tracks().is_empty()) {
        FAIL("Expected an audio track");
        return;
    }
    manager->enable_an_audio_track(manager->audio_tracks()[0], Media::PlaybackManager::ResumeEndedPlayback::No);
    manager->start();
    manager->play();
    manager->pause();
    EXPECT(spin_until(loop, [&] { return manager->state() == Media::PlaybackState::Paused; }, AK::Duration::from_seconds(2)));

    // What the source gives once paused is never played.
    Vector<float> samples;
    samples.resize(48'000);
    live_source->push_audio({ samples.data(), samples.size() * sizeof(float) }, MonotonicTime::now());
    live_source->end();
    EXPECT(spin_until(loop, [&] { return manager->state() == Media::PlaybackState::Ended; }, AK::Duration::from_seconds(2)));
}

// An ended live playback that is played again goes on with a source that is still being added.
TEST_CASE(a_live_playback_played_while_a_source_is_being_added_goes_on)
{
    auto& loop = never_destroyed_event_loop();
    auto manager = Media::PlaybackManager::create(Media::AudioOutputFactory::create_null(), Media::PlaybackMode::Live);
    auto live_source = Media::LiveDemuxer::create_for_audio(1, Audio::SampleSpecification { 48'000, Audio::ChannelMap::mono() });
    bool source_added = false;
    manager->add_live_source(live_source)->when_resolved([&](auto&) { source_added = true; });
    EXPECT(spin_until(loop, [&] { return source_added; }, AK::Duration::from_seconds(2)));
    manager->start();
    manager->play();
    live_source->end();
    EXPECT(spin_until(loop, [&] { return manager->state() == Media::PlaybackState::Ended; }, AK::Duration::from_seconds(2)));

    auto next_source = Media::LiveDemuxer::create_for_audio(2, Audio::SampleSpecification { 48'000, Audio::ChannelMap::mono() });
    (void)manager->add_live_source(next_source);
    manager->play();
    EXPECT_EQ(manager->state(), Media::PlaybackState::Playing);
    spin_until(loop, [] { return false; }, AK::Duration::from_milliseconds(200));
    EXPECT_EQ(manager->state(), Media::PlaybackState::Playing);
    next_source->end();
}

// The same goes for one whose enabled track has played out.
TEST_CASE(a_live_playback_with_an_enabled_track_played_while_a_source_is_being_added_goes_on)
{
    auto& loop = never_destroyed_event_loop();
    auto manager = Media::PlaybackManager::create(Media::AudioOutputFactory::create_null(), Media::PlaybackMode::Live);
    auto live_source = Media::LiveDemuxer::create_for_audio(1, Audio::SampleSpecification { 48'000, Audio::ChannelMap::mono() });
    bool source_added = false;
    manager->add_live_source(live_source)->when_resolved([&](auto&) { source_added = true; });
    EXPECT(spin_until(loop, [&] { return source_added; }, AK::Duration::from_seconds(2)));
    if (manager->audio_tracks().is_empty()) {
        FAIL("Expected an audio track");
        return;
    }
    manager->enable_an_audio_track(manager->audio_tracks()[0], Media::PlaybackManager::ResumeEndedPlayback::No);
    manager->start();
    manager->play();
    live_source->end();
    EXPECT(spin_until(loop, [&] { return manager->state() == Media::PlaybackState::Ended; }, AK::Duration::from_seconds(2)));

    auto next_source = Media::LiveDemuxer::create_for_audio(2, Audio::SampleSpecification { 48'000, Audio::ChannelMap::mono() });
    // The new source's track is enabled once it is added, as an element enables a stream's audio tracks.
    manager->add_live_source(next_source)->when_resolved([&](Media::PlaybackManager::AddedTracks& added_tracks) {
        manager->enable_an_audio_track(added_tracks.audio_tracks.first(), Media::PlaybackManager::ResumeEndedPlayback::No);
    });
    manager->play();
    EXPECT_EQ(manager->state(), Media::PlaybackState::Playing);
    spin_until(loop, [] { return false; }, AK::Duration::from_milliseconds(200));
    EXPECT_EQ(manager->state(), Media::PlaybackState::Playing);
    next_source->end();
}

// With no tracks enabled, live media plays on until the sources of the tracks that would be played have all ended.
TEST_CASE(a_live_playback_with_no_tracks_enabled_ends_once_its_sources_have)
{
    auto& loop = never_destroyed_event_loop();
    auto manager = Media::PlaybackManager::create(Media::AudioOutputFactory::create_null(), Media::PlaybackMode::Live);
    auto live_source = Media::LiveDemuxer::create_for_audio(1, Audio::SampleSpecification { 48'000, Audio::ChannelMap::mono() });
    bool source_added = false;
    manager->add_live_source(live_source)->when_resolved([&](auto&) { source_added = true; });
    EXPECT(spin_until(loop, [&] { return source_added; }, AK::Duration::from_seconds(2)));
    manager->start();
    manager->play();
    // With no media arriving, nothing else wakes the loop to look at the state.
    auto poll = Core::Timer::create_repeating(AK::Duration::from_milliseconds(10), [] { });
    poll->start();
    EXPECT(spin_until(loop, [&] { return manager->current_time() >= AK::Duration::from_milliseconds(100); }, AK::Duration::from_seconds(5)));
    EXPECT_EQ(manager->state(), Media::PlaybackState::Playing);

    live_source->end();
    EXPECT(spin_until(loop, [&] { return manager->state() == Media::PlaybackState::Ended; }, AK::Duration::from_seconds(2)));
}

// Playing an ended live playback goes on from what is captured now, which for sources that have all ended is still
// their end, even with no sink to report it.
TEST_CASE(playing_a_live_playback_whose_sources_have_ended_ends_it_again)
{
    auto& loop = never_destroyed_event_loop();
    auto manager = Media::PlaybackManager::create(Media::AudioOutputFactory::create_null(), Media::PlaybackMode::Live);
    auto live_source = Media::LiveDemuxer::create_for_video(1);
    bool source_added = false;
    manager->add_live_source(live_source)->when_resolved([&](auto&) { source_added = true; });
    live_source->end();
    EXPECT(spin_until(loop, [&] { return source_added; }, AK::Duration::from_seconds(2)));
    manager->start();
    manager->play();
    auto poll = Core::Timer::create_repeating(AK::Duration::from_milliseconds(10), [] { });
    poll->start();
    EXPECT(spin_until(loop, [&] { return manager->state() == Media::PlaybackState::Ended; }, AK::Duration::from_seconds(2)));

    manager->play();
    EXPECT(spin_until(loop, [&] { return manager->state() == Media::PlaybackState::Ended; }, AK::Duration::from_seconds(2)));
}

// A live track whose media can't be decoded doesn't stop the playback, which asks its source for a keyframe to go on
// from instead.
TEST_CASE(a_live_track_goes_on_past_media_it_cannot_decode)
{
    auto& loop = never_destroyed_event_loop();
    Media::install_video_decoders({ Media::ffmpeg_video_decoders() });
    auto manager = Media::PlaybackManager::create(Media::AudioOutputFactory::create_null(), Media::PlaybackMode::Live);
    auto errors = 0;
    manager->on_error = [&](Media::DecoderError&&) { errors++; };

    auto live_source = Media::LiveDemuxer::create_for_video(1);
    auto keyframe_requests = 0;
    live_source->on_keyframe_needed = [&] { keyframe_requests++; };
    // RFC 6386, 9.1: A VP8 keyframe header for 64x36, followed by data that isn't a VP8 frame.
    auto push_undecodable_keyframe = [&] {
        Array<u8, 64> frame {};
        frame.fill(0xff);
        Array<u8, 10> header { 0x10, 0x02, 0x00, 0x9d, 0x01, 0x2a, 0x40, 0x00, 0x24, 0x00 };
        header.span().copy_to(frame);
        live_source->push_video_frame(Media::CodecID::VP8, Media::FrameFlags::Keyframe, MonotonicTime::now(), MUST(FixedArray<u8>::create(frame.span())));
    };
    push_undecodable_keyframe();

    bool source_added = false;
    manager->add_live_source(live_source)->when_resolved([&](auto&) { source_added = true; });
    EXPECT(spin_until(loop, [&] { return source_added; }, AK::Duration::from_seconds(2)));
    if (manager->video_tracks().is_empty()) {
        FAIL("Expected a video track");
        return;
    }
    auto handle = manager->reserve_video_sink_handle(manager->video_tracks()[0]);
    Media::PlaybackManager::set_video_sink_ticking(handle, true);
    auto paired = MUST(IPC::Transport::create_paired());
    auto server = Media::VideoPresentationServerConnection::construct(move(paired.local));
    auto client = adopt_ref(*new Media::VideoPresentationClientConnection(MUST(paired.remote_handle.create_transport())));
    RefPtr<Media::DisplayingVideoSink> sink;
    MUST(client->create_edge(handle, [&](NonnullRefPtr<Media::DisplayingVideoSink> ready_sink) { sink = move(ready_sink); }));
    if (!spin_until(loop, [&] { return sink != nullptr; }, AK::Duration::from_seconds(2))) {
        FAIL("The video edge never became ready");
        return;
    }
    manager->start();
    manager->play();

    EXPECT(spin_until(loop, [&] { return keyframe_requests > 0; }, AK::Duration::from_seconds(5)));
    push_undecodable_keyframe();
    auto requests_after_the_first = keyframe_requests;
    EXPECT(spin_until(loop, [&] { return keyframe_requests > requests_after_the_first; }, AK::Duration::from_seconds(5)));
    EXPECT_EQ(errors, 0);
    EXPECT_EQ(manager->state(), Media::PlaybackState::Playing);

    server->shutdown();
    live_source->end();
}

// A live track that has shown a frame goes on past media it can't decode as well, showing the frame it has until the
// next keyframe replaces it.
TEST_CASE(a_live_track_that_has_shown_a_frame_goes_on_past_media_it_cannot_decode)
{
    auto& loop = never_destroyed_event_loop();
    Media::install_video_decoders({ Media::ffmpeg_video_decoders() });
    auto manager = Media::PlaybackManager::create(Media::AudioOutputFactory::create_null(), Media::PlaybackMode::Live);
    auto errors = 0;
    manager->on_error = [&](Media::DecoderError&&) { errors++; };

    auto file_demuxer = TRY_OR_FAIL(Media::create_demuxer(Media::IncrementallyPopulatedStream::create_from_buffer(read_fixture("vp9_in_webm.webm"sv))));
    auto file_track = TRY_OR_FAIL(file_demuxer->get_tracks_for_type(Media::TrackType::Video)).first();
    TRY_OR_FAIL(file_demuxer->create_context_for_track(file_track));
    auto keyframe = TRY_OR_FAIL(file_demuxer->get_next_sample_for_track(file_track));
    EXPECT(keyframe.is_keyframe());

    auto live_source = Media::LiveDemuxer::create_for_video(1);
    auto keyframe_requests = 0;
    live_source->on_keyframe_needed = [&] { keyframe_requests++; };
    auto push_keyframe = [&] {
        live_source->push_video_frame(Media::CodecID::VP9, Media::FrameFlags::Keyframe, MonotonicTime::now(), MUST(FixedArray<u8>::create(keyframe.data())));
    };
    auto push_undecodable_keyframe = [&] {
        Array<u8, 64> frame {};
        frame.fill(0xff);
        live_source->push_video_frame(Media::CodecID::VP9, Media::FrameFlags::Keyframe, MonotonicTime::now(), MUST(FixedArray<u8>::create(frame.span())));
    };
    // Like a live source, this gives frames as time goes on.
    auto feeding = true;
    auto feed = Core::Timer::create_repeating(AK::Duration::from_milliseconds(50), [&] {
        if (feeding)
            push_keyframe();
    });
    push_keyframe();
    feed->start();

    bool source_added = false;
    manager->add_live_source(live_source)->when_resolved([&](auto&) { source_added = true; });
    EXPECT(spin_until(loop, [&] { return source_added; }, AK::Duration::from_seconds(2)));
    if (manager->video_tracks().is_empty()) {
        FAIL("Expected a video track");
        return;
    }
    auto handle = manager->reserve_video_sink_handle(manager->video_tracks()[0]);
    Media::PlaybackManager::set_video_sink_ticking(handle, true);
    auto paired = MUST(IPC::Transport::create_paired());
    auto server = Media::VideoPresentationServerConnection::construct(move(paired.local));
    auto client = adopt_ref(*new Media::VideoPresentationClientConnection(MUST(paired.remote_handle.create_transport())));
    RefPtr<Media::DisplayingVideoSink> sink;
    MUST(client->create_edge(handle, [&](NonnullRefPtr<Media::DisplayingVideoSink> ready_sink) { sink = move(ready_sink); }));
    if (!spin_until(loop, [&] { return sink != nullptr; }, AK::Duration::from_seconds(2))) {
        FAIL("The video edge never became ready");
        return;
    }
    sink->set_ticking(true);
    manager->start();
    manager->play();
    auto shown_frame = [&] {
        (void)sink->update(MonotonicTime::now());
        return sink->current_frame();
    };

    EXPECT(spin_until(loop, [&] { return shown_frame() != nullptr; }, AK::Duration::from_seconds(5)));
    feeding = false;
    auto requests_before = keyframe_requests;
    push_undecodable_keyframe();
    EXPECT(spin_until(loop, [&] { return keyframe_requests > requests_before; }, AK::Duration::from_seconds(5)));
    spin_until(loop, [] { return false; }, AK::Duration::from_milliseconds(300));
    auto frame_while_waiting = shown_frame();
    if (!frame_while_waiting) {
        FAIL("The frame shown was lost while waiting for a keyframe");
        return;
    }

    feeding = true;
    EXPECT(spin_until(loop, [&] { auto frame = shown_frame(); return frame != nullptr && frame->timestamp() > frame_while_waiting->timestamp(); }, AK::Duration::from_seconds(5)));
    EXPECT_EQ(errors, 0);
    EXPECT_EQ(manager->state(), Media::PlaybackState::Playing);

    server->shutdown();
    live_source->end();
}

}
