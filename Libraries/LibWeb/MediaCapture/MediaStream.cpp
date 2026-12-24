/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/MediaCapture/MediaStream.h>
#include <LibWeb/MediaCapture/MediaStreamTrack.h>

namespace Web::MediaCapture {

extern "C" {
// Defined in Bindings/Rust/src/media_capture/media_stream.rs.
MediaStream* web_rust_media_stream_create();
void web_rust_media_stream_add_track(MediaStream*, MediaStreamTrack*);
}

GC::Ref<MediaStream> MediaStream::create()
{
    return *web_rust_media_stream_create();
}

void MediaStream::add_track(GC::Ref<MediaStreamTrack> track)
{
    web_rust_media_stream_add_track(this, track.ptr());
}

}
