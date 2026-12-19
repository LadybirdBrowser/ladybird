/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Atomic.h>
#include <AK/Mutex.h>
#include <LibCore/EventLoop.h>
#include <LibGC/WeakInlines.h>
#include <LibMediaCodecs/AudioBlock.h>
#include <LibMediaCodecs/FFmpeg/FFmpegAudioConverter.h>
#include <LibWeb/HTML/MediaStreamPlayback.h>
#include <LibWeb/MediaClient/RemoteLiveSource.h>
#include <LibWeb/MediaClient/RemotePlaybackManager.h>

namespace Web::HTML {

// Every audio track is handed to the playback in this format, whatever its source produces.
static constexpr u32 PLAYBACK_SAMPLE_RATE = 48'000;
static constexpr u8 PLAYBACK_CHANNEL_COUNT = 2;

// Audio that the main thread can't hand over in time is dropped rather than played late.
static constexpr size_t MAXIMUM_PENDING_AUDIO_DELIVERIES = 16;

// Fed on whichever thread produces the track's audio, which is handed to the playback on the main thread.
struct MediaStreamPlayback::AudioInput final : public AtomicRefCounted<AudioInput> {
    Mutex mutex;
    OwnPtr<Media::FFmpeg::FFmpegAudioConverter> converter;
    i64 frames_received { 0 };
    Atomic<size_t> pending_deliveries { 0 };
    RefPtr<Core::WeakEventLoopReference> main_event_loop;

    // Only touched on the main thread.
    Function<void(ReadonlySpan<float> interleaved_samples, MonotonicTime captured_at)> on_samples;
};

static void receive_audio(NonnullRefPtr<MediaStreamPlayback::AudioInput> const& input, float const* samples, size_t frame_count, u8 channel_count, u32 sample_rate, MonotonicTime captured_at)
{
    if (frame_count == 0 || channel_count == 0 || sample_rate == 0)
        return;

    Vector<float> converted_samples;
    {
        MutexLocker locker(input->mutex);
        if (!input->converter) {
            auto converter_or_error = Media::FFmpeg::FFmpegAudioConverter::try_create();
            if (converter_or_error.is_error())
                return;
            auto converter = converter_or_error.release_value();
            if (converter->set_output_sample_specification(Audio::SampleSpecification(PLAYBACK_SAMPLE_RATE, Audio::ChannelMap::stereo())).is_error())
                return;
            input->converter = move(converter);
        }

        // FIXME: Downmix sources with more than two channels instead of keeping the first two.
        auto used_channel_count = min<size_t>(channel_count, 2);
        auto channel_map = used_channel_count == 1 ? Audio::ChannelMap::mono() : Audio::ChannelMap::stereo();
        Media::AudioBlock block;
        block.initialize(Audio::SampleSpecification(sample_rate, channel_map), input->frames_received, frame_count);
        input->frames_received += static_cast<i64>(frame_count);
        for (size_t channel = 0; channel < used_channel_count; ++channel) {
            auto destination = block.channel_data(channel);
            for (size_t frame = 0; frame < frame_count; ++frame)
                destination[frame] = samples[(frame * channel_count) + channel];
        }
        if (input->converter->push_block(block).is_error())
            return;

        while (true) {
            Media::AudioBlock converted;
            if (input->converter->retrieve_block(converted).is_error() || converted.is_empty())
                break;
            auto offset = converted_samples.size();
            converted_samples.resize(offset + converted.sample_count());
            converted.copy_to_interleaved(converted_samples.span().slice(offset));
        }
    }
    if (converted_samples.is_empty())
        return;

    auto main_event_loop = input->main_event_loop->take();
    if (!main_event_loop || input->pending_deliveries.load() >= MAXIMUM_PENDING_AUDIO_DELIVERIES)
        return;
    input->pending_deliveries.fetch_add(1);
    // The converter holds on to a little of what it is given, so the converted audio starts slightly before this.
    main_event_loop->deferred_invoke([input, converted_samples = move(converted_samples), captured_at] {
        input->pending_deliveries.fetch_sub(1);
        if (input->on_samples)
            input->on_samples(converted_samples, captured_at);
    });
}

NonnullOwnPtr<MediaStreamPlayback> MediaStreamPlayback::create(MediaClient::RemotePlaybackManager playback_manager, MediaCapture::MediaStream& stream, ActivityOf activity_of)
{
    auto playback = adopt_own(*new MediaStreamPlayback(playback_manager, stream, activity_of));
    stream.add_observer(*playback);
    playback->update_subscriptions();
    playback->m_is_active = playback->stream_has_active_tracks();
    return playback;
}

MediaStreamPlayback::MediaStreamPlayback(MediaClient::RemotePlaybackManager playback_manager, MediaCapture::MediaStream& stream, ActivityOf activity_of)
    : m_playback_manager(playback_manager)
    , m_stream(stream)
    , m_activity_of(activity_of)
{
}

bool MediaStreamPlayback::stream_has_active_tracks() const
{
    auto stream = m_stream.ptr();
    if (!stream)
        return false;
    if (m_activity_of == ActivityOf::AnyTrack)
        return stream->active();
    // A MediaStream object is said to be audible when it has at least one MediaStreamTrack whose [[Kind]] is "audio"
    // that has not ended.
    return any_of(stream->get_audio_tracks(), [](auto const& track) { return track->track_ready_state() != Bindings::MediaStreamTrackState::Ended; });
}

MediaStreamPlayback::~MediaStreamPlayback()
{
    // This can run while the garbage collector is sweeping, when the stream and its tracks may already be gone, so the
    // sinks are only switched off here. Owners stop() beforehand to let go of them properly.
    for (auto& subscription : m_subscriptions) {
        if (subscription.audio_sink)
            subscription.audio_sink->deactivate();
        if (subscription.audio_input)
            subscription.audio_input->on_samples = nullptr;
        if (subscription.video_sink) {
            subscription.video_sink->on_frame = nullptr;
            subscription.video_sink->on_picture = nullptr;
            subscription.video_sink->on_output_change = nullptr;
        }
    }
}

void MediaStreamPlayback::stop()
{
    if (auto stream = m_stream.ptr())
        stream->remove_observer(*this);
    m_stream = nullptr;
    for (auto& subscription : m_subscriptions)
        unsubscribe(subscription);
    m_subscriptions.clear();
}

void MediaStreamPlayback::media_stream_tracks_changed()
{
    update_active_state();
}

void MediaStreamPlayback::update_active_state()
{
    update_subscriptions();
    auto is_active = stream_has_active_tracks();
    if (is_active == m_is_active)
        return;
    m_is_active = is_active;
    // A stream that is no longer active, or audible, has given all the media it will. New tracks join it with sources
    // of their own.
    if (!is_active) {
        for (auto& subscription : m_subscriptions) {
            detach_sinks_from_track(subscription);
            subscription.live_source->end();
            subscription.source_has_ended = true;
        }
    }
    if (on_active_change)
        on_active_change(is_active);
}

bool MediaStreamPlayback::is_adding_tracks() const
{
    return any_of(m_subscriptions, [](auto const& subscription) { return !subscription.addition_is_settled; });
}

MediaStreamPlayback::Subscription* MediaStreamPlayback::find_subscription_for_live_source(MediaClient::RemoteLiveSource const& live_source)
{
    for (auto& subscription : m_subscriptions) {
        if (subscription.live_source.ptr() == &live_source)
            return &subscription;
    }
    return nullptr;
}

void MediaStreamPlayback::update_subscriptions()
{
    auto stream = m_stream.ptr();
    if (!stream)
        return;
    auto tracks = stream->get_tracks();
    auto is_ended = [](MediaCapture::MediaStreamTrack const& track) { return track.track_ready_state() == Bindings::MediaStreamTrackState::Ended; };
    // HTML lets a track that has ended be removed once all of its media is before the earliest possible position, which
    // for a stream is where it is playing. The tracks of a stream that is no longer active, including those that left
    // it, play out what they have so that playback ends once they have, and are removed if the stream becomes active
    // again. A track that is still live then plays from a new source, as the one it had was ended.
    auto stream_is_active = stream_has_active_tracks();

    for (size_t index = m_subscriptions.size(); index-- > 0;) {
        auto track = m_subscriptions[index].track.ptr();
        auto still_present = track && any_of(tracks, [&](auto const& candidate) { return candidate.ptr() == track.ptr(); });
        if (!stream_is_active || (still_present && !is_ended(*track) && !m_subscriptions[index].source_has_ended))
            continue;
        auto live_source = m_subscriptions[index].live_source;
        unsubscribe(m_subscriptions[index]);
        m_subscriptions.remove(index);
        // A playback track is identified by the live source that plays it.
        if (on_track_removed)
            on_track_removed(live_source->id());
    }

    for (auto const& track : tracks) {
        if (is_ended(track) || any_of(m_subscriptions, [&](auto const& subscription) { return subscription.track.ptr().ptr() == track.ptr(); }))
            continue;
        subscribe(track);
    }
}

NonnullRefPtr<MediaClient::RemoteLiveSource> MediaStreamPlayback::create_live_source(MediaCapture::MediaStreamTrack& track)
{
    RefPtr<MediaClient::RemoteLiveSource> maybe_live_source;
    if (track.is_audio())
        maybe_live_source = MediaClient::RemoteLiveSource::create_for_audio(m_playback_manager, PLAYBACK_SAMPLE_RATE, PLAYBACK_CHANNEL_COUNT, track.label());
    else
        maybe_live_source = MediaClient::RemoteLiveSource::create_for_video(m_playback_manager, track.label());
    auto live_source = maybe_live_source.release_nonnull();
    live_source->on_keyframe_needed = [track = GC::Weak { track }] {
        if (track)
            track->media().request_video_key_frame();
    };
    return live_source;
}

// The addition may have settled already, so this is only called once the subscription is stored.
void MediaStreamPlayback::watch_addition_of_live_source(MediaClient::RemoteLiveSource& live_source, Utf16String media_stream_track_id)
{
    live_source.added().when_resolved([weak_self = make_weak_ptr<MediaStreamPlayback>(), live_source = &live_source, media_stream_track_id = move(media_stream_track_id)](MediaClient::Track const& playback_track) {
        // The track may have left the stream in the meantime, which removed its source.
        auto* subscription = weak_self ? weak_self->find_subscription_for_live_source(*live_source) : nullptr;
        if (!subscription)
            return;
        subscription->addition_is_settled = true;
        if (weak_self->on_track_added)
            weak_self->on_track_added(playback_track, media_stream_track_id);
    });
    live_source.added().when_rejected([weak_self = make_weak_ptr<MediaStreamPlayback>(), live_source = &live_source](MediaClient::DecoderError const& error) {
        // A source that is removed while being added goes with its subscription.
        if (error.category() == MediaClient::DecoderErrorCategory::Aborted)
            return;
        dbgln("MediaStreamPlayback: Unable to play a track: {}", error.description());
        auto* subscription = weak_self ? weak_self->find_subscription_for_live_source(*live_source) : nullptr;
        if (!subscription)
            return;
        subscription->addition_is_settled = true;
        if (weak_self->on_track_failed)
            weak_self->on_track_failed();
    });
}

void MediaStreamPlayback::subscribe(MediaCapture::MediaStreamTrack& track)
{
    Subscription subscription { .track = track, .live_source = create_live_source(track) };
    auto live_source = subscription.live_source;
    // An ended track stays in its stream, which is inactive once all of its tracks have ended.
    subscription.ended_callback_id = track.media().add_ended_callback([weak_self = make_weak_ptr<MediaStreamPlayback>()] {
        if (weak_self)
            weak_self->update_active_state();
    });

    if (track.is_audio()) {
        auto input = adopt_ref(*new AudioInput);
        input->main_event_loop = Core::EventLoop::current_weak();
        input->on_samples = [live_source](ReadonlySpan<float> interleaved_samples, MonotonicTime captured_at) {
            live_source->push_audio(captured_at, ReadonlyBytes { interleaved_samples.data(), interleaved_samples.size() * sizeof(float) });
        };
        auto sink = adopt_ref(*new MediaCapture::AudioFrameSink);
        sink->on_frames = [input](float const* samples, size_t frame_count, u8 channel_count, u32 sample_rate, MonotonicTime captured_at) {
            receive_audio(input, samples, frame_count, channel_count, sample_rate, captured_at);
        };
        subscription.audio_input = input;
        subscription.audio_sink = sink;
        m_subscriptions.append(move(subscription));
        watch_addition_of_live_source(live_source, track.id());
        track.media().add_audio_sink(sink);
        return;
    }

    auto sink = adopt_ref(*new MediaCapture::VideoFrameSink);
    sink->on_frame = [live_source](MediaCapture::EncodedVideoFrame const& frame) {
        live_source->push_video_frame(frame.codec_id, frame.is_key_frame, frame.captured_at, frame.data);
    };
    sink->takes_picture = [](Media::VideoFrame const& picture) {
        return MediaClient::RemoteLiveSource::takes_picture(picture);
    };
    sink->on_picture = [live_source](Media::VideoFrame const& picture, MonotonicTime captured_at, Function<void()> on_released) {
        live_source->push_video_picture(picture, captured_at, move(on_released));
    };
    // A disabled track is shown as black by its source in playback, from the frames that its track still gives.
    sink->on_output_change = [live_source, track = GC::Weak { track }] {
        if (track)
            live_source->set_enabled(track->enabled(), track->media().video_picture_size());
    };
    if (!track.enabled())
        live_source->set_enabled(false, track.media().video_picture_size());
    subscription.video_sink = sink;
    m_subscriptions.append(move(subscription));
    watch_addition_of_live_source(live_source, track.id());
    track.media().add_video_sink(sink);
}

void MediaStreamPlayback::unsubscribe(Subscription& subscription)
{
    auto track = subscription.track.ptr();
    if (track && subscription.ended_callback_id.has_value())
        track->media().remove_ended_callback(subscription.ended_callback_id.value());
    detach_sinks_from_track(subscription);
    m_playback_manager.remove_media_source(subscription.live_source);
}

void MediaStreamPlayback::detach_sinks_from_track(Subscription& subscription)
{
    auto track = subscription.track.ptr();
    if (auto sink = move(subscription.audio_sink)) {
        if (track)
            track->media().remove_audio_sink(*sink);
        else
            sink->deactivate();
    }
    if (auto input = move(subscription.audio_input))
        input->on_samples = nullptr;
    if (auto sink = move(subscription.video_sink)) {
        sink->on_frame = nullptr;
        sink->on_picture = nullptr;
        sink->on_output_change = nullptr;
        if (track)
            track->media().remove_video_sink(*sink);
    }
}

}
