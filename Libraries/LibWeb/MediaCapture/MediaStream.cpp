/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibWeb/MediaCapture/MediaStream.h>
#include <LibWeb/MediaCapture/MediaStreamTrack.h>

namespace Web::MediaCapture {

// The kinds of tracks that a stream gives, as media_stream.rs numbers them.
enum class TrackKind : u8 {
    Any,
    Audio,
    Video,
};

// The steps of the members of MediaStreamTrack that C++ runs, as media_stream_track.rs numbers them.
enum class MediaStreamTrackSteps : u8 {
    Enabled,
    SetEnabled,
    Muted,
    Stop,
};

using Observer = MediaStream::Observer;

// A weak reference to an observer of a stream, which media_stream.rs owns.
struct ObserverReference {
    AK_ALLOC_WITH_KMALLOC;

public:
    explicit ObserverReference(Observer& observer)
        : observer(observer.make_weak_ptr())
    {
    }

    WeakPtr<Observer> observer;
};

extern "C" {
// Defined in Bindings/Rust/src/media_capture/media_stream.rs.
MediaStream* web_rust_media_stream_create(JSVM*, FlatPtr id);
FlatPtr web_rust_media_stream_id(MediaStream const*);
bool web_rust_media_stream_active(MediaStream const*);
void web_rust_media_stream_for_each_track(JSVM*, MediaStream const*, TrackKind, void* context, void (*callback)(void*, MediaStreamTrack*));
void web_rust_media_stream_add_track(JSVM*, MediaStream*, MediaStreamTrack*, bool fire_event);
void web_rust_media_stream_remove_a_track(JSVM*, MediaStream*, MediaStreamTrack*);
void web_rust_media_stream_add_observer(MediaStream*, ObserverReference*);
void web_rust_media_stream_remove_observer(MediaStream*, Observer*);

// Called by Bindings/Rust/src/media_capture/media_stream.rs.
bool web_media_stream_track_kind_is(MediaStreamTrack*, TrackKind);
FlatPtr web_media_stream_track_id(MediaStreamTrack*);
bool web_media_stream_track_has_ended(MediaStreamTrack*);
MediaStreamTrack* web_media_stream_track_clone(MediaStreamTrack*);

// Called by Bindings/Rust/src/media_capture/media_stream_track.rs.
WEB_API bool web_media_stream_track_steps(MediaStreamTrack*, MediaStreamTrackSteps, bool enabled);
WEB_API FlatPtr web_media_stream_track_label(MediaStreamTrack*);
void web_media_stream_observer_notify(ObserverReference*);
bool web_media_stream_observer_is_gone_or(ObserverReference*, Observer*);
void web_media_stream_observer_destroy(ObserverReference*);
}

static JSVM* vm_abi()
{
    return JS::HostABI::vm_to_abi(JS::VM::the());
}

GC::Ref<MediaStream> MediaStream::create()
{
    return *web_rust_media_stream_create(vm_abi(), 0);
}

GC::Ref<MediaStream> MediaStream::create_with_id(Utf16String id)
{
    return *web_rust_media_stream_create(vm_abi(), move(id).into_raw());
}

Utf16String MediaStream::id() const
{
    return Utf16String::adopt_raw(web_rust_media_stream_id(this));
}

bool MediaStream::active() const
{
    return web_rust_media_stream_active(this);
}

static GC::RootVector<GC::Ref<MediaStreamTrack>> tracks_of_kind(MediaStream const& stream, TrackKind kind)
{
    GC::RootVector<GC::Ref<MediaStreamTrack>> tracks;
    web_rust_media_stream_for_each_track(vm_abi(), &stream, kind, &tracks, [](void* context, MediaStreamTrack* track) {
        static_cast<GC::RootVector<GC::Ref<MediaStreamTrack>>*>(context)->append(*track);
    });
    return tracks;
}

GC::RootVector<GC::Ref<MediaStreamTrack>> MediaStream::get_audio_tracks() const
{
    return tracks_of_kind(*this, TrackKind::Audio);
}

GC::RootVector<GC::Ref<MediaStreamTrack>> MediaStream::get_tracks() const
{
    return tracks_of_kind(*this, TrackKind::Any);
}

void MediaStream::add_track(GC::Ref<MediaStreamTrack> track)
{
    web_rust_media_stream_add_track(vm_abi(), this, track.ptr(), false);
}

void MediaStream::add_a_track(GC::Ref<MediaStreamTrack> track)
{
    web_rust_media_stream_add_track(vm_abi(), this, track.ptr(), true);
}

void MediaStream::remove_a_track(GC::Ref<MediaStreamTrack> track)
{
    web_rust_media_stream_remove_a_track(vm_abi(), this, track.ptr());
}

void MediaStream::add_observer(Observer& observer)
{
    web_rust_media_stream_add_observer(this, new ObserverReference(observer));
}

void MediaStream::remove_observer(Observer& observer)
{
    web_rust_media_stream_remove_observer(this, &observer);
}

bool web_media_stream_track_kind_is(MediaStreamTrack* track, TrackKind kind)
{
    return kind == TrackKind::Audio ? track->is_audio() : track->is_video();
}

FlatPtr web_media_stream_track_id(MediaStreamTrack* track)
{
    return Utf16String { track->id() }.into_raw();
}

bool web_media_stream_track_has_ended(MediaStreamTrack* track)
{
    return track->track_ready_state() == MediaStreamTrackState::Ended;
}

MediaStreamTrack* web_media_stream_track_clone(MediaStreamTrack* track)
{
    return track->clone().ptr();
}

bool web_media_stream_track_steps(MediaStreamTrack* track, MediaStreamTrackSteps steps, bool enabled)
{
    switch (steps) {
    case MediaStreamTrackSteps::Enabled:
        return track->enabled();
    case MediaStreamTrackSteps::SetEnabled:
        track->set_enabled(enabled);
        return false;
    case MediaStreamTrackSteps::Muted:
        return track->muted();
    case MediaStreamTrackSteps::Stop:
        track->stop();
        return false;
    }
    VERIFY_NOT_REACHED();
}

FlatPtr web_media_stream_track_label(MediaStreamTrack* track)
{
    return Utf16String { track->label() }.into_raw();
}

void web_media_stream_observer_notify(ObserverReference* observer)
{
    if (auto* strong = observer->observer.ptr())
        strong->media_stream_tracks_changed();
}

bool web_media_stream_observer_is_gone_or(ObserverReference* observer, Observer* target)
{
    return !observer->observer || observer->observer.ptr() == target;
}

void web_media_stream_observer_destroy(ObserverReference* observer)
{
    delete observer;
}

}
