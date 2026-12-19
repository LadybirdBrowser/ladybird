/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/RefCounted.h>
#include <AK/Time.h>
#include <AK/Utf16String.h>
#include <AK/Weakable.h>
#include <LibCore/Promise.h>
#include <LibGfx/Size.h>
#include <LibMediaCodecs/CodecID.h>
#include <LibWeb/Export.h>
#include <LibWeb/MediaClient/Forward.h>
#include <LibWeb/MediaClient/RustFFI.h>
#include <LibWeb/MediaClient/Track.h>

namespace Media {

class VideoFrame;

}

namespace MediaClient {

// One track of media that is handed to a playback as it is produced, such as a MediaStreamTrack, which the client in
// Rust holds. It stays in the playback until RemotePlaybackManager::remove_media_source() takes it out.
class WEB_API RemoteLiveSource
    : public RefCounted<RemoteLiveSource>
    , public Weakable<RemoteLiveSource> {
public:
    // Audio is given as whole frames of interleaved 32-bit float samples in this format.
    static NonnullRefPtr<RemoteLiveSource> create_for_audio(RemotePlaybackManager const&, u32 sample_rate, u8 channel_count, Utf16String const& label);
    static NonnullRefPtr<RemoteLiveSource> create_for_video(RemotePlaybackManager const&, Utf16String const& label);
    ~RemoteLiveSource();

    RustFFI::RemoteLiveSource const& rust_live_source() const { return *m_source; }

    u64 id() const;

    using AddedPromise = Core::Promise<Track, DecoderError>;
    // Settles once the playback has added the source's track, or has been unable to.
    AddedPromise& added() { return *m_added; }

    // The first frame of the audio was captured at the given time.
    void push_audio(MonotonicTime captured_at, ReadonlyBytes interleaved_samples);
    void push_video_frame(Media::CodecID, bool is_keyframe, MonotonicTime captured_at, ReadonlyBytes);
    // Whether a playback takes the picture as it is: shared memory holds it, and it has no alpha. A playback takes
    // any other picture encoded.
    static bool takes_picture(Media::VideoFrame const&);
    // The playback copies the picture out of the shared memory that holds it. The frame is held until then, or until
    // the playback can't copy it anymore, and then on_released is called.
    void push_video_picture(Media::VideoFrame const&, MonotonicTime captured_at, Function<void()> on_released);
    // The track plays out what it has been given, and then has reached its end.
    void end();
    // A disabled video track shows black instead of what it is given, at the size of its pictures, which its keyframes
    // say, or which comes with this for a source that gives no frames while disabled.
    void set_enabled(bool, Optional<Gfx::IntSize> picture_size = {});

    // The video that the source is given can't be decoded until it includes a keyframe.
    Function<void()> on_keyframe_needed;

private:
    explicit RemoteLiveSource(RustFFI::RemoteLiveSource const*);

    RustFFI::RemoteLiveSource const* m_source { nullptr };
    NonnullRefPtr<AddedPromise> m_added;
};

}
