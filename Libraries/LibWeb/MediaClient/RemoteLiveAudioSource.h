/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/OwnPtr.h>
#include <AK/Span.h>
#include <AK/Time.h>
#include <LibWeb/MediaClient/Forward.h>

namespace MediaClient {

// Takes the samples of a live audio source to the MediaServer, from any thread.
class LiveAudioFeed {
    AK_MAKE_NONCOPYABLE(LiveAudioFeed);
    AK_MAKE_NONMOVABLE(LiveAudioFeed);
    AK_ALLOC_WITH_KMALLOC;

public:
    ~LiveAudioFeed();

    void add_samples(MonotonicTime captured_at, AK::Duration start_time, u32 sample_rate, u8 channel_count, ReadonlyBytes);

private:
    friend class RemoteLiveAudioSource;
    explicit LiveAudioFeed(RustFFI::LiveAudioFeed const*);

    RustFFI::LiveAudioFeed const* m_feed;
};

class RemoteLiveAudioSource {
    AK_MAKE_NONCOPYABLE(RemoteLiveAudioSource);
    AK_MAKE_NONMOVABLE(RemoteLiveAudioSource);
    AK_ALLOC_WITH_KMALLOC;

public:
    static OwnPtr<RemoteLiveAudioSource> create(Client const&, Function<void()> on_connection_lost);
    ~RemoteLiveAudioSource();

    RustFFI::RemoteLiveAudioSource const& rust_source() const { return *m_source; }
    NonnullOwnPtr<LiveAudioFeed> acquire_feed() const;

private:
    explicit RemoteLiveAudioSource(RustFFI::RemoteLiveAudioSource const*);

    RustFFI::RemoteLiveAudioSource const* m_source;
};

}
