/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/Realm.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/MediaCapture/MediaStreamTrack.h>

namespace Web::MediaCapture {

extern "C" {
// Called by Bindings/Rust/src/media_capture/media_stream_track_event.rs.
MediaStreamTrack* web_media_capture_media_stream_track_from_wrapper(JS::Object*);
JS::Object* web_media_capture_media_stream_track_wrap(JS::Realm*, MediaStreamTrack*);
}

MediaStreamTrack* web_media_capture_media_stream_track_from_wrapper(JS::Object* object)
{
    return Bindings::impl_from<MediaStreamTrack>(object);
}

JS::Object* web_media_capture_media_stream_track_wrap(JS::Realm* realm, MediaStreamTrack* track)
{
    return Bindings::wrap(Bindings::host_defined_wrapper_world(*realm), *realm, GC::Ref { *track }).ptr();
}

}
