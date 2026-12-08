/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Function.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <AK/Time.h>
#include <Compositor/VideoFrameView.h>
#include <LibIPC/Forward.h>
#include <LibMedia/VideoSinkHandle.h>

namespace Compositor {

namespace RustFFI {

struct FfiVideoPresentationClient;
struct FfiVideoPresentationHost;
struct FfiVideoPresentationSink;

}

struct VideoSinkFrameCounts {
    u64 presented { 0 };
    u64 dropped { 0 };

    bool is_zero() const { return presented == 0 && dropped == 0; }
};

enum class VideoSinkEffect : u8 {
    // The sink has a new frame to present, or needs its updates to be driven again.
    PresentNeeded,
    // The sink started or stopped ticking, catching up, or having an up-to-date frame.
    FreshnessChanged,
};

// The sink of an edge of a video presentation channel, which its owner ticks and draws. Its calls hand their effects to
// the handler once they are done with the sink, in the order the effects came about in.
class VideoPresentationSink {
    AK_MAKE_NONCOPYABLE(VideoPresentationSink);
    AK_MAKE_NONMOVABLE(VideoPresentationSink);

public:
    AK_ALLOC_WITH_KMALLOC;

    using EffectHandler = Function<void(VideoSinkEffect)>;

    explicit VideoPresentationSink(RustFFI::FfiVideoPresentationSink*);
    ~VideoPresentationSink();

    bool is_ticking() const;
    bool ticking_is_decided() const;
    // Whether the frame may change if it is ticked.
    bool frame_is_up_to_date() const;
    // A catch-up that waits for data keeps the last frame shown until the data arrives, so it is not waited for.
    bool is_catching_up() const;
    Optional<RetainedVideoFrame> current_frame() const;
    VideoSinkFrameCounts take_frame_counts();

    struct UpdateResult {
        bool new_frame_available { false };
        bool may_require_updates { false };
    };
    UpdateResult update(MonotonicTime now, EffectHandler const&);
    // Seeks the input to the clock's time if the current frame doesn't show it, whether or not the sink is ticking.
    void catch_up_to_clock(EffectHandler const&);

private:
    RustFFI::FfiVideoPresentationSink* m_sink { nullptr };
};

// What the video presentation clients of every WebContent share, which tells the frames of their edges apart.
class VideoPresentationHost {
    AK_MAKE_NONCOPYABLE(VideoPresentationHost);
    AK_MAKE_NONMOVABLE(VideoPresentationHost);

public:
    AK_ALLOC_WITH_KMALLOC;

    // Made and used on the thread that runs the event loop.
    VideoPresentationHost();
    ~VideoPresentationHost();

    RustFFI::FfiVideoPresentationHost const& ffi_host() const { return *m_host; }

private:
    RustFFI::FfiVideoPresentationHost* m_host { nullptr };
};

// The presentation-client end of a WebContent's video presentation channel. It asks the producer-server to create an
// edge for each video sink, and hands over the sink of each edge once the edge is ready. The handlers are called from
// the event loop, after the client is done with what made the effects, in the order the effects came about in.
class VideoPresentationClient {
    AK_MAKE_NONCOPYABLE(VideoPresentationClient);
    AK_MAKE_NONMOVABLE(VideoPresentationClient);

public:
    AK_ALLOC_WITH_KMALLOC;

    using SinkReadyHandler = Function<void(Media::VideoSinkHandle, NonnullOwnPtr<VideoPresentationSink>)>;
    using SinkEffectHandler = Function<void(Media::VideoSinkHandle, VideoSinkEffect)>;

    static ErrorOr<NonnullOwnPtr<VideoPresentationClient>> create(VideoPresentationHost const&, IPC::TransportHandle, SinkReadyHandler, SinkEffectHandler);
    ~VideoPresentationClient();

    // Fails for a client with as many edges as it may have.
    ErrorOr<void> create_edge(Media::VideoSinkHandle);
    void release_edge(Media::VideoSinkHandle);

private:
    VideoPresentationClient(SinkReadyHandler, SinkEffectHandler);

    RustFFI::FfiVideoPresentationClient* m_client { nullptr };
    SinkReadyHandler m_on_sink_ready;
    SinkEffectHandler m_on_sink_effect;
};

}
