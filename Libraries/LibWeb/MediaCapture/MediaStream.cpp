/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/MediaCapture/MediaStream.h>
#include <LibWeb/MediaCapture/MediaStreamTrack.h>

namespace Web::MediaCapture {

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
MediaStream* web_rust_media_stream_create(FlatPtr id);
FlatPtr web_rust_media_stream_id(MediaStream const*);
bool web_rust_media_stream_active(MediaStream const*);
void web_rust_media_stream_for_each_track(MediaStream const*, void* context, void (*callback)(void*, MediaStreamTrack*));
void web_rust_media_stream_add_track(MediaStream*, MediaStreamTrack*, bool fire_event);
void web_rust_media_stream_remove_a_track(MediaStream*, MediaStreamTrack*);
void web_rust_media_stream_add_observer(MediaStream*, ObserverReference*);
void web_rust_media_stream_remove_observer(MediaStream*, Observer*);

// Called by Bindings/Rust/src/media_capture/media_stream.rs.
void web_media_stream_observer_notify(ObserverReference*);
bool web_media_stream_observer_is_gone_or(ObserverReference*, Observer*);
void web_media_stream_observer_destroy(ObserverReference*);
}

GC::Ref<MediaStream> MediaStream::create()
{
    return *web_rust_media_stream_create(0);
}

GC::Ref<MediaStream> MediaStream::create_with_id(Utf16String id)
{
    return *web_rust_media_stream_create(move(id).into_raw());
}

Utf16String MediaStream::id() const
{
    return Utf16String::adopt_raw(web_rust_media_stream_id(this));
}

bool MediaStream::active() const
{
    return web_rust_media_stream_active(this);
}

GC::RootVector<GC::Ref<MediaStreamTrack>> MediaStream::get_audio_tracks() const
{
    auto tracks = get_tracks();
    tracks.remove_all_matching([](auto const& track) { return !track->is_audio(); });
    return tracks;
}

GC::RootVector<GC::Ref<MediaStreamTrack>> MediaStream::get_tracks() const
{
    GC::RootVector<GC::Ref<MediaStreamTrack>> tracks;
    web_rust_media_stream_for_each_track(this, &tracks, [](void* context, MediaStreamTrack* track) {
        static_cast<GC::RootVector<GC::Ref<MediaStreamTrack>>*>(context)->append(*track);
    });
    return tracks;
}

void MediaStream::add_track(GC::Ref<MediaStreamTrack> track)
{
    web_rust_media_stream_add_track(this, track.ptr(), false);
}

void MediaStream::add_a_track(GC::Ref<MediaStreamTrack> track)
{
    web_rust_media_stream_add_track(this, track.ptr(), true);
}

void MediaStream::remove_a_track(GC::Ref<MediaStreamTrack> track)
{
    web_rust_media_stream_remove_a_track(this, track.ptr());
}

void MediaStream::add_observer(Observer& observer)
{
    web_rust_media_stream_add_observer(this, new ObserverReference(observer));
}

void MediaStream::remove_observer(Observer& observer)
{
    web_rust_media_stream_remove_observer(this, &observer);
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
