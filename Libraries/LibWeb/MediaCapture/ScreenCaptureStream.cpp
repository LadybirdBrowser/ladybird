/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteString.h>
#include <AK/NeverDestroyed.h>
#include <AK/WeakPtr.h>
#include <LibIPC/TransportHandleFFI.h>
#include <LibWeb/MediaCapture/ScreenCaptureStream.h>

namespace Web::MediaCapture {

namespace RustFFI = ScreenCapture::RustFFI;

static_assert(to_underlying(RustFFI::FfiSurfaceKind::Monitor) == to_underlying(ScreenCapture::SurfaceKind::Monitor));
static_assert(to_underlying(RustFFI::FfiSurfaceKind::Window) == to_underlying(ScreenCapture::SurfaceKind::Window));
static_assert(to_underlying(RustFFI::FfiOpenFailure::SessionEnded) == to_underlying(ScreenCaptureStream::OpenFailure::SessionEnded));
static_assert(to_underlying(RustFFI::FfiOpenFailure::TooManyStreams) == to_underlying(ScreenCaptureStream::OpenFailure::TooManyStreams));
static_assert(to_underlying(RustFFI::FfiOpenFailure::Failed) == to_underlying(ScreenCaptureStream::OpenFailure::Failed));
static_assert(to_underlying(RustFFI::FfiOpenFailure::ServerGone) == to_underlying(ScreenCaptureStream::OpenFailure::ServerGone));

// A connection serves the thread that made it.
static thread_local NeverDestroyed<ScreenCaptureStream::TransportFactory> s_transport_factory;

void ScreenCaptureStream::set_transport_factory(TransportFactory factory)
{
    *s_transport_factory = move(factory);
}

ErrorOr<void> ScreenCaptureStream::hand_transport_to_rust(Function<void(LadybirdIPCTransportHandle)> const& hand_over)
{
    if (!*s_transport_factory)
        return Error::from_string_literal("No screen capture server transport factory is installed");
    auto handle = TRY((*s_transport_factory)());
    return handle.hand_over_to_rust(hand_over);
}

static RustFFI::FfiStreamConfiguration configuration_to_ffi(ScreenCapture::StreamConfiguration const& configuration)
{
    return {
        .has_max_width = configuration.max_width.has_value(),
        .max_width = configuration.max_width.value_or(0),
        .has_max_height = configuration.max_height.has_value(),
        .max_height = configuration.max_height.value_or(0),
        .has_max_frame_rate = configuration.max_frame_rate.has_value(),
        .max_frame_rate = configuration.max_frame_rate.value_or(0),
        .show_cursor = configuration.show_cursor,
    };
}

// NB: The callbacks hold the stream while they run, as the holder of the stream may let go of it from one.
struct WeakStream {
    AK_ALLOC_WITH_KMALLOC;

    WeakPtr<ScreenCaptureStream> stream;
};

ErrorOr<NonnullRefPtr<ScreenCaptureStream>> ScreenCaptureStream::open(u64 session_id, ScreenCapture::StreamConfiguration const& configuration)
{
    auto stream = adopt_ref(*new ScreenCaptureStream);
    RustFFI::FfiStreamEvents events {
        .context = new WeakStream { stream->make_weak_ptr() },
        .opened = [](void* context, RustFFI::FfiSurfaceKind kind, double frame_rate) {
            if (auto stream = static_cast<WeakStream*>(context)->stream.strong_ref(); stream && stream->on_opened)
                stream->on_opened(static_cast<ScreenCapture::SurfaceKind>(kind), frame_rate); },
        .open_failed = [](void* context, RustFFI::FfiOpenFailure failure) {
            if (auto stream = static_cast<WeakStream*>(context)->stream.strong_ref(); stream && stream->on_open_failed)
                stream->on_open_failed(static_cast<OpenFailure>(failure)); },
        // NB: The client takes no size beyond the limits of a video frame, which fit an int.
        .size_changed = [](void* context, u32 width, u32 height) {
            if (auto stream = static_cast<WeakStream*>(context)->stream.strong_ref(); stream && stream->on_size_changed)
                stream->on_size_changed({ static_cast<int>(width), static_cast<int>(height) }); },
        .muted_changed = [](void* context, bool muted) {
            if (auto stream = static_cast<WeakStream*>(context)->stream.strong_ref(); stream && stream->on_muted_changed)
                stream->on_muted_changed(muted); },
        .ended = [](void* context) {
            if (auto stream = static_cast<WeakStream*>(context)->stream.strong_ref(); stream && stream->on_ended)
                stream->on_ended(); },
        .destroy = [](void* context) { delete static_cast<WeakStream*>(context); },
    };
    stream->m_stream = RustFFI::screen_capture_stream_open(session_id, configuration_to_ffi(configuration), events);
    if (!stream->m_stream)
        return Error::from_string_literal("The screen capture server would not take the stream configuration");
    return stream;
}

ScreenCaptureStream::~ScreenCaptureStream()
{
    revoke_weak_ptrs();
    if (m_stream)
        RustFFI::screen_capture_stream_release(m_stream);
}

void ScreenCaptureStream::close()
{
    RustFFI::screen_capture_stream_close(m_stream);
}

ErrorOr<void> ScreenCaptureStream::attach_reader(IPC::ChannelEnd<PictureFeedServerEndpoint> reader)
{
    return reader.handle().hand_over_to_rust([this](LadybirdIPCTransportHandle handle) {
        RustFFI::screen_capture_stream_attach_reader(m_stream, handle);
    });
}

}

void ScreenCapture::RustFFI::screen_capture_client_request_transport(void* receiver, void (*receive)(void* receiver, LadybirdIPCTransportHandle handle), void (*fail)(void* receiver, ReadonlyBytes error))
{
    auto result = Web::MediaCapture::ScreenCaptureStream::hand_transport_to_rust([&](LadybirdIPCTransportHandle handle) {
        receive(receiver, handle);
    });
    if (result.is_error()) {
        auto description = ByteString::formatted("{}", result.error());
        fail(receiver, description.bytes());
    }
}
