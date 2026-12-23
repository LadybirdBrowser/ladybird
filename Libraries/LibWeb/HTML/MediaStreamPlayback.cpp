/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/WeakInlines.h>
#include <LibWeb/HTML/MediaStreamPlayback.h>
#include <LibWeb/MediaClient/RemoteLiveSource.h>
#include <LibWeb/MediaClient/RemotePlaybackManager.h>

namespace Web::HTML {

// Every audio track is handed to the playback in this format, whatever its source produces.
static constexpr u32 PLAYBACK_SAMPLE_RATE = 48'000;
static constexpr u8 PLAYBACK_CHANNEL_COUNT = 2;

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
        subscription.audio_subscription = nullptr;
        if (subscription.video_sink) {
            subscription.video_sink->on_frame = nullptr;
            subscription.video_sink->picture_subscription.unsubscribe();
            subscription.video_sink->picture_subscription.on_subscribe = nullptr;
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
        for (auto& subscription : m_subscriptions)
            end_source(subscription);
    }
    if (on_active_change)
        on_active_change(is_active);
}

void MediaStreamPlayback::end_source(Subscription& subscription)
{
    if (subscription.source_has_ended)
        return;
    detach_sinks_from_track(subscription);
    subscription.live_source->end();
    subscription.source_has_ended = true;
}

bool MediaStreamPlayback::is_adding_tracks() const
{
    return any_of(m_subscriptions, [](auto const& subscription) { return !subscription.addition_is_settled; });
}

void MediaStreamPlayback::update_whether_adding_tracks()
{
    auto adding_tracks = is_adding_tracks();
    if (adding_tracks == m_was_adding_tracks)
        return;
    m_was_adding_tracks = adding_tracks;
    if (on_adding_tracks_change)
        on_adding_tracks_change();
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
        auto track_can_give_media = still_present && !is_ended(*track);
        if (!stream_is_active) {
            if (!track_can_give_media)
                end_source(m_subscriptions[index]);
            continue;
        }
        if (track_can_give_media && !m_subscriptions[index].source_has_ended)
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

    update_whether_adding_tracks();
}

NonnullRefPtr<MediaClient::RemoteLiveSource> MediaStreamPlayback::create_live_source(MediaCapture::MediaStreamTrack& track)
{
    RefPtr<MediaClient::RemoteLiveSource> maybe_live_source;
    if (track.is_audio())
        maybe_live_source = MediaClient::RemoteLiveSource::create_for_audio(m_playback_manager);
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
        weak_self->update_whether_adding_tracks();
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
        subscription->audio_subscription = nullptr;
        subscription->addition_is_settled = true;
        weak_self->update_whether_adding_tracks();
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
        subscription.audio_subscription = make<MediaCapture::AudioTrackSource::Subscription>(*track.media().audio_source(), [live_source, label = track.label()](MediaClient::RemoteLiveAudioSource const& source) {
            live_source->play_audio_source(source, PLAYBACK_SAMPLE_RATE, PLAYBACK_CHANNEL_COUNT, label);
        });
        m_subscriptions.append(move(subscription));
        watch_addition_of_live_source(live_source, track.id());
        return;
    }

    auto sink = adopt_ref(*new MediaCapture::VideoFrameSink);
    sink->on_frame = [live_source](MediaCapture::EncodedVideoFrame const& frame) {
        live_source->push_video_frame(frame.codec_id, frame.is_key_frame, frame.captured_at, frame.data);
    };
    sink->picture_subscription.on_subscribe = [live_source](MediaClient::RemoteLivePictureSource const& source) {
        live_source->play_picture_source(source);
    };
    // A disabled track is shown as black by its source in playback, from the frames that its track still gives.
    sink->on_output_change = [live_source, track = GC::Weak { track }] {
        if (track)
            live_source->set_enabled(track->enabled());
    };
    if (!track.enabled())
        live_source->set_enabled(false);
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
    subscription.audio_subscription = nullptr;
    if (auto sink = move(subscription.video_sink)) {
        sink->on_frame = nullptr;
        sink->picture_subscription.unsubscribe();
        sink->picture_subscription.on_subscribe = nullptr;
        sink->on_output_change = nullptr;
        if (track)
            track->media().remove_video_sink(*sink);
    }
}

}
