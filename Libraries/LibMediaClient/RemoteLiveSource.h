/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Badge.h>
#include <AK/Function.h>
#include <AK/NonnullRefPtr.h>
#include <AK/RefCounted.h>
#include <AK/RefPtr.h>
#include <AK/Time.h>
#include <AK/Utf16String.h>
#include <LibCore/Promise.h>
#include <LibGfx/Size.h>
#include <LibMedia/Track.h>
#include <LibMediaClient/Forward.h>
#include <LibMediaCodecs/CodecID.h>
#include <LibMediaCodecs/DecoderError.h>

namespace MediaClient {

// One track of media that is handed to a playback as it is produced, such as a MediaStreamTrack. Its media plays at a
// fixed delay after it was captured. It stays in the playback until RemotePlaybackManager::remove_media_source() takes
// it out.
class RemoteLiveSource : public RefCounted<RemoteLiveSource> {
public:
    // Audio is given as whole frames of interleaved 32-bit float samples in this format.
    static NonnullRefPtr<RemoteLiveSource> create_for_audio(RemotePlaybackManager&, u32 sample_rate, u8 channel_count, Utf16String const& label);
    static NonnullRefPtr<RemoteLiveSource> create_for_video(RemotePlaybackManager&, Utf16String const& label);
    ~RemoteLiveSource();

    u64 id() const { return m_id; }

    using AddedPromise = Core::Promise<Media::Track, Media::DecoderError>;
    // Settles once the playback has added the source's track, or has been unable to.
    AddedPromise& added() { return *m_added; }

    // The first frame of the audio was captured at the given time.
    void push_audio(MonotonicTime captured_at, ReadonlyBytes interleaved_samples);
    void push_video_frame(Media::CodecID, bool is_keyframe, MonotonicTime captured_at, ReadonlyBytes);
    // The track plays out what it has been given, and then has reached its end.
    void end();
    // A disabled video track shows black instead of what it is given, at the size of its pictures, which its keyframes
    // say, or which comes with this for a source that gives no frames while disabled.
    void set_enabled(bool, Optional<Gfx::IntSize> picture_size = {});

    // The video that the source is given can't be decoded until it includes a keyframe.
    Function<void()> on_keyframe_needed;

    void connection_lost(Badge<RemotePlaybackManager>);
    void removed(Badge<RemotePlaybackManager>);
    void track_added(Badge<RemotePlaybackManager>, Media::Track);
    void failed(Badge<RemotePlaybackManager>, Media::DecoderError);
    void keyframe_needed(Badge<RemotePlaybackManager>);

private:
    RemoteLiveSource(RefPtr<Client>, u64 session_id, u64 id);
    static NonnullRefPtr<RemoteLiveSource> create(RemotePlaybackManager&);

    bool can_send() const;

    RefPtr<Client> m_client;
    u64 m_session_id { 0 };
    u64 m_id { 0 };
    NonnullRefPtr<AddedPromise> m_added;
};

}
