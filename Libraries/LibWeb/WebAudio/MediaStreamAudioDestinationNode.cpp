/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AtomicRefCounted.h>
#include <LibAudio/SpscAudioFrameRing.h>
#include <LibCore/EventLoop.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/MediaCapture/MediaStreamTrack.h>
#include <LibWeb/WebAudio/RustFFI.h>

namespace Web::WebAudio {

struct MediaStreamDestinationSharedState final : public AtomicRefCounted<MediaStreamDestinationSharedState> {
    explicit MediaStreamDestinationSharedState(NonnullRefPtr<Audio::SpscAudioFrameRing> ring)
        : ring(move(ring))
    {
    }

    NonnullRefPtr<Audio::SpscAudioFrameRing> ring;

    // Only the control thread invokes or clears this callback.
    Function<void()> drain;
};

struct DestinationCallbackService : AtomicRefCounted<DestinationCallbackService> {
    DestinationCallbackService(NonnullRefPtr<MediaStreamDestinationSharedState> state, Core::EventLoop& loop)
        : shared_state(move(state))
        , event_loop(loop)
    {
    }
    NonnullRefPtr<MediaStreamDestinationSharedState> shared_state;
    Core::EventLoop& event_loop;
};

static void* create_render_node(u64 node_id, size_t quantum_size, size_t channel_count, NonnullRefPtr<MediaStreamDestinationSharedState> shared_state, Core::EventLoop& event_loop)
{
    auto service = adopt_ref(*new DestinationCallbackService(shared_state, event_loop));
    RustFFI::PipeCallbacks callbacks {
        { service.ptr(), [](void* service) { static_cast<DestinationCallbackService*>(service)->ref(); }, [](void* service) { static_cast<DestinationCallbackService*>(service)->unref(); } },
        [](void* service, void* task, void (*invoke)(void*)) {
            static_cast<DestinationCallbackService*>(service)->event_loop.deferred_invoke([task, invoke] { invoke(task); });
        },
        [](void* service) {
            auto& shared_state = *static_cast<DestinationCallbackService*>(service)->shared_state;
            if (shared_state.drain)
                shared_state.drain();
        },
    };
    return RustFFI::web_audio_node_create_media_stream_destination(node_id, quantum_size, channel_count,
        { shared_state->ring.ptr(), [](void* ring) { static_cast<Audio::SpscAudioFrameRing*>(ring)->ref(); }, [](void* ring) { static_cast<Audio::SpscAudioFrameRing*>(ring)->unref(); } },
        {
            [](void* ring) { return static_cast<Audio::SpscAudioFrameRing*>(ring)->channel_count(); },
            [](void* ring) { return static_cast<Audio::SpscAudioFrameRing*>(ring)->frames_available(); },
            [](void* ring) { return static_cast<Audio::SpscAudioFrameRing*>(ring)->frames_free(); },
            [](void* ring, Span<float> samples) { return static_cast<Audio::SpscAudioFrameRing*>(ring)->try_pop(samples); },
            [](void* ring, ReadonlySpan<float> samples) { return static_cast<Audio::SpscAudioFrameRing*>(ring)->try_push(samples); },
        },
        callbacks);
}

extern "C" MediaCapture::MediaStreamTrack* web_audio_media_destination_create_track();
extern "C" RustFFI::FfiSharedCppObject web_audio_media_destination_create_state(MediaCapture::MediaStreamTrack*, u64, u32, u32, void**);
extern "C" void web_audio_media_destination_clear_drain(MediaStreamDestinationSharedState*);
MediaCapture::MediaStreamTrack* web_audio_media_destination_create_track()
{
    return MediaCapture::MediaStreamTrack::create(Bindings::MediaStreamTrackKind::Audio, "MediaStreamAudioDestinationNode"_utf16).ptr();
}
RustFFI::FfiSharedCppObject web_audio_media_destination_create_state(MediaCapture::MediaStreamTrack* track, u64 node_id, u32 channel_count, u32 sample_rate, void** render_node)
{
    // Advertise the delivery format in the track's settings so downstream consumers (e.g. a
    // MediaStreamAudioSourceNode built on this track) can size their pipelines for it.
    // FIXME: Changing the node's channelCount after construction should change the track's
    //        channel count as well; the ring's layout is currently fixed at creation.
    MediaCapture::MediaTrackSettings settings;
    settings.sample_rate = sample_rate;
    settings.channel_count = channel_count;
    track->set_settings(move(settings));

    // The renderer produces audio in bursts of up to ~100 ms (its device buffer target), and
    // the control thread drains on a deferred-invoke cadence after each burst; 8192 frames
    // (~170 ms at 48 kHz) absorb a full burst plus scheduling jitter.
    static constexpr size_t ring_capacity_in_frames = 8192;
    auto ring = adopt_ref(*new Audio::SpscAudioFrameRing(ring_capacity_in_frames, channel_count));
    auto shared_state = adopt_ref(*new MediaStreamDestinationSharedState(move(ring)));

    // The drain callback runs (and is later cleared) exclusively on the control thread; it is
    // the only place a GC root crosses into the shared state, so the render thread never
    // touches GC-managed memory.
    shared_state->drain = [track = GC::make_root(*track), ring = shared_state->ring, sample_rate, chunk = Vector<float>(), next_captured_at = Optional<MonotonicTime>()]() mutable {
        // The render thread doesn't say when it rendered what is in the ring, and renders ahead in bursts. So the audio
        // is timed on from when it was first drained, by how much of it there has been, and timed anew when it gets
        // further ahead of now than a burst would take it. Rendering ahead never puts the audio behind, so audio that
        // falls behind after a pause in rendering is timed anew soon, before live playback would drop it as late.
        static constexpr auto maximum_lead = AK::Duration::from_milliseconds(250);
        static constexpr auto maximum_lag = AK::Duration::from_milliseconds(50);
        auto now = MonotonicTime::now();
        auto rendered_by_now = now - AK::Duration::from_time_units(static_cast<i64>(ring->frames_available()), 1, sample_rate);
        if (!next_captured_at.has_value() || next_captured_at.value() > now + maximum_lead || rendered_by_now - next_captured_at.value() > maximum_lag)
            next_captured_at = rendered_by_now;

        // Forward the rendered audio to the track in render-quantum-sized chunks — the
        // granularity real-time consumers pace themselves against.
        auto channel_count = ring->channel_count();
        chunk.resize(128 * channel_count);
        while (true) {
            auto frame_count = ring->try_pop(chunk);
            if (frame_count == 0)
                break;
            track->deliver_audio_frames(chunk.data(), frame_count, static_cast<u8>(channel_count), sample_rate, next_captured_at.value());
            next_captured_at = next_captured_at.value() + AK::Duration::from_time_units(static_cast<i64>(frame_count), 1, sample_rate);
        }
    };

    *render_node = create_render_node(node_id, 128, channel_count, shared_state, Core::EventLoop::current());
    return { &shared_state.leak_ref(), [](void* state) { static_cast<MediaStreamDestinationSharedState*>(state)->ref(); }, [](void* state) { static_cast<MediaStreamDestinationSharedState*>(state)->unref(); } };
}
void web_audio_media_destination_clear_drain(MediaStreamDestinationSharedState* state) { state->drain = nullptr; }

}
