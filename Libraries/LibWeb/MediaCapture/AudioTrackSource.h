/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullRefPtr.h>
#include <AK/OwnPtr.h>
#include <AK/RefCounted.h>
#include <AK/RefPtr.h>
#include <AK/Vector.h>
#include <AK/WeakPtr.h>

namespace MediaClient {

class RemoteLiveAudioSource;

}

namespace Web::MediaCapture {

struct AudioDeliveryState;
class AudioFrameFanout;
struct AudioFrameSink;

// One sink on the track, however many playbacks and senders use it in the MediaServer.
class AudioTrackSource final
    : public RefCounted<AudioTrackSource>
    , public Weakable<AudioTrackSource> {
public:
    class Subscription {
        AK_MAKE_NONCOPYABLE(Subscription);
        AK_MAKE_NONMOVABLE(Subscription);
        AK_ALLOC_WITH_KMALLOC;

    public:
        Subscription(AudioTrackSource&, Function<void(MediaClient::RemoteLiveAudioSource const&)>);
        ~Subscription();

    private:
        friend class AudioTrackSource;
        NonnullRefPtr<AudioTrackSource> m_source;
        Function<void(MediaClient::RemoteLiveAudioSource const&)> m_on_subscribe;
    };

    explicit AudioTrackSource(AudioFrameFanout&);
    ~AudioTrackSource();

private:
    void ensure_remote_source(Subscription* joining = nullptr);
    void set_remote_source(OwnPtr<MediaClient::RemoteLiveAudioSource>);

    NonnullRefPtr<AudioFrameFanout> m_fanout;
    Vector<Subscription*> m_subscriptions;
    NonnullRefPtr<AudioFrameSink> m_sink;
    NonnullRefPtr<AudioDeliveryState> m_delivery_state;
    OwnPtr<MediaClient::RemoteLiveAudioSource> m_remote_source;
};

}
