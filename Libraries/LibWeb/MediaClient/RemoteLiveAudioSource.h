/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Span.h>
#include <AK/Time.h>
#include <LibWeb/MediaClient/Forward.h>

namespace MediaClient {

class RemoteLiveAudioSource {
    AK_MAKE_NONCOPYABLE(RemoteLiveAudioSource);
    AK_MAKE_NONMOVABLE(RemoteLiveAudioSource);
    AK_ALLOC_WITH_KMALLOC;

public:
    static NonnullOwnPtr<RemoteLiveAudioSource> create(Client const&, Function<void()> on_connection_lost);
    ~RemoteLiveAudioSource();

    RustFFI::RemoteLiveAudioSource const& rust_source() const { return *m_source; }
    void add_samples(MonotonicTime captured_at, AK::Duration start_time, u32 sample_rate, u8 channel_count, ReadonlyBytes);

private:
    explicit RemoteLiveAudioSource(RustFFI::RemoteLiveAudioSource const*);

    RustFFI::RemoteLiveAudioSource const* m_source;
};

}
