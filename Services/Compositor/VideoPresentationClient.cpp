/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <Compositor/CompositorCoreRustFFI.h>
#include <Compositor/VideoPresentationClient.h>
#include <LibIPC/TransportHandle.h>
#include <LibIPC/TransportHandleFFI.h>

namespace Compositor {

static VideoSinkEffect video_sink_effect_from_ffi(RustFFI::FfiVideoPresentationEffectKind effect)
{
    switch (effect) {
    case RustFFI::FfiVideoPresentationEffectKind::PresentNeeded:
        return VideoSinkEffect::PresentNeeded;
    case RustFFI::FfiVideoPresentationEffectKind::FreshnessChanged:
        return VideoSinkEffect::FreshnessChanged;
    case RustFFI::FfiVideoPresentationEffectKind::SinkReady:
        break;
    }
    VERIFY_NOT_REACHED();
}

static RustFFI::FfiVideoSinkEffectReceiver effect_receiver_for(VideoPresentationSink::EffectHandler const& handler)
{
    return {
        .context = const_cast<VideoPresentationSink::EffectHandler*>(&handler),
        .receive = [](void* context, RustFFI::FfiVideoPresentationEffectKind effect) {
            (*static_cast<VideoPresentationSink::EffectHandler*>(context))(video_sink_effect_from_ffi(effect));
        },
    };
}

VideoPresentationSink::VideoPresentationSink(RustFFI::FfiVideoPresentationSink* sink)
    : m_sink(sink)
{
    VERIFY(m_sink);
}

VideoPresentationSink::~VideoPresentationSink()
{
    RustFFI::compositor_video_presentation_sink_destroy(m_sink);
}

bool VideoPresentationSink::is_ticking() const
{
    return RustFFI::compositor_video_presentation_sink_is_ticking(m_sink);
}

bool VideoPresentationSink::ticking_is_decided() const
{
    return RustFFI::compositor_video_presentation_sink_ticking_is_decided(m_sink);
}

bool VideoPresentationSink::frame_is_up_to_date() const
{
    return RustFFI::compositor_video_presentation_sink_frame_is_up_to_date(m_sink);
}

bool VideoPresentationSink::is_catching_up() const
{
    return RustFFI::compositor_video_presentation_sink_is_catching_up(m_sink);
}

Optional<RetainedVideoFrame> VideoPresentationSink::current_frame() const
{
    return RetainedVideoFrame::adopt(RustFFI::compositor_video_presentation_sink_current_frame(m_sink));
}

VideoSinkFrameCounts VideoPresentationSink::take_frame_counts()
{
    auto frame_counts = RustFFI::compositor_video_presentation_sink_take_frame_counts(m_sink);
    return { .presented = frame_counts.presented, .dropped = frame_counts.dropped };
}

VideoPresentationSink::UpdateResult VideoPresentationSink::update(MonotonicTime now, EffectHandler const& on_effect)
{
    auto result = RustFFI::compositor_video_presentation_sink_update(m_sink, now.nanoseconds(), effect_receiver_for(on_effect));
    return { .new_frame_available = result.new_frame_available, .may_require_updates = result.may_require_updates };
}

void VideoPresentationSink::catch_up_to_clock(EffectHandler const& on_effect)
{
    RustFFI::compositor_video_presentation_sink_catch_up_to_clock(m_sink, effect_receiver_for(on_effect));
}

VideoPresentationHost::VideoPresentationHost()
    : m_host(RustFFI::compositor_video_presentation_host_create())
{
}

VideoPresentationHost::~VideoPresentationHost()
{
    RustFFI::compositor_video_presentation_host_destroy(m_host);
}

VideoPresentationClient::VideoPresentationClient(SinkReadyHandler on_sink_ready, SinkEffectHandler on_sink_effect)
    : m_on_sink_ready(move(on_sink_ready))
    , m_on_sink_effect(move(on_sink_effect))
{
}

ErrorOr<NonnullOwnPtr<VideoPresentationClient>> VideoPresentationClient::create(VideoPresentationHost const& host, IPC::TransportHandle transport_handle, SinkReadyHandler on_sink_ready, SinkEffectHandler on_sink_effect)
{
    auto client = adopt_own(*new VideoPresentationClient(move(on_sink_ready), move(on_sink_effect)));
    RustFFI::FfiVideoPresentationEffectReceiver effect_receiver {
        .context = client.ptr(),
        .receive = [](void* context, RustFFI::FfiVideoPresentationEffect effect) {
            auto& client = *static_cast<VideoPresentationClient*>(context);
            Media::VideoSinkHandle handle { effect.handle };
            if (effect.kind == RustFFI::FfiVideoPresentationEffectKind::SinkReady) {
                client.m_on_sink_ready(handle, make<VideoPresentationSink>(effect.sink));
                return;
            }
            client.m_on_sink_effect(handle, video_sink_effect_from_ffi(effect.kind));
        },
    };
    TRY(transport_handle.hand_over_to_rust([&](LadybirdIPCTransportHandle ffi_handle) {
        client->m_client = RustFFI::compositor_video_presentation_client_create(&host.ffi_host(), ffi_handle, effect_receiver);
    }));
    if (!client->m_client)
        return Error::from_string_literal("Could not take up the video presentation channel's transport");
    return client;
}

VideoPresentationClient::~VideoPresentationClient()
{
    if (m_client)
        RustFFI::compositor_video_presentation_client_destroy(m_client);
}

ErrorOr<void> VideoPresentationClient::create_edge(Media::VideoSinkHandle handle)
{
    if (!RustFFI::compositor_video_presentation_client_create_edge(m_client, handle.value()))
        return Error::from_string_literal("Too many video edges");
    return {};
}

void VideoPresentationClient::release_edge(Media::VideoSinkHandle handle)
{
    RustFFI::compositor_video_presentation_client_release_edge(m_client, handle.value());
}

}
