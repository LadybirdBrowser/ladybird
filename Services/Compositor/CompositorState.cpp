/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonValue.h>
#include <AK/Math.h>
#include <AK/Random.h>
#include <AK/StdLibExtras.h>
#include <AK/TemporaryChange.h>
#include <AK/kmalloc.h>
#include <Compositor/BackingStoreFactory.h>
#include <Compositor/Canvas2DCommandPlayer.h>
#include <Compositor/CanvasHost.h>
#include <Compositor/CompositorState.h>
#include <Compositor/ConnectionFromPresentation.h>
#include <Compositor/ConnectionFromWebContent.h>
#include <Compositor/GlyphMasks.h>
#include <Compositor/OpenGLContext.h>
#include <Compositor/SkiaUtils.h>
#include <Compositor/VideoFrameSkia.h>
#include <LibCompositing/CanvasColorSpace.h>
#include <LibCompositing/DisplayList/DisplayListCommand.h>
#include <LibCompositing/DisplayList/RegisteredImageFrames.h>
#include <LibCompositing/RustFFI.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibCore/Environment.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Notifier.h>
#include <LibCore/Platform/ThreadQoS.h>
#include <LibCore/StatsLog.h>
#include <LibCore/System.h>
#include <LibCore/Timer.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/ColorSpace.h>
#include <LibGfx/ExportFormat.h>
#include <LibIPC/Message.h>
#include <LibIPC/RawAttachment.h>
#include <LibMedia/Sinks/DisplayingVideoSink.h>
#include <LibMediaCodecs/VideoFrame.h>
#include <LibMediaCodecs/VideoSurface.h>
#include <LibWebCommon/Page/Screenshot.h>
#include <core/SkCanvas.h>
#include <core/SkImage.h>
#include <core/SkSurface.h>

#ifdef USE_DIRECTX
#    include <LibGfx/Direct3DContext.h>
#    include <gpu/ganesh/GrDirectContext.h>
#endif

#ifdef AK_OS_MACOS
#    include <LibGfx/VideoSurfaceImage.h>
#endif

namespace Compositor {

static constexpr int gpu_completion_check_interval_ms = 1;

static_assert(IsTriviallyCopyable<Gfx::IntRect>);
static_assert(IsTriviallyCopyable<Gfx::IntSize>);
static_assert(IsTriviallyCopyable<Gfx::FloatPoint>);
static_assert(IsTriviallyCopyable<Gfx::FloatRect>);
static_assert(IsTriviallyCopyable<Gfx::Color>);
static_assert(IsTriviallyCopyable<ReadonlyBytes>);

static i64 now_nanoseconds()
{
    return MonotonicTime::now().nanoseconds();
}

// Any thread may schedule a wake, and the last reference may go on any thread. The state clears it on its way out, so a
// wake that runs later finds nothing to resume.
class CompositorState::ClientWorkQueueWake final : public AtomicRefCounted<ClientWorkQueueWake> {
    AK_ALLOC_WITH_KMALLOC;

public:
    explicit ClientWorkQueueWake(CompositorState& state)
        : m_state(&state)
    {
    }

    void clear() { m_state = nullptr; }

    RustFFI::FfiClientWorkQueueHost to_ffi_with_one_reference()
    {
        ref();
        return {
            .wake = { .object = this, .destroy = [](void* wake) { static_cast<ClientWorkQueueWake*>(wake)->unref(); } },
            .wake_client = [](void* wake, u64 client) {
                auto& object = *static_cast<ClientWorkQueueWake*>(wake);
                object.schedule(WebContentClientId { client }, [](CompositorState&, ConnectionFromWebContent& connection) {
                    connection.resume_after_preparing_message();
                }); },
            .stack_preparation_completed = [](void* wake, u64 client, u64 context) {
                auto& object = *static_cast<ClientWorkQueueWake*>(wake);
                object.schedule(WebContentClientId { client }, [client, context](CompositorState& state, ConnectionFromWebContent&) {
                    RustFFI::compositor_core_stack_preparation_completed(state.m_core, client, context, now_nanoseconds());
                }); },
            .worker_started = [] {
                if (auto result = Core::Platform::set_current_thread_qos(Core::Platform::ThreadQoS::UserInitiated); result.is_error())
                    warnln("Could not set the QoS of a compositor client worker: {}", result.error()); },
        };
    }

private:
    void schedule(WebContentClientId client, auto callback)
    {
        m_event_loop->deferred_invoke([wake = NonnullRefPtr { *this }, client, callback = move(callback)] {
            auto* state = wake->m_state;
            if (!state)
                return;
            if (auto* connection = state->web_content_client_if_present(client))
                callback(*state, *connection);
        });
    }

    // Only the event loop thread reads or clears this pointer.
    CompositorState* m_state;
    NonnullRefPtr<Core::WeakEventLoopReference> const m_event_loop { Core::EventLoop::current_weak() };
};

NonnullRefPtr<CompositorState> CompositorState::create(RefPtr<Gfx::SkiaBackendContext> skia_backend_context, RustFFI::RendererGpuDevice const* renderer_gpu_device, bool scrollbars_always_shown)
{
    return adopt_ref(*new CompositorState(move(skia_backend_context), renderer_gpu_device, scrollbars_always_shown));
}

CompositorState::CompositorState(RefPtr<Gfx::SkiaBackendContext> skia_backend_context, RustFFI::RendererGpuDevice const* renderer_gpu_device, bool scrollbars_always_shown)
    : m_skia_backend_context(move(skia_backend_context))
    , m_renderer_gpu_device(renderer_gpu_device)
    , m_client_work_queue_wake(make_ref_counted<ClientWorkQueueWake>(*this))
    , m_core(RustFFI::compositor_core_create(core_host(*this), raster_host(*this), m_client_work_queue_wake->to_ffi_with_one_reference(), scrollbars_always_shown, gpu_backend(m_skia_backend_context), renderer_gpu_device))
{
#ifdef USE_DIRECTX
    // With wgpu painting, the fence is signaled on the queue of the renderer, which submits the work of the frames shown from its textures.
    RefPtr<Gfx::Direct3DContext> direct3d_context = m_skia_backend_context ? &m_skia_backend_context->direct3d_context() : direct3d_context_of_renderer_device();
    if (direct3d_context) {
        auto fence = Direct3DCompletionFence::create(direct3d_context.release_nonnull(), [this] {
            check_gpu_completions();
        });
        if (fence.is_error())
            dbgln("Compositor: Polling for finished GPU work, as there is no fence to tell of it: {}", fence.error());
        else
            m_gpu_completion_fence = fence.release_value();
    }
#endif
}

RustFFI::GpuBackend CompositorState::gpu_backend([[maybe_unused]] RefPtr<Gfx::SkiaBackendContext> const& skia_backend_context)
{
    RustFFI::GpuBackend backend {
        .has_gpu = skia_backend_context != nullptr || makes_shared_gpu_backing_stores_on_renderer_device(),
        .shared_stores_need_the_same_adapter = false,
        .adapter_luid = 0,
    };
#ifdef USE_DIRECTX
    backend.shared_stores_need_the_same_adapter = true;
    if (skia_backend_context)
        backend.adapter_luid = skia_backend_context->direct3d_context().adapter_luid();
    else if (auto* renderer_direct3d_context = direct3d_context_of_renderer_device())
        backend.adapter_luid = renderer_direct3d_context->adapter_luid();
#endif
    return backend;
}

static bool prepares_web_content_message(i32 message_id)
{
    return RustFFI::compositor_core_prepares_web_content_message(message_id);
}

IPC::RawMessage::OutcomeInRust CompositorState::handle_message_from_web_content(WebContentClientId client_id, IPC::RawMessage& message)
{
    bool prepared = prepares_web_content_message(message.message_id());
    return message.hand_to_rust([&](IPC::FfiRawMessage raw_message) {
        if (prepared)
            RustFFI::compositor_core_commit_web_content_message(m_core, client_id.value(), raw_message, now_nanoseconds());
        else
            RustFFI::compositor_core_handle_web_content_message(m_core, client_id.value(), raw_message, now_nanoseconds());
    });
}

void CompositorState::prepare_message_from_web_content(WebContentClientId client_id, IPC::RawMessage& message)
{
    if (!prepares_web_content_message(message.message_id()))
        return;
    message.release_payload([&](IPC::FfiReceivedMessageBytes bytes, ReadonlySpan<IPC::RawAttachment> attachments) {
        RustFFI::compositor_core_prepare_web_content_message(m_core, client_id.value(), bytes, attachments);
    });
}

bool CompositorState::is_web_content_message_ready(WebContentClientId client_id, i32 message_id) const
{
    return !prepares_web_content_message(message_id)
        || RustFFI::compositor_core_has_prepared_web_content_message(m_core, client_id.value());
}

IPC::RawMessage::OutcomeInRust CompositorState::handle_message_from_presentation(PresentationId presentation_id, IPC::RawMessage& message)
{
    return message.hand_to_rust([&](IPC::FfiRawMessage raw_message) {
        RustFFI::compositor_core_handle_presentation_message(m_core, presentation_id.value(), raw_message, now_nanoseconds());
    });
}

IPC::RawMessage::OutcomeInRust CompositorState::handle_message_from_control(IPC::RawMessage& message)
{
    return message.hand_to_rust([&](IPC::FfiRawMessage raw_message) {
        RustFFI::compositor_core_handle_control_message(m_core, raw_message, now_nanoseconds());
    });
}

IPC::RawMessage::OutcomeInRust CompositorState::handle_message_from_render_clock(WebContentClientId client_id, IPC::RawMessage& message)
{
    return message.hand_to_rust([&](IPC::FfiRawMessage raw_message) {
        RustFFI::compositor_core_handle_render_clock_message(m_core, client_id.value(), raw_message, now_nanoseconds());
    });
}

CompositorState::PresentedContext::PresentedContext(ConnectionFromWebContent& web_content_client, OwnedCanvasSurfaces canvas_surfaces)
    : web_content_client(web_content_client)
    , raster_targets(canvas_surfaces)
{
}

CompositorState::~CompositorState()
{
#ifdef USE_DIRECTX
    m_gpu_completion_fence = nullptr;
#endif
    if (m_gpu_completion_timer) {
        m_gpu_completion_timer->on_timeout = {};
        m_gpu_completion_timer->stop();
    }
    m_client_work_queue_wake->clear();
    RustFFI::compositor_core_destroy(m_core);
}

WebContentClientId CompositorState::register_web_content_client(ConnectionFromWebContent& client)
{
    WebContentClientId client_id { m_next_web_content_client_id++ };
    m_web_content_clients.set(client_id, &client);
    RustFFI::compositor_core_register_web_content_client(m_core, client_id.value());
    return client_id;
}

ConnectionFromWebContent* CompositorState::web_content_client_if_present(WebContentClientId client_id) const
{
    return m_web_content_clients.get(client_id).value_or(nullptr);
}

ConnectionFromPresentation* CompositorState::presentation_if_present(PresentationId presentation_id) const
{
    return m_presentations_by_id.get(presentation_id).value_or(nullptr);
}

PresentationId CompositorState::register_presentation(ConnectionFromPresentation& presentation, RustFFI::FfiPresentationCapabilities const& capabilities)
{
    PresentationId presentation_id { m_next_presentation_id++ };
    m_presentations_by_id.set(presentation_id, &presentation);
    RustFFI::compositor_core_register_presentation(m_core, presentation_id.value(), &capabilities);
    return presentation_id;
}

void CompositorState::unregister_presentation(ConnectionFromPresentation& presentation)
{
    RustFFI::compositor_core_unregister_presentation(m_core, presentation.presentation_id().value(), now_nanoseconds());
    m_presentations_by_id.remove(presentation.presentation_id());
}

ConnectionFromPresentation* CompositorState::presentation_for_context(Web::CompositorContextId context_id) const
{
    u64 presentation_id = 0;
    if (!RustFFI::compositor_core_bound_presentation(m_core, context_id.value(), &presentation_id))
        return nullptr;
    return presentation_if_present(PresentationId { presentation_id });
}

CompositorState::ContextOwnerCheckResult CompositorState::check_context_owner(Web::CompositorContextId context_id, WebContentClientId client)
{
    return RustFFI::compositor_core_check_context_owner(m_core, context_id.value(), client.value());
}

void CompositorState::destroy_contexts_for_web_content_client(ConnectionFromWebContent& client)
{
    RustFFI::compositor_core_forget_web_content_client(m_core, client.web_content_client_id().value());
    Vector<Web::CompositorContextId> context_ids;
    for (auto& context : m_presented_contexts) {
        if (context.value->web_content_client.web_content_client_id() == client.web_content_client_id())
            context_ids.append(context.key);
    }

    for (auto context_id : context_ids) {
        destroy_context(context_id);
    }

    m_video_sink_states.remove(&client);
    m_animated_images.remove(&client);
    m_staged_rasterizations.remove(client.web_content_client_id());

    m_placeholder_canvases.remove_all_matching([&](auto canvas_id, auto const& placeholder) {
        if (placeholder.owner != &client)
            return false;
        m_canvas_surface_registry.remove_canvas_surface(canvas_id);
        return true;
    });

    // A process that goes away paints nothing more, and is told of nothing, so the screenshots of its contexts fail.
    m_screenshot_preparations.remove_all_matching([&](auto, auto const& preparation) {
        return preparation.requester == client.web_content_client_id();
    });
    Vector<Compositing::ScreenshotRequestId> failed_screenshots;
    for (auto const& [request_id, screenshot_client] : m_requested_screenshots) {
        if (screenshot_client == client.web_content_client_id())
            failed_screenshots.append(request_id);
    }
    for (auto const& [_, screenshot] : m_pending_screenshots) {
        if (screenshot.frame.client == client.web_content_client_id())
            failed_screenshots.append(screenshot.frame.request_id);
    }
    Vector<u64> preparations_awaiting_client;
    for (auto& [preparation_id, preparation] : m_screenshot_preparations) {
        if (preparation.awaited_painters.remove(client.web_content_client_id()))
            preparations_awaiting_client.append(preparation_id);
    }
    m_web_content_clients.remove(client.web_content_client_id());
    for (auto request_id : failed_screenshots)
        cancel_screenshot(request_id);
    for (auto preparation_id : preparations_awaiting_client)
        finish_screenshot_preparation_if_done(preparation_id);
    paint_screenshots_whose_sinks_have_caught_up();
}

CompositorState::PlaceholderCanvasAllocation CompositorState::allocate_placeholder_canvas(ConnectionFromWebContent& client)
{
    auto canvas_id = m_canvas_surface_registry.allocate_canvas_id();
    auto secret = get_random<u64>();
    m_placeholder_canvases.set(canvas_id, { .owner = &client, .secret = secret, .presented_surfaces = {}, .surface = nullptr, .size = {}, .origin_clean = true });
    return { canvas_id, secret };
}

void CompositorState::release_placeholder_canvas(ConnectionFromWebContent& client, Compositing::CanvasId canvas_id)
{
    auto it = m_placeholder_canvases.find(canvas_id);
    if (it == m_placeholder_canvases.end() || it->value.owner != &client)
        return;
    m_placeholder_canvases.remove(it);
    m_canvas_surface_registry.remove_canvas_surface(canvas_id);
    RustFFI::compositor_core_canvas_was_destroyed(m_core, client.web_content_client_id().value(), canvas_id.value());
}

void CompositorState::commit_placeholder_canvas(Compositing::CanvasId canvas_id, u64 secret, RefPtr<Gfx::PaintingSurface> source_surface, Gfx::IntSize size, bool origin_clean)
{
    auto it = m_placeholder_canvases.find(canvas_id);
    if (it == m_placeholder_canvases.end() || it->value.secret != secret)
        return;

    auto& placeholder = it->value;
    if (source_surface) {
        auto presented_surface_or_error = placeholder.presented_surfaces.surface_for_next_content(source_surface->size(), m_skia_backend_context);
        if (presented_surface_or_error.is_error()) {
            dbgln("Unable to commit a placeholder canvas: {}", presented_surface_or_error.error());
            return;
        }
        auto presented_surface = presented_surface_or_error.release_value();
        presented_surface->painting_surface().copy_from_surface(*source_surface);
        placeholder.surface = presented_surface->painting_surface();
        m_canvas_surface_registry.set_canvas_surface(placeholder.owner->canvas_surface_owner_id(), canvas_id, *presented_surface);
    } else {
        placeholder.surface = nullptr;
        m_canvas_surface_registry.remove_canvas_surface(canvas_id);
    }
    RustFFI::compositor_core_canvas_content_changed(m_core, placeholder.owner->web_content_client_id().value(), canvas_id.value(), now_nanoseconds());

    if (placeholder.size == size && placeholder.origin_clean == origin_clean)
        return;
    placeholder.size = size;
    placeholder.origin_clean = origin_clean;
    placeholder.owner->async_placeholder_canvas_committed(canvas_id, size, origin_clean);
}

CompositorState::PlaceholderCanvasPixels CompositorState::read_placeholder_canvas_pixels(ConnectionFromWebContent& client, Compositing::CanvasId canvas_id, Gfx::IntRect rect)
{
    auto it = m_placeholder_canvases.find(canvas_id);
    if (it == m_placeholder_canvases.end() || it->value.owner != &client)
        return {};
    auto& placeholder = it->value;
    if (!placeholder.surface)
        return { .pixels = {}, .origin_clean = placeholder.origin_clean };
    return { .pixels = CanvasHost::read_back_surface(*placeholder.surface, rect), .origin_clean = placeholder.origin_clean };
}

void CompositorState::create_context(Web::CompositorContextId context_id, Optional<u64> page_id, ConnectionFromWebContent& web_content_client)
{
    m_presented_contexts.ensure(context_id, [&] {
        return make<PresentedContext>(web_content_client, OwnedCanvasSurfaces { m_canvas_surface_registry, web_content_client.canvas_surface_owner_id() });
    });
    RustFFI::compositor_core_create_context(m_core, context_id.value(), page_id.has_value(), page_id.value_or(0), web_content_client.web_content_client_id().value(), now_nanoseconds());
}

void CompositorState::destroy_context(Web::CompositorContextId context_id)
{
    VERIFY(presented_context_if_present(context_id));
    RustFFI::compositor_core_destroy_context(m_core, context_id.value(), now_nanoseconds());
    m_presented_contexts.remove(context_id);
    update_unpainted_video_update_scheduling();
}

bool CompositorState::describe_display_list_fonts(Web::CompositorContextId context_id, ReadonlySpan<Compositing::DisplayListFontDescription> fonts, Compositing::RegisteredTypefaces const& registered_typefaces)
{
    return presented_context(context_id).raster_targets.describe_display_list_fonts(fonts, registered_typefaces);
}

CompositorState::VideoSinkState* CompositorState::video_sink_state(ConnectionFromWebContent& client, Media::VideoSinkHandle handle)
{
    auto client_sinks = m_video_sink_states.get(&client);
    if (!client_sinks.has_value())
        return nullptr;
    auto sink_state = client_sinks->get(handle);
    if (!sink_state.has_value())
        return nullptr;
    return &sink_state.value();
}

RefPtr<Media::VideoFrame> CompositorState::current_video_frame(ConnectionFromWebContent& client, Media::VideoSinkHandle handle)
{
    auto* sink_state = video_sink_state(client, handle);
    if (!sink_state || !sink_state->sink)
        return nullptr;
    return sink_state->sink->current_frame();
}

void CompositorState::add_video_sink(ConnectionFromWebContent& client, Media::VideoSinkHandle handle)
{
    auto& sinks = m_video_sink_states.ensure(&client, [] { return HashMap<Media::VideoSinkHandle, VideoSinkState> {}; });
    if (sinks.contains(handle))
        return;
    sinks.set(handle, VideoSinkState {});
    client.create_video_edge(handle);
}

void CompositorState::create_video_edges(ConnectionFromWebContent& client)
{
    auto client_sinks = m_video_sink_states.get(&client);
    if (!client_sinks.has_value())
        return;
    for (auto& sink_entry : *client_sinks)
        client.create_video_edge(sink_entry.key);
}

void CompositorState::remove_video_sink(ConnectionFromWebContent& client, Media::VideoSinkHandle handle)
{
    if (auto client_sinks = m_video_sink_states.get(&client); client_sinks.has_value()) {
        // The client gave up on the sink, so it isn't waiting for it either.
        if (auto sink_state = client_sinks->get(handle); sink_state.has_value() && sink_state->up_to_date_request_token.has_value())
            client.async_video_sink_is_up_to_date(*sink_state->up_to_date_request_token);
        client_sinks->remove(handle);
    }
    client.release_video_edge(handle);
    paint_screenshots_whose_sinks_have_caught_up();
}

void CompositorState::video_sink_freshness_changed(ConnectionFromWebContent& client, Media::VideoSinkHandle handle)
{
    auto* sink_state = video_sink_state(client, handle);
    if (!sink_state || !sink_state->sink)
        return;
    auto is_ticking = sink_state->sink->is_ticking();
    if (is_ticking != exchange(sink_state->was_ticking, is_ticking)) {
        if (is_ticking)
            present_contexts_drawing_video_sink(client, handle);
        update_unpainted_video_update_scheduling();
    }
    publish_video_sink_freshness(client, handle, *sink_state);
}

void CompositorState::publish_video_sink_freshness(ConnectionFromWebContent& client, Media::VideoSinkHandle handle, VideoSinkState& sink_state)
{
    // Whatever changed the sink's frame may also have finished a screenshot's wait for it.
    paint_screenshots_whose_sinks_have_caught_up();

    auto frame_is_up_to_date = sink_state.sink && sink_state.sink->frame_is_up_to_date();
    if (frame_is_up_to_date != sink_state.published_frame_is_up_to_date) {
        sink_state.published_frame_is_up_to_date = frame_is_up_to_date;
        client.video_sink_frame_freshness_changed(handle, frame_is_up_to_date);
    }
    if (!frame_is_up_to_date)
        return;
    if (auto token = exchange(sink_state.up_to_date_request_token, {}); token.has_value())
        client.async_video_sink_is_up_to_date(*token);
}

void CompositorState::bring_video_sink_up_to_date(ConnectionFromWebContent& client, Media::VideoSinkHandle handle, u64 token)
{
    auto* sink_state = video_sink_state(client, handle);
    if (!sink_state || (sink_state->sink && sink_state->sink->frame_is_up_to_date())) {
        client.async_video_sink_is_up_to_date(token);
        return;
    }
    if (auto superseded_token = exchange(sink_state->up_to_date_request_token, token); superseded_token.has_value())
        client.async_video_sink_is_up_to_date(*superseded_token);
}

// The sink's owner decides on ticking, and the sink hears of it across its edge. A sink with no edge yet cannot be
// ticked, which can only delay ticking rather than stop it.
bool CompositorState::video_sink_updates_are_needed(VideoSinkState const& sink_state)
{
    return sink_state.sink != nullptr && sink_state.sink->is_ticking();
}

void CompositorState::on_video_sink_ready(ConnectionFromWebContent& client, Media::VideoSinkHandle handle, NonnullRefPtr<Media::DisplayingVideoSink> const& sink)
{
    auto* sink_state = video_sink_state(client, handle);
    if (!sink_state)
        return;
    sink_state->sink = sink;
    sink->set_on_present_needed([this, &client, handle] {
        auto* sink_state = video_sink_state(client, handle);
        if (sink_state && sink_state->sink)
            client.video_sink_presented_frame(handle, sink_state->sink->current_frame(), sink_state->sink->take_frame_counts());
        present_contexts_drawing_video_sink(client, handle);
        update_unpainted_video_update_scheduling();
        if (sink_state)
            publish_video_sink_freshness(client, handle, *sink_state);
    });
    sink->set_on_freshness_changed([this, &client, handle] {
        video_sink_freshness_changed(client, handle);
    });
    present_contexts_drawing_video_sink(client, handle);
    update_unpainted_video_update_scheduling();
    publish_video_sink_freshness(client, handle, *sink_state);
}

void CompositorState::update_unpainted_video_update_scheduling()
{
    for (auto& client_entry : m_video_sink_states) {
        for (auto& sink_entry : client_entry.value) {
            auto& sink_state = sink_entry.value;
            if (!video_sink_updates_are_needed(sink_state))
                continue;
            if (!video_sink_is_painted_by_any_context(client_entry.key, sink_entry.key)) {
                schedule_unpainted_video_updates();
                return;
            }
        }
    }
}

void CompositorState::add_animated_image(ConnectionFromWebContent& client, Compositing::ImageFrameResourceId id, AnimatedImage::Description description)
{
    m_animated_images.ensure(&client).set(id.value(), make<AnimatedImage>(move(description)));
}

void CompositorState::remove_animated_image(ConnectionFromWebContent& client, Compositing::ImageFrameResourceId id)
{
    if (auto images = m_animated_images.find(&client); images != m_animated_images.end())
        images->value.remove(id.value());
}

AnimatedImage* CompositorState::animated_image_mutable(ConnectionFromWebContent& client, Compositing::ImageFrameResourceId id)
{
    auto images = m_animated_images.find(&client);
    if (images == m_animated_images.end())
        return nullptr;
    auto image = images->value.find(id.value());
    return image == images->value.end() ? nullptr : image->value.ptr();
}

AnimatedImage const* CompositorState::animated_image(ConnectionFromWebContent& client, Compositing::ImageFrameResourceId id) const
{
    return const_cast<CompositorState*>(this)->animated_image_mutable(client, id);
}

AnimatedImage* CompositorState::animated_image_with_session(ConnectionFromWebContent& client, i64 session_id)
{
    auto images = m_animated_images.find(&client);
    if (images == m_animated_images.end())
        return nullptr;
    for (auto& image : images->value) {
        if (image.value->session_id() == session_id)
            return image.value.ptr();
    }
    return nullptr;
}

void CompositorState::start_animated_image(ConnectionFromWebContent& client, Compositing::ImageFrameResourceId id)
{
    if (auto* image = animated_image_mutable(client, id)) {
        image->start(MonotonicTime::now());
        schedule_animated_image_update({});
    }
}

void CompositorState::stop_animated_image(ConnectionFromWebContent& client, Compositing::ImageFrameResourceId id)
{
    if (auto* image = animated_image_mutable(client, id))
        image->stop();
}

void CompositorState::animated_image_frames_decoded(ConnectionFromWebContent& client, i64 session_id, Vector<NonnullRefPtr<Gfx::Bitmap>> bitmaps)
{
    // NB: Frames that brought nothing new must wait for the next tick, or the same request would go out again at once.
    if (auto* image = animated_image_with_session(client, session_id); image && image->receive_frames(move(bitmaps)))
        update_animated_images();
}

void CompositorState::animated_image_decode_failed(ConnectionFromWebContent& client, i64 session_id)
{
    if (auto* image = animated_image_with_session(client, session_id))
        image->decoding_failed();
}

void CompositorState::animated_image_decoder_lost(ConnectionFromWebContent& client)
{
    if (auto images = m_animated_images.find(&client); images != m_animated_images.end()) {
        for (auto& image : images->value)
            image.value->lose_decoder();
    }
}

bool CompositorState::animated_image_is_drawn(ConnectionFromWebContent* client, Compositing::ImageFrameResourceId id)
{
    for (auto& [context_id, context] : m_presented_contexts) {
        if (context->web_content_client.web_content_client_id() == client->web_content_client_id() && context->raster_targets.image_frames().contains(id) && RustFFI::compositor_core_context_is_effectively_visible(m_core, context_id.value()))
            return true;
    }
    return false;
}

void CompositorState::show_animated_image_frame(ConnectionFromWebContent* client, Compositing::ImageFrameResourceId id, Gfx::DecodedImageFrame const& frame)
{
    for (auto& [context_id, context] : m_presented_contexts) {
        auto& image_frames = context->raster_targets.image_frames();
        if (context->web_content_client.web_content_client_id() != client->web_content_client_id() || !image_frames.contains(id))
            continue;
        // NB: Contexts that draw the image frame hold the same one, unless it was registered anew since one took it.
        auto& image_frame = image_frames.image_frame(id);
        if (!image_frame.frame().has_same_pixels_as(frame))
            image_frame.replace_pixels(frame);
        RustFFI::compositor_core_context_content_changed(m_core, context_id.value(), now_nanoseconds());
    }
}

void CompositorState::show_animated_image_frames_in(PresentedContext& context)
{
    auto images = m_animated_images.find(&context.web_content_client);
    if (images == m_animated_images.end())
        return;
    for (auto& image_entry : images->value) {
        Compositing::ImageFrameResourceId id { image_entry.key };
        auto const& frame = image_entry.value->shown_frame();
        auto& image_frames = context.raster_targets.image_frames();
        if (frame.has_value() && image_frames.contains(id) && !image_frames.image_frame(id).frame().has_same_pixels_as(*frame))
            image_frames.image_frame(id).replace_pixels(*frame);
    }
    // An image that nothing drew has been waiting for a context to draw it.
    if (!images->value.is_empty())
        schedule_animated_image_update({});
}

void CompositorState::update_animated_images()
{
    auto now = MonotonicTime::now();
    Optional<MonotonicTime> next_update;
    for (auto& client_entry : m_animated_images) {
        auto* client = client_entry.key;
        for (auto& image_entry : client_entry.value) {
            Compositing::ImageFrameResourceId id { image_entry.key };
            auto& image = *image_entry.value;

            // An image nothing shows costs nothing. It finds its place by the clock once something shows it again.
            if (!animated_image_is_drawn(client, id))
                continue;

            if (image.advance_to(now))
                show_animated_image_frame(client, id, *image.shown_frame());

            auto is_animating = image.is_animating(now);
            if (is_animating || image.shown_frame_index() != image.frame_index_at(now)) {
                if (auto request = image.take_frame_request(now); request.has_value())
                    client->request_animated_image_frames(*request);
            }
            if (is_animating) {
                auto next_frame_time = image.next_frame_time_after(now);
                if (!next_update.has_value() || next_frame_time < *next_update)
                    next_update = next_frame_time;
            }
        }
    }
    if (next_update.has_value())
        schedule_animated_image_update(*next_update - now);
}

void CompositorState::schedule_animated_image_update(AK::Duration delay)
{
    if (!m_animated_image_update_timer) {
        m_animated_image_update_timer = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(0), [this] {
            update_animated_images();
        });
    }
    m_animated_image_update_timer->restart(delay);
}

void CompositorState::present_contexts_drawing_video_sink(ConnectionFromWebContent& client, Media::VideoSinkHandle handle)
{
    for (auto& [context_id, context] : m_presented_contexts) {
        if (context->web_content_client.web_content_client_id() != client.web_content_client_id() || !context->raster_targets.draws_video_sink(handle))
            continue;
        // NB: While the video sinks are updated for a display tick, the tick presents the contexts it is told about.
        if (m_contexts_with_new_video_frames)
            m_contexts_with_new_video_frames->append(context_id.value());
        else
            RustFFI::compositor_core_context_content_changed(m_core, context_id.value(), now_nanoseconds());
    }
}

bool CompositorState::video_sink_is_painted_by_any_context(ConnectionFromWebContent* client, Media::VideoSinkHandle handle) const
{
    for (auto const& [_, context] : m_presented_contexts) {
        if (context->web_content_client.web_content_client_id() == client->web_content_client_id() && context->raster_targets.draws_video_sink(handle))
            return true;
    }
    return false;
}

int CompositorState::unpainted_video_update_interval_ms() const
{
    return max(1, static_cast<int>(1000.0 / m_maximum_display_refresh_rate));
}

void CompositorState::set_maximum_display_refresh_rate(double refresh_rate)
{
    if (m_maximum_display_refresh_rate == refresh_rate)
        return;
    m_maximum_display_refresh_rate = refresh_rate;
    if (m_unpainted_video_update_timer)
        m_unpainted_video_update_timer->set_interval(AK::Duration::from_milliseconds(unpainted_video_update_interval_ms()));
}

void CompositorState::schedule_unpainted_video_updates()
{
    if (!m_unpainted_video_update_timer) {
        m_unpainted_video_update_timer = Core::Timer::create_repeating(AK::Duration::from_milliseconds(unpainted_video_update_interval_ms()), [this] {
            update_unpainted_video_sinks();
        });
    }
    if (!m_unpainted_video_update_timer->is_active())
        m_unpainted_video_update_timer->start();
}

void CompositorState::update_unpainted_video_sinks()
{
    if (update_all_video_sinks() == VideoSinkUpdateResult::NoUnpaintedSinkRequiresUpdates && m_unpainted_video_update_timer)
        m_unpainted_video_update_timer->stop();
}

CompositorState::VideoSinkUpdateResult CompositorState::update_all_video_sinks()
{
    auto now = MonotonicTime::now();
    auto result = VideoSinkUpdateResult::NoUnpaintedSinkRequiresUpdates;
    for (auto& client_entry : m_video_sink_states) {
        for (auto& sink_entry : client_entry.value) {
            auto& sink_state = sink_entry.value;
            auto is_painted = video_sink_is_painted_by_any_context(client_entry.key, sink_entry.key);
            sink_state.requires_updates = video_sink_updates_are_needed(sink_state)
                && sink_state.sink->update(now).may_require_updates;
            Media::DisplayingVideoSinkFrameCounts frame_counts;
            if (sink_state.sink)
                frame_counts = sink_state.sink->take_frame_counts();
            if (!frame_counts.is_zero())
                client_entry.key->video_sink_counted_frames(sink_entry.key, frame_counts);
            publish_video_sink_freshness(*client_entry.key, sink_entry.key, sink_state);
            if (!is_painted && sink_state.requires_updates)
                result = VideoSinkUpdateResult::UnpaintedSinkRequiresUpdates;
        }
    }
    return result;
}

bool CompositorState::context_video_sinks_require_updates(Web::CompositorContextId context_id)
{
    auto* context = presented_context_if_present(context_id);
    if (!context)
        return false;
    for (auto handle : context->raster_targets.drawn_video_sinks()) {
        if (auto* sink_state = video_sink_state(context->web_content_client, handle); sink_state && sink_state->requires_updates)
            return true;
    }
    return false;
}

void CompositorState::set_context_visibility(Web::CompositorContextId context_id, Compositing::ContextVisibility visibility)
{
    if (!presented_context_if_present(context_id))
        return;
    dbgln_if(COMPOSITOR_DEBUG, "[Compositor] Context {} is {}", context_id, visibility == Compositing::ContextVisibility::Visible ? "visible" : "hidden");
    // An image that was hidden finds its place by the clock again.
    if (RustFFI::compositor_core_set_visibility(m_core, context_id.value(), visibility == Compositing::ContextVisibility::Visible, now_nanoseconds()))
        schedule_animated_image_update({});
}

// How long a screenshot waits for the video sinks it draws to catch up to their clocks, after which it shows the frames
// they have.
static constexpr auto SCREENSHOT_VIDEO_SINK_LIMIT = AK::Duration::from_seconds(2);

void CompositorState::request_screenshot(Compositing::ScreenshotRequestId request_id, ConnectionFromWebContent& client)
{
    // The Browser asks for each screenshot once, and again only of a Compositor that has replaced the one it asked.
    VERIFY(!m_requested_screenshots.contains(request_id));
    m_requested_screenshots.set(request_id, client.web_content_client_id());
}

void CompositorState::screenshot_frame_ready(ConnectionFromWebContent& client, Compositing::ScreenshotRequestId request_id, Web::CompositorContextId context_id, Gfx::IntSize size, Gfx::IntPoint origin)
{
    // A screenshot the Browser didn't ask this client for, or one that it already named the frame of, is not taken.
    auto requested_client = m_requested_screenshots.get(request_id);
    if (!requested_client.has_value() || *requested_client != client.web_content_client_id())
        return;
    m_requested_screenshots.remove(request_id);

    auto is_owned = check_context_owner(context_id, client.web_content_client_id()) == ContextOwnerCheckResult::OwnedByClient;
    auto is_within_limits = !size.is_empty() && size.width() <= Web::maximum_screenshot_dimension && size.height() <= Web::maximum_screenshot_dimension;
    if (!is_owned || !is_within_limits) {
        finish_screenshot(request_id, {});
        return;
    }
    take_screenshot_of_frame({ client.web_content_client_id(), request_id, context_id, size, origin });
}

void CompositorState::cancel_screenshot(Compositing::ScreenshotRequestId request_id)
{
    if (m_requested_screenshots.remove(request_id)) {
        finish_screenshot(request_id, {});
        return;
    }
    for (auto& [screenshot_id, screenshot] : m_pending_screenshots) {
        if (screenshot.frame.request_id != request_id)
            continue;
        screenshot.deadline->stop();
        m_pending_screenshots.remove(screenshot_id);
        finish_screenshot(request_id, {});
        return;
    }
}

void CompositorState::finish_screenshot(Compositing::ScreenshotRequestId request_id, Optional<Gfx::ShareableBitmap> screenshot)
{
    if (on_screenshot_taken)
        on_screenshot_taken(request_id, move(screenshot));
}

void CompositorState::take_screenshot_of_frame(ScreenshotFrame frame)
{
    if (!presented_context_if_present(frame.context_id)) {
        finish_screenshot(frame.request_id, {});
        return;
    }
    auto bitmap_or_error = Gfx::Bitmap::create_shareable(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, frame.size);
    if (bitmap_or_error.is_error()) {
        finish_screenshot(frame.request_id, {});
        return;
    }
    auto target_bitmap = Gfx::ShareableBitmap { bitmap_or_error.release_value(), Gfx::ShareableBitmap::ConstructWithKnownGoodBitmap };

    PendingScreenshot screenshot { frame, move(target_bitmap), {}, {} };
    catch_up_newly_drawn_screenshot_sinks(screenshot);

    auto screenshot_id = m_next_pending_screenshot_id++;
    screenshot.deadline = Core::Timer::create_single_shot(SCREENSHOT_VIDEO_SINK_LIMIT, [this, screenshot_id] {
        paint_pending_screenshot(screenshot_id);
    });
    screenshot.deadline->start();
    m_pending_screenshots.set(screenshot_id, move(screenshot));
    paint_screenshots_whose_sinks_have_caught_up();
}

// The screenshot draws the video sinks of its context and of the contexts nested in it, which can change while it waits.
// Each sink is caught up once, as a sink that isn't ticking falls behind its clock again as soon as it plays on.
void CompositorState::catch_up_newly_drawn_screenshot_sinks(PendingScreenshot& screenshot)
{
    for (auto& sink : screenshot.sinks)
        sink.is_drawn = false;
    HashMap<Web::CompositorContextId, Vector<Web::CompositorContextId>> children;
    for (auto const& [child_id, _] : m_presented_contexts) {
        if (u64 parent_context_id = 0; RustFFI::compositor_core_parent_context(m_core, child_id.value(), &parent_context_id))
            children.ensure(Web::CompositorContextId { parent_context_id }).append(child_id);
    }
    HashTable<Web::CompositorContextId> visited;
    Vector<Web::CompositorContextId> to_visit { screenshot.frame.context_id };
    while (!to_visit.is_empty()) {
        auto id = to_visit.take_last();
        if (visited.set(id) != HashSetResult::InsertedNewEntry)
            continue;
        auto* context = presented_context_if_present(id);
        if (!context)
            continue;
        for (auto handle : context->raster_targets.scene_video_sinks()) {
            auto client_id = context->web_content_client.web_content_client_id();
            auto* sink_state = video_sink_state(context->web_content_client, handle);
            if (!sink_state)
                continue;
            auto index = screenshot.sinks.find_first_index_if([&](auto const& sink) { return sink.client == client_id && sink.handle == handle; });
            if (!index.has_value()) {
                index = screenshot.sinks.size();
                screenshot.sinks.append({ client_id, handle });
            }
            screenshot.sinks[*index].is_drawn = true;
            auto& screenshot_sink = screenshot.sinks[*index];
            // A sink found before its edge attached or its ticking was decided is caught up once it can be.
            if (screenshot_sink.was_asked_to_catch_up || !sink_state->sink || !sink_state->sink->ticking_is_decided())
                continue;
            screenshot_sink.was_asked_to_catch_up = true;
            if (!sink_state->sink->frame_is_up_to_date())
                sink_state->sink->catch_up_to_clock();
        }
        if (auto child_ids = children.find(id); child_ids != children.end())
            to_visit.extend(child_ids->value);
    }
}

CompositorState::VideoSinkState* CompositorState::screenshot_sink_state(ScreenshotSink const& sink)
{
    auto* client = web_content_client_if_present(sink.client);
    if (!client)
        return nullptr;
    return video_sink_state(*client, sink.handle);
}

bool CompositorState::screenshot_sinks_have_caught_up(PendingScreenshot const& screenshot)
{
    return all_of(screenshot.sinks, [&](auto const& sink) {
        if (!sink.is_drawn)
            return true;
        // A sink without an edge, or one whose input has yet to start, has no frame to catch up.
        auto* sink_state = screenshot_sink_state(sink);
        return !sink_state || !sink_state->sink || !sink_state->sink->is_catching_up();
    });
}

// Painting may update the sinks, so it waits until whatever found them caught up is done with them.
void CompositorState::paint_screenshots_whose_sinks_have_caught_up()
{
    if (m_pending_screenshots.is_empty() || m_screenshot_check_is_scheduled)
        return;
    m_screenshot_check_is_scheduled = true;
    Core::deferred_invoke([self = NonnullRefPtr(*this)] {
        self->m_screenshot_check_is_scheduled = false;
        Vector<u64> screenshots_to_paint;
        for (auto& [screenshot_id, screenshot] : self->m_pending_screenshots) {
            self->catch_up_newly_drawn_screenshot_sinks(screenshot);
            if (self->screenshot_sinks_have_caught_up(screenshot))
                screenshots_to_paint.append(screenshot_id);
        }
        for (auto screenshot_id : screenshots_to_paint)
            self->paint_pending_screenshot(screenshot_id);
    });
}

static bool screenshots_draw_lcd_text()
{
    static bool const draws = [] {
        auto value = Core::Environment::get("LADYBIRD_LCD_TEXT_WITHOUT_WINDOW"sv);
        return value.has_value() && !value->is_empty() && *value != "0"sv;
    }();
    return draws;
}

void CompositorState::paint_pending_screenshot(u64 screenshot_id)
{
    auto screenshot = m_pending_screenshots.take(screenshot_id);
    if (!screenshot.has_value())
        return;
    screenshot->deadline->stop();

    auto const& frame = screenshot->frame;
    auto painted = false;
    if (presented_context_if_present(frame.context_id) && screenshot->target_bitmap.is_valid() && screenshot->target_bitmap.bitmap()) {
        auto text_antialiasing = screenshots_draw_lcd_text() ? Gfx::PaintingSurface::TextAntialiasing::LCD : Gfx::PaintingSurface::TextAntialiasing::Grayscale;
        auto target_surface = Gfx::PaintingSurface::wrap_bitmap(*screenshot->target_bitmap.bitmap(), text_antialiasing);
        painted = RustFFI::compositor_core_paint_screenshot(m_core, frame.context_id.value(), target_surface.ptr(), frame.origin.x(), frame.origin.y(), now_nanoseconds());
    }

    Optional<Gfx::ShareableBitmap> taken_screenshot;
    if (painted)
        taken_screenshot = move(screenshot->target_bitmap);
    finish_screenshot(frame.request_id, move(taken_screenshot));
}

// How long a screenshot waits for the processes that paint its context's descendants. One whose script never yields
// keeps its connection open without answering, and the screenshot then goes ahead with the frames it last handed over.
static constexpr auto SCREENSHOT_PREPARATION_LIMIT = AK::Duration::from_seconds(10);

void CompositorState::prepare_remote_descendants_for_screenshot(ConnectionFromWebContent& client, Compositing::ScreenshotRequestId request_id, Web::CompositorContextId context_id)
{
    auto requested_client = m_requested_screenshots.get(request_id);
    auto is_requested = requested_client.has_value() && *requested_client == client.web_content_client_id();
    if (!is_requested || check_context_owner(context_id, client.web_content_client_id()) != ContextOwnerCheckResult::OwnedByClient) {
        client.async_remote_descendants_prepared_for_screenshot(request_id);
        return;
    }

    HashMap<Web::CompositorContextId, Vector<Web::CompositorContextId>> children;
    for (auto const& [child_id, _] : m_presented_contexts) {
        if (u64 parent_context_id = 0; RustFFI::compositor_core_parent_context(m_core, child_id.value(), &parent_context_id))
            children.ensure(Web::CompositorContextId { parent_context_id }).append(child_id);
    }

    // From the first context of a branch that another process owns on down, each process paints the contexts it owns
    // there, the client's included. Above that point, the client paints its own once they have.
    HashMap<WebContentClientId, Vector<Web::CompositorContextId>> contexts_by_painter;
    HashTable<Web::CompositorContextId> visited;
    Vector<Web::CompositorContextId> to_visit { context_id };
    HashTable<Web::CompositorContextId> below_another_process;
    while (!to_visit.is_empty()) {
        auto id = to_visit.take_last();
        if (visited.set(id) != HashSetResult::InsertedNewEntry)
            continue;
        auto context = m_presented_contexts.get(id);
        if (!context.has_value())
            continue;
        auto owner = (*context)->web_content_client.web_content_client_id();
        bool painted_by_owner = below_another_process.contains(id) || owner != client.web_content_client_id();
        if (painted_by_owner)
            contexts_by_painter.ensure(owner).append(id);
        auto child_ids = children.find(id);
        if (child_ids == children.end())
            continue;
        for (auto child_id : child_ids->value) {
            if (painted_by_owner)
                below_another_process.set(child_id);
            to_visit.append(child_id);
        }
    }

    if (contexts_by_painter.is_empty()) {
        client.async_remote_descendants_prepared_for_screenshot(request_id);
        return;
    }

    auto preparation_id = m_next_screenshot_preparation_id++;
    ScreenshotPreparation preparation { client.web_content_client_id(), request_id, {}, {} };
    for (auto const& [painter, _] : contexts_by_painter)
        preparation.awaited_painters.set(painter);
    preparation.deadline = Core::Timer::create_single_shot(SCREENSHOT_PREPARATION_LIMIT, [this, preparation_id] {
        finish_screenshot_preparation(preparation_id);
    });
    preparation.deadline->start();
    m_screenshot_preparations.set(preparation_id, move(preparation));
    for (auto const& [painter, context_ids] : contexts_by_painter) {
        if (auto* client = web_content_client_if_present(painter))
            client->async_paint_contexts_for_screenshot(preparation_id, context_ids);
    }
}

void CompositorState::did_paint_contexts_for_screenshot(ConnectionFromWebContent& painter, u64 preparation_id)
{
    auto preparation = m_screenshot_preparations.get(preparation_id);
    if (!preparation.has_value() || !preparation->awaited_painters.remove(painter.web_content_client_id()))
        return;
    finish_screenshot_preparation_if_done(preparation_id);
}

void CompositorState::finish_screenshot_preparation_if_done(u64 preparation_id)
{
    auto preparation = m_screenshot_preparations.get(preparation_id);
    if (!preparation.has_value() || !preparation->awaited_painters.is_empty())
        return;
    finish_screenshot_preparation(preparation_id);
}

void CompositorState::finish_screenshot_preparation(u64 preparation_id)
{
    auto finished = m_screenshot_preparations.take(preparation_id);
    if (!finished.has_value())
        return;
    if (finished->deadline)
        finished->deadline->stop();
    if (auto* requester = web_content_client_if_present(finished->requester))
        requester->async_remote_descendants_prepared_for_screenshot(finished->request_id);
}

Optional<Gfx::ShareableBitmap> CompositorState::take_frame_snapshot(Web::CompositorContextId context_id)
{
    if (!presented_context_if_present(context_id))
        return {};
    Gfx::IntSize frame_size;
    auto const* presented_surface = RustFFI::compositor_core_presented_frame_for_snapshot(m_core, context_id.value(), now_nanoseconds(), &frame_size);
    if (!presented_surface)
        return {};
    auto surface = adopt_ref(const_cast<Gfx::PaintingSurface&>(*presented_surface));

    auto bitmap_or_error = Gfx::Bitmap::create_shareable(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, frame_size);
    if (bitmap_or_error.is_error())
        return {};
    auto bitmap = bitmap_or_error.release_value();
    if (!surface->read_pixels(*bitmap))
        return {};
    return Gfx::ShareableBitmap { move(bitmap), Gfx::ShareableBitmap::ConstructWithKnownGoodBitmap };
}

void CompositorState::presented_bitmap_ready_to_paint(Web::CompositorContextId context_id, i32 bitmap_id)
{
    if (!presented_context_if_present(context_id))
        return;
    RustFFI::compositor_core_presented_store_released(m_core, context_id.value(), bitmap_id, now_nanoseconds());
}

CompositorState::PresentedContext* CompositorState::presented_context_if_present(Web::CompositorContextId context_id)
{
    auto it = m_presented_contexts.find(context_id);
    if (it == m_presented_contexts.end())
        return nullptr;
    return it->value.ptr();
}

CompositorState::PresentedContext& CompositorState::presented_context(Web::CompositorContextId context_id)
{
    auto* context = presented_context_if_present(context_id);
    VERIFY(context);
    return *context;
}

Optional<CompositorState::PageResources> CompositorState::page_resources(Web::CompositorContextId context_id)
{
    if (context_id == Web::CompositorContextId { RustFFI::STAGED_RASTERIZATION_CONTEXT_ID }) {
        auto* rasterization = m_painted_staged_rasterization;
        if (!rasterization)
            return {};
        return PageResources { rasterization->web_content_client, rasterization->fonts, rasterization->image_frames, *rasterization->canvas_surfaces };
    }
    auto* context = presented_context_if_present(context_id);
    if (!context)
        return {};
    auto& raster_targets = context->raster_targets;
    return PageResources { context->web_content_client, raster_targets.fonts(), raster_targets.image_frames(), raster_targets.canvas_surfaces() };
}

static SkMatrix paint_start_matrix(RustFFI::TargetState const& state)
{
    return SkMatrix::MakeAll(state.scale_x, 0, state.translate_x, 0, state.scale_y, state.translate_y, 0, 0, 1);
}

Compositing::RustFFI::FfiRasterPainter CompositorState::begin_painting(Web::CompositorContextId context_id, Gfx::PaintingSurface& surface, RustFFI::TargetState const& start, RustFFI::PaintingResources resources, bool allows_lcd_text, float gain_map_headroom)
{
    if (context_id == Web::CompositorContextId { RustFFI::STAGED_RASTERIZATION_CONTEXT_ID }) {
        VERIFY(m_painted_staged_rasterization && resources == RustFFI::PaintingResources::Page && !m_skia_paints_staged_rasterization);
        auto& rasterization = *m_painted_staged_rasterization;
        if (!rasterization.player)
            rasterization.player = make<DisplayListPlayerSkia>(RefPtr<Gfx::SkiaBackendContext> {});
        m_skia_paints_staged_rasterization = true;
        return rasterization.player->begin_painting(surface, paint_start_matrix(start), start.device_clip, rasterization.fonts, &rasterization.image_frames, rasterization.raster_cache, &*rasterization.canvas_surfaces, [this, &client = rasterization.web_content_client](Media::VideoSinkHandle handle) { return current_video_frame(client, handle); }, allows_lcd_text);
    }
    auto& context = presented_context(context_id);
    auto& raster_targets = context.raster_targets;
    if (m_painting_depth == m_display_list_players.size())
        m_display_list_players.append(make<DisplayListPlayerSkia>(m_skia_backend_context));
    auto& player = *m_display_list_players[m_painting_depth++];
    switch (resources) {
    case RustFFI::PaintingResources::Page:
        return player.begin_painting(surface, paint_start_matrix(start), start.device_clip, raster_targets.fonts(), &raster_targets.image_frames(), raster_targets.raster_cache(), &raster_targets.canvas_surfaces(), [this, &client = context.web_content_client](Media::VideoSinkHandle handle) { return current_video_frame(client, handle); }, allows_lcd_text, gain_map_headroom);
    case RustFFI::PaintingResources::Overlays:
        return player.begin_painting(surface, paint_start_matrix(start), start.device_clip, raster_targets.overlay_fonts(), nullptr, raster_targets.overlay_raster_cache(), nullptr, nullptr);
    }
    VERIFY_NOT_REACHED();
}

void CompositorState::end_painting()
{
    if (exchange(m_skia_paints_staged_rasterization, false)) {
        m_painted_staged_rasterization->player->end_painting();
        return;
    }
    VERIFY(m_painting_depth > 0);
    m_display_list_players[--m_painting_depth]->end_painting();
}

Gfx::Font const* CompositorState::font_of_glyph_run(RustFFI::FfiGlyphRun const& run)
{
    // NB: The text of a 2D canvas names the WebContent of the canvas, whose canvas host holds its fonts.
    if (run.canvas_text) {
        auto* client = web_content_client_if_present(WebContentClientId { run.context_id });
        if (!client)
            return nullptr;
        return client->canvas_host().canvas_2d_font(Compositing::FontResourceId { run.font_id });
    }
    Web::CompositorContextId context_id { run.context_id };
    auto const* fonts = [&]() -> DrawnFonts const* {
        if (run.resources == RustFFI::PaintingResources::Overlays) {
            auto* context = presented_context_if_present(context_id);
            return context ? &context->raster_targets.overlay_fonts() : nullptr;
        }
        auto resources = page_resources(context_id);
        return resources.has_value() ? &resources->fonts : nullptr;
    }();
    Compositing::FontResourceId font_id { run.font_id };
    if (!fonts || !fonts->contains(font_id))
        return nullptr;
    return &fonts->font(font_id);
}

namespace {

// An image of a store that the Rust core holds until it publishes the store.
struct SharedImageToPublish {
    AK_ALLOC_WITH_KMALLOC;

    Gfx::SharedImage image;
};

}

#ifdef AK_OS_MACOS
static RustFFI::FfiRendererImage renderer_image_of(OwnPtr<Gfx::MetalTexture> texture)
{
    return {
        .image = reinterpret_cast<u64>(texture->texture()),
        .owner = texture.leak_ptr(),
        .release = [](void* texture) { delete static_cast<Gfx::MetalTexture*>(texture); },
    };
}
#endif

bool CompositorState::create_store(Web::CompositorContextId context_id, RustFFI::StoreKind kind, Gfx::IntSize size, RustFFI::FfiNewStore& new_store)
{
    auto store_or_error = create_backing_store(kind, size, m_skia_backend_context);
    if (store_or_error.is_error()) {
        if (kind == RustFFI::StoreKind::ShownByWindowServer)
            dbgln("Compositor: Failed to allocate a store of context {} that a remote layer shows, which its presentation shows again: {}", context_id, store_or_error.error());
        return false;
    }
    auto store = store_or_error.release_value();
    new_store.surface = &store.surface.leak_ref();
    if (store.window_server_surface)
        new_store.window_server_surface = &store.window_server_surface.release_nonnull().leak_ref();
    if (store.shared_image.has_value()) {
        new_store.shared_image = make<SharedImageToPublish>(store.shared_image.release_value()).leak_ptr();
        new_store.destroy_shared_image = [](void* image) { (void)adopt_own(*static_cast<SharedImageToPublish*>(image)); };
    }
#ifdef USE_VULKAN_DMABUF_IMAGES
    if (store.renderer_image) {
        new_store.renderer_image = {
            .image = reinterpret_cast<u64>(store.renderer_image->image),
            .owner = &store.renderer_image.release_nonnull().leak_ref(),
            .release = [](void* image) { static_cast<Gfx::VulkanImage*>(image)->unref(); },
        };
    }
#elif defined(AK_OS_MACOS)
    if (store.renderer_texture)
        new_store.renderer_image = renderer_image_of(move(store.renderer_texture));
#elif defined(USE_DIRECTX)
    if (store.renderer_texture) {
        new_store.renderer_image = {
            .image = reinterpret_cast<u64>(store.renderer_texture->resource()),
            .owner = &store.renderer_texture.release_nonnull().leak_ref(),
            .release = [](void* texture) { static_cast<Gfx::D3DSharedTexture*>(texture)->unref(); },
        };
    }
#endif
    return true;
}

void CompositorState::publish_stores(PresentationId presentation_id, Web::CompositorContextId context_id, bool added, ReadonlySpan<i32> bitmap_ids, ReadonlySpan<void*> images)
{
    Vector<Gfx::SharedImage> shared_images;
    shared_images.ensure_capacity(images.size());
    for (auto* image : images) {
        auto owned_image = adopt_own(*static_cast<SharedImageToPublish*>(image));
        shared_images.unchecked_append(move(owned_image->image));
    }
    auto* presentation = presentation_if_present(presentation_id);
    if (!presentation)
        return;
    Vector<i32> ids { bitmap_ids };
    if (added)
        presentation->async_did_add_backing_stores(context_id, move(ids), move(shared_images));
    else
        presentation->async_did_allocate_backing_stores(context_id, move(ids), move(shared_images));
}

void CompositorState::retire_published_stores(PresentationId presentation_id, Web::CompositorContextId context_id, ReadonlySpan<i32> bitmap_ids)
{
    if (auto* presentation = presentation_if_present(presentation_id))
        presentation->async_did_retire_backing_stores(context_id, Vector<i32> { bitmap_ids });
}

bool CompositorState::take_registered_image_frames(Web::CompositorContextId context_id, ReadonlySpan<u64> image_frame_ids)
{
    auto& context = presented_context(context_id);
    auto& image_frames = context.raster_targets.image_frames();
    auto image_frame_count_before = image_frames.size();
    bool holds_every_image_frame = image_frames.take_registered(image_frame_ids, context.web_content_client.registered_image_frames());
    if (image_frames.size() != image_frame_count_before)
        show_animated_image_frames_in(context);
    return holds_every_image_frame;
}

void CompositorState::set_drawn_resources(Web::CompositorContextId context_id, RustFFI::FfiDrawnResources const& resources)
{
    auto& raster_targets = presented_context(context_id).raster_targets;
    raster_targets.retain_only_fonts(resources.font_ids, resources.keep_described_fonts);
    raster_targets.retain_only_image_frames(resources.image_frame_ids);
    if (raster_targets.set_drawn_video_sinks(resources.video_sink_handles, resources.previous_video_sink_handles))
        update_unpainted_video_update_scheduling();
    raster_targets.raster_cache().forget_vector_images_other_than(resources.vector_image_ids);
    raster_targets.raster_cache().keep_only_clip_paths(resources.clip_path_identities);
    raster_targets.raster_cache().keep_only_layer_filters(resources.layer_filter_cache_keys);
}

// The color space of the pixels. The caller lends ICC bytes while the color space owns them.
RustFFI::FfiColorSpace ffi_color_space_of(Gfx::ColorSpace const& color_space)
{
    return color_space.data().visit(
        [](Empty) { return RustFFI::FfiColorSpace {}; },
        [](Gfx::ColorSpace::CICP const& cicp) {
            return RustFFI::compositor_color_space_of_code_points(to_underlying(cicp.color_primaries), to_underlying(cicp.transfer_characteristics));
        },
        [](NonnullRefPtr<Gfx::ColorSpace::ICCProfile const> const& icc_profile) {
            auto bytes = icc_profile->bytes();
            return RustFFI::FfiColorSpace {
                .kind = RustFFI::ColorSpaceKind::Icc,
                .to_xyz_d50 = {},
                .transfer = {},
                .icc_data = bytes.data(),
                .icc_size = bytes.size(),
            };
        });
}

u64 CompositorState::lend_image_frame_pixels(Web::CompositorContextId context_id, Compositing::ImageFrameResourceId id, u64 held_pixels_id, bool gain_map, void* receiver, void (*receive)(void*, RustFFI::FfiImageFramePixels const*))
{
    auto resources = page_resources(context_id);
    if (!resources.has_value() || !resources->image_frames.contains(id))
        return 0;
    auto const& frame = resources->image_frames.image_frame(id).frame();
    if (gain_map) {
        auto const* gain = frame.gain_map();
        return gain ? lend_pixels_of_image_frame(gain->image, held_pixels_id, receiver, receive) : 0;
    }
    return lend_pixels_of_image_frame(frame, held_pixels_id, receiver, receive);
}

bool CompositorState::image_frame_should_force_dark(Web::CompositorContextId context_id, Compositing::ImageFrameResourceId id)
{
    auto resources = page_resources(context_id);
    if (!resources.has_value() || !resources->image_frames.contains(id))
        return false;
    return resources->image_frames.image_frame(id).should_force_dark();
}

u64 CompositorState::lend_pixels_of_image_frame(Gfx::DecodedImageFrame const& frame, u64 held_pixels_id, void* receiver, void (*receive)(void*, RustFFI::FfiImageFramePixels const*))
{
    if (frame.id() == held_pixels_id)
        return frame.id();
    auto format = [&] {
        auto premultiplied = frame.alpha_type() == Gfx::AlphaType::Premultiplied;
        switch (frame.format()) {
        case Gfx::BitmapFormat::BGRA8888:
            return premultiplied ? RustFFI::ImageFramePixelFormat::Bgra8888Premultiplied : RustFFI::ImageFramePixelFormat::Bgra8888Unpremultiplied;
        case Gfx::BitmapFormat::BGRx8888:
            return RustFFI::ImageFramePixelFormat::Bgrx8888;
        case Gfx::BitmapFormat::RGBA8888:
            return premultiplied ? RustFFI::ImageFramePixelFormat::Rgba8888Premultiplied : RustFFI::ImageFramePixelFormat::Rgba8888Unpremultiplied;
        case Gfx::BitmapFormat::RGBx8888:
            return RustFFI::ImageFramePixelFormat::Rgbx8888;
        default:
            return RustFFI::ImageFramePixelFormat::Other;
        }
    }();
    RustFFI::FfiImageGainMap gain {};
    if (auto const* map = frame.gain_map()) {
        auto const& metadata = map->metadata;
        gain = {
            .auxiliary_id = map->image.id(),
            .log_min = { metadata.gain_map_min[0], metadata.gain_map_min[1], metadata.gain_map_min[2] },
            .log_max = { metadata.gain_map_max[0], metadata.gain_map_max[1], metadata.gain_map_max[2] },
            .gamma = { metadata.gamma[0], metadata.gamma[1], metadata.gamma[2] },
            .base_offset = { metadata.base_offset[0], metadata.base_offset[1], metadata.base_offset[2] },
            .alternate_offset = { metadata.alternate_offset[0], metadata.alternate_offset[1], metadata.alternate_offset[2] },
            .base_headroom = metadata.base_hdr_headroom,
            .alternate_headroom = metadata.alternate_hdr_headroom,
            .in_base_color_space = metadata.use_base_color_space,
            .valid = metadata.is_valid(),
        };
    }
    RustFFI::FfiImageFramePixels pixels {
        .id = frame.id(),
        .data = frame.pixels().data(),
        .stride = frame.pitch(),
        .size = frame.size(),
        .format = format,
        .color_space = ffi_color_space_of(frame.color_space()),
        .gain_map = gain,
    };
    receive(receiver, &pixels);
    return frame.id();
}

#if defined(AK_OS_MACOS) || defined(USE_VULKAN_DMABUF_IMAGES)
namespace {

// Holds a video frame so its decoder cannot write into its surface while the renderer can read a plane of the surface.
struct VideoFrameHold {
    AK_ALLOC_WITH_KMALLOC;

    NonnullRefPtr<Media::VideoFrame const> frame;
#    ifdef USE_VULKAN_DMABUF_IMAGES
    NonnullRefPtr<VideoSurfacePlaneImages> images;
#    endif
};

}

static constexpr auto VIDEO_SURFACE_TEXTURE_LIFETIME = AK::Duration::from_seconds(1);
static constexpr size_t MAX_VIDEO_SURFACES_WITH_TEXTURES = 16;
#endif

#ifdef AK_OS_MACOS

// Each plane texture holds the frame alive. Lends none where the planes of the surface are not those of the frame.
static void lend_planes_of_video_surface(HashMap<u64, VideoSurfaceTextures>& textures_of_surfaces, Media::VideoFrame const& frame, Media::VideoSurface const& surface, RustFFI::FfiRendererImage (&planes)[2])
{
    auto* metal_context = metal_context_for_video_surfaces();
    if (!metal_context)
        return;
    auto now = MonotonicTime::now_coarse();
    textures_of_surfaces.remove_all_matching([&](auto id, auto const& textures) {
        return id != surface.id() && now - textures.last_used > VIDEO_SURFACE_TEXTURE_LIFETIME;
    });

    auto const& io_surface = surface.io_surface();
    auto format = Gfx::video_surface_pixel_format(io_surface.pixel_format());
    if (!format.has_value() || io_surface.plane_count() != 2 || format->bit_depth != frame.bit_depth() || format->subsampling != frame.subsampling())
        return;
    auto& textures = textures_of_surfaces.ensure(surface.id());
    textures.last_used = now;
    if (textures.pixel_format != io_surface.pixel_format() || textures.size != frame.size() || !textures.planes[0] || !textures.planes[1]) {
        textures = { .pixel_format = io_surface.pixel_format(), .size = frame.size(), .planes = {}, .last_used = now };
        auto luma_size = frame.size().to_type<size_t>();
        Array plane_sizes { luma_size, frame.subsampling().subsampled_size(luma_size) };
        auto wide = format->bit_depth > 8;
        Array plane_formats {
            wide ? Gfx::MetalTextureFormat::RG8 : Gfx::MetalTextureFormat::R8,
            wide ? Gfx::MetalTextureFormat::RGBA8 : Gfx::MetalTextureFormat::RG8,
        };
        for (size_t plane = 0; plane < textures.planes.size(); ++plane) {
            if (io_surface.plane_width(plane) != plane_sizes[plane].width() || io_surface.plane_height(plane) != plane_sizes[plane].height())
                return;
            textures.planes[plane] = metal_context->create_texture_from_iosurface(io_surface, plane_formats[plane], plane);
            if (!textures.planes[plane])
                return;
        }
    }
    if (textures_of_surfaces.size() > MAX_VIDEO_SURFACES_WITH_TEXTURES) {
        Optional<u64> least_recently_used;
        MonotonicTime least_recent_use = now;
        for (auto const& [id, other] : textures_of_surfaces) {
            if (id != surface.id() && (!least_recently_used.has_value() || other.last_used < least_recent_use)) {
                least_recently_used = id;
                least_recent_use = other.last_used;
            }
        }
        textures_of_surfaces.remove(*least_recently_used);
    }

    auto const& lent_textures = textures_of_surfaces.get(surface.id()).value();
    for (size_t plane = 0; plane < lent_textures.planes.size(); ++plane) {
        planes[plane] = {
            .image = reinterpret_cast<u64>(lent_textures.planes[plane]->texture()),
            .owner = make<VideoFrameHold>(NonnullRefPtr { frame }).leak_ptr(),
            .release = [](void* hold) { (void)adopt_own(*static_cast<VideoFrameHold*>(hold)); },
        };
    }
}
#endif

#ifdef USE_VULKAN_DMABUF_IMAGES
VideoSurfacePlaneImages::~VideoSurfacePlaneImages()
{
    for (auto const& plane : planes) {
        if (plane.image != VK_NULL_HANDLE)
            vkDestroyImage(m_context.logical_device, plane.image, nullptr);
        if (plane.memory != VK_NULL_HANDLE)
            vkFreeMemory(m_context.logical_device, plane.memory, nullptr);
    }
}

namespace {

// The bit depth of the samples of a surface of two planes in the DRM format, and the formats of the images over its
// plane of Y and its plane of U and V, with one byte of a sample in each channel.
struct BiplanarDrmFormat {
    u8 bit_depth { 0 };
    VkFormat luma { VK_FORMAT_UNDEFINED };
    VkFormat chroma { VK_FORMAT_UNDEFINED };
};

Optional<BiplanarDrmFormat> biplanar_drm_format(u32 drm_format)
{
    switch (drm_format) {
    case DRM_FORMAT_NV12:
        return BiplanarDrmFormat { 8, VK_FORMAT_R8_UNORM, VK_FORMAT_R8G8_UNORM };
    case DRM_FORMAT_P010:
        return BiplanarDrmFormat { 10, VK_FORMAT_R8G8_UNORM, VK_FORMAT_R8G8B8A8_UNORM };
    default:
        return {};
    }
}

}

enum class LentPlanes {
    Yes,
    No,
};

// Each plane image holds the frame and the imported image alive. Lends none if the layout differs or the images cannot be made.
static LentPlanes lend_planes_of_video_surface(Gfx::VulkanContext const& vulkan_context, HashMap<u64, VideoSurfaceTextures>& textures_of_surfaces, Media::VideoFrame const& frame, Media::VideoSurface const& surface, RustFFI::FfiRendererImage (&planes)[2])
{
    auto now = MonotonicTime::now_coarse();
    textures_of_surfaces.remove_all_matching([&](auto id, auto const& textures) {
        return id != surface.id() && now - textures.last_used > VIDEO_SURFACE_TEXTURE_LIFETIME;
    });

    auto const& dma_buf = surface.dma_buf();
    auto format = biplanar_drm_format(dma_buf.drm_format);
    if (!format.has_value() || dma_buf.planes.size() != 2 || format->bit_depth != frame.bit_depth() || frame.subsampling() != Media::Subsampling::yuv420())
        return LentPlanes::No;
    if (frame.width() > static_cast<u32>(dma_buf.size.width()) || frame.height() > static_cast<u32>(dma_buf.size.height()))
        return LentPlanes::No;
    Array plane_layouts { dma_buf.planes[0], dma_buf.planes[1] };
    auto& textures = textures_of_surfaces.ensure(surface.id());
    textures.last_used = now;
    if (textures.drm_format != dma_buf.drm_format || textures.modifier != dma_buf.modifier || textures.size != frame.size() || textures.plane_layouts != plane_layouts) {
        textures = { .drm_format = dma_buf.drm_format, .modifier = dma_buf.modifier, .size = frame.size(), .plane_layouts = plane_layouts, .images = nullptr, .last_used = now };
        auto luma_size = frame.size().to_type<int>();
        Array plane_sizes { luma_size, frame.subsampling().subsampled_size(luma_size) };
        Array plane_formats { format->luma, format->chroma };
        auto images = make_ref_counted<VideoSurfacePlaneImages>(vulkan_context);
        for (size_t plane = 0; plane < images->planes.size(); ++plane) {
            auto image = Gfx::import_plane_of_linux_dmabuf_image(vulkan_context, dma_buf, plane, plane_formats[plane], plane_sizes[plane], VK_IMAGE_USAGE_SAMPLED_BIT);
            if (image.is_error()) {
                dbgln("Could not import a plane of a video surface: {}", image.error());
                return LentPlanes::No;
            }
            images->planes[plane] = image.release_value();
        }
        textures.images = move(images);
    }
    if (!textures.images)
        return LentPlanes::No;
    NonnullRefPtr images = *textures.images;
    if (textures_of_surfaces.size() > MAX_VIDEO_SURFACES_WITH_TEXTURES) {
        Optional<u64> least_recently_used;
        MonotonicTime least_recent_use = now;
        for (auto const& [id, other] : textures_of_surfaces) {
            if (id != surface.id() && (!least_recently_used.has_value() || other.last_used < least_recent_use)) {
                least_recently_used = id;
                least_recent_use = other.last_used;
            }
        }
        textures_of_surfaces.remove(*least_recently_used);
    }

    for (size_t plane = 0; plane < images->planes.size(); ++plane) {
        planes[plane] = {
            .image = reinterpret_cast<u64>(images->planes[plane].image),
            .owner = make<VideoFrameHold>(NonnullRefPtr { frame }, images).leak_ptr(),
            .release = [](void* hold) { (void)adopt_own(*static_cast<VideoFrameHold*>(hold)); },
        };
    }
    return LentPlanes::Yes;
}
#endif

u64 CompositorState::lend_video_frame_planes(Web::CompositorContextId context_id, Media::VideoSinkHandle handle, u64 held_frame_id, void* receiver, void (*receive)(void*, RustFFI::FfiVideoFramePlanes const*))
{
    auto resources = page_resources(context_id);
    if (!resources.has_value())
        return 0;
    auto frame = current_video_frame(resources->web_content_client, handle);
    if (!frame)
        return 0;
    return lend_planes_of_video_frame(resources->web_content_client, handle, *frame, held_frame_id, receiver, receive);
}

u64 CompositorState::lend_held_video_frame_planes(WebContentClientId client_id, Media::VideoSinkHandle handle, u64 generation, u64 held_frame_id, void* receiver, void (*receive)(void*, RustFFI::FfiVideoFramePlanes const*))
{
    auto* client = web_content_client_if_present(client_id);
    if (!client)
        return 0;
    auto frame = client->canvas_host().held_video_frame(handle, generation);
    if (!frame)
        return 0;
    return lend_planes_of_video_frame(*client, handle, *frame, held_frame_id, receiver, receive);
}

void CompositorState::request_video_frames_in_memory()
{
#ifdef USE_VULKAN_DMABUF_IMAGES
    if (auto on_cannot_be_imported = move(on_video_surface_cannot_be_imported))
        on_cannot_be_imported();
#endif
}

u64 CompositorState::lend_planes_of_video_frame(ConnectionFromWebContent& client, Media::VideoSinkHandle handle, Media::VideoFrame const& frame_to_lend, u64 held_frame_id, void* receiver, void (*receive)(void*, RustFFI::FfiVideoFramePlanes const*))
{
    auto const* frame = &frame_to_lend;
    if (frame->id() == held_frame_id)
        return frame->id();
    auto const& cicp = frame->cicp();
    // In the color space of its code points, or in sRGB where they have none.
    auto color_space = Gfx::ColorSpace::from_cicp(cicp);
    RustFFI::FfiVideoFramePlanes planes {
        .frame_id = frame->id(),
        .size = frame->size().to_type<int>(),
        .bit_depth = frame->bit_depth(),
        .subsampling_x = frame->subsampling().x(),
        .subsampling_y = frame->subsampling().y(),
        .in_memory = false,
        .planes = {},
        .matrix_coefficients = to_underlying(cicp.matrix_coefficients()),
        .full_range = cicp.video_full_range_flag() == Media::VideoFullRangeFlag::Full,
        .color_space = color_space.is_error() ? RustFFI::FfiColorSpace {} : ffi_color_space_of(color_space.value()),
        .peak_luminance = 0,
        .surface_planes = {},
    };
    // The tone map uses the peak of the content, with the peak of the scene in its place where given.
    auto const& color_metadata = frame->color_metadata();
    if (color_metadata.maximum_scene_luminance.has_value())
        planes.peak_luminance = *color_metadata.maximum_scene_luminance;
    else if (auto const& information = color_metadata.content_light_level_information; information.has_value())
        planes.peak_luminance = information->maximum_content_light_level;
    auto yuv_data = frame->surface() ? Optional<Gfx::YUVData> {} : frame->yuv_data();
    if (yuv_data.has_value()) {
        size_t sample_size = yuv_data->bit_depth() > 8 ? 2 : 1;
        auto chroma_size = yuv_data->subsampling().subsampled_size(yuv_data->size());
        auto plane = [](ReadonlyBytes data, size_t stride) {
            return RustFFI::FfiVideoPlane { .data = data.data(), .stride = stride, .size = data.size() };
        };
        planes.in_memory = true;
        planes.planes[0] = plane(yuv_data->y_data(), static_cast<size_t>(yuv_data->size().width()) * sample_size);
        planes.planes[1] = plane(yuv_data->u_data(), static_cast<size_t>(chroma_size.width()) * sample_size);
        planes.planes[2] = plane(yuv_data->v_data(), static_cast<size_t>(chroma_size.width()) * sample_size);
    }
#ifdef AK_OS_MACOS
    if (auto surface = frame->surface()) {
        if (auto* sink_state = video_sink_state(client, handle))
            lend_planes_of_video_surface(sink_state->surface_textures, *frame, *surface, planes.surface_planes);
    }
#elif defined(USE_VULKAN_DMABUF_IMAGES)
    auto const* vulkan_context = vulkan_context_for_video_surfaces();
    if (auto surface = frame->surface(); surface && vulkan_context) {
        auto* sink_state = video_sink_state(client, handle);
        if (sink_state && lend_planes_of_video_surface(*vulkan_context, sink_state->surface_textures, *frame, *surface, planes.surface_planes) == LentPlanes::No)
            request_video_frames_in_memory();
    }
#else
    (void)client;
    (void)handle;
#endif
    receive(receiver, &planes);
    return frame->id();
}

Gfx::PaintingSurface const* CompositorState::canvas_surface(Web::CompositorContextId context_id, Compositing::CanvasId canvas_id)
{
    auto resources = page_resources(context_id);
    if (!resources.has_value())
        return nullptr;
    return resources->canvas_surfaces.canvas_surface(canvas_id);
}

bool CompositorState::context_holds_fonts(Web::CompositorContextId context_id, ReadonlySpan<u64> font_ids)
{
    auto const& fonts = presented_context(context_id).raster_targets.fonts();
    for (auto id : font_ids) {
        if (!fonts.contains(Compositing::FontResourceId { id }))
            return false;
    }
    return true;
}

bool CompositorState::stage_rasterization(ConnectionFromWebContent& client, u64 token, ReadonlySpan<Compositing::DisplayListFontDescription> fonts, ReadonlySpan<Compositing::ImageFrameResourceId> image_frame_ids, Compositing::RegisteredTypefaces const& registered_typefaces, Gfx::ShareableBitmap target_bitmap)
{
    // WebContent waits for each rasterization it stages, so it has only the one in flight per thread that rasterizes.
    static constexpr size_t maximum_staged_rasterizations_per_client = 16;
    auto& staged = m_staged_rasterizations.ensure(client.web_content_client_id());
    if (staged.contains(token) || staged.size() >= maximum_staged_rasterizations_per_client)
        return false;
    auto rasterization = make<StagedRasterization>(client);
    if (!rasterization->fonts.add_described_fonts_made_of_registered_typefaces(fonts, registered_typefaces))
        return false;
    Vector<u64> ids_of_image_frames;
    ids_of_image_frames.ensure_capacity(image_frame_ids.size());
    for (auto image_frame_id : image_frame_ids)
        ids_of_image_frames.unchecked_append(image_frame_id.value());
    if (!rasterization->image_frames.take_registered(ids_of_image_frames, client.registered_image_frames()))
        return false;
    rasterization->canvas_surfaces = OwnedCanvasSurfaces { m_canvas_surface_registry, client.canvas_surface_owner_id() };
    rasterization->target_bitmap = move(target_bitmap);
    staged.set(token, move(rasterization));
    return true;
}

CompositorState::StagedRasterization* CompositorState::staged_rasterization(WebContentClientId client, u64 token)
{
    auto staged = m_staged_rasterizations.find(client);
    if (staged == m_staged_rasterizations.end())
        return nullptr;
    auto rasterization = staged->value.find(token);
    if (rasterization == staged->value.end())
        return nullptr;
    return rasterization->value.ptr();
}

bool CompositorState::staged_rasterization_has_resources(WebContentClientId client, u64 token, ReadonlySpan<u64> font_ids, ReadonlySpan<u64> image_frame_ids)
{
    auto* rasterization = staged_rasterization(client, token);
    if (!rasterization)
        return false;
    for (auto id : font_ids) {
        if (!rasterization->fonts.contains(Compositing::FontResourceId { id }))
            return false;
    }
    for (auto id : image_frame_ids) {
        if (!rasterization->image_frames.contains(Compositing::ImageFrameResourceId { id }))
            return false;
    }
    return true;
}

// The largest frame WebContent rasterizes for an SVG image.
static constexpr int max_rasterization_target_dimension = 16384;

CanvasHost& CompositorState::canvas_host_of(WebContentClientId client_id)
{
    auto* client = web_content_client_if_present(client_id);
    VERIFY(client);
    return client->canvas_host();
}

void CompositorState::begin_canvas_2d_painting(WebContentClientId client_id, Compositing::CanvasId canvas_id, RustFFI::FfiCanvas2DPainter& painter)
{
    auto* client = web_content_client_if_present(client_id);
    VERIFY(client);
    VERIFY(!m_canvas_host_painting_2d_context);
    m_canvas_host_painting_2d_context = &client->canvas_host();
    auto [surface, player] = m_canvas_host_painting_2d_context->begin_2d_painting(canvas_id, client->registered_image_frames());
    painter = {
        .canvas_host = m_canvas_host_painting_2d_context,
        .player = player,
        .play_command = [](void* player, Compositing::DisplayListCommandType command_type, ReadonlyBytes payload) { static_cast<Canvas2DCommandPlayer*>(player)->play_command(command_type, payload); },
        .surface = &surface,
        .bounds_of_command = [](void const* host, Compositing::DisplayListCommandType command_type, ReadonlyBytes payload, Gfx::FloatRect* bounds) {
            auto known_bounds = static_cast<CanvasHost const*>(host)->canvas_2d_command_bounds(command_type, payload);
            if (!known_bounds.has_value())
                return false;
            *bounds = *known_bounds;
            return true; },
        .canvas_surface = [](void* host, u64 canvas_id) { return static_cast<CanvasHost*>(host)->canvas_2d_source(Compositing::CanvasId { canvas_id }); },
        .lend_image_frame_pixels = [](void const* host, u64 frame_id, u64 held_pixels_id, void* receiver, void (*receive)(void*, RustFFI::FfiImageFramePixels const*)) -> u64 {
            auto const* frame = static_cast<CanvasHost const*>(host)->canvas_2d_image_frame(frame_id);
            if (!frame)
                return 0;
            return lend_pixels_of_image_frame(*frame, held_pixels_id, receiver, receive); },
    };
}

bool CompositorState::end_canvas_2d_painting_reporting_whether_video_frames_were_sampled_on_gpu()
{
    return exchange(m_canvas_host_painting_2d_context, nullptr)->end_2d_painting_reporting_whether_video_frames_were_sampled_on_gpu();
}

Gfx::PaintingSurface const* CompositorState::begin_staged_rasterization(WebContentClientId client, u64 token)
{
    VERIFY(!m_painted_staged_rasterization);
    auto* rasterization = staged_rasterization(client, token);
    if (!rasterization || !rasterization->target_bitmap.is_valid() || !rasterization->target_bitmap.bitmap())
        return nullptr;
    auto& target = *rasterization->target_bitmap.bitmap();
    if (target.format() != Gfx::BitmapFormat::BGRA8888 || target.alpha_type() != Gfx::AlphaType::Premultiplied) {
        dbgln("Compositor: Not rasterizing display list from WebContent: Target bitmap is not BGRA8888 with premultiplied alpha");
        return nullptr;
    }
    if (target.width() > max_rasterization_target_dimension || target.height() > max_rasterization_target_dimension) {
        dbgln("Compositor: Not rasterizing display list from WebContent: Target bitmap is too large");
        return nullptr;
    }
    rasterization->target_surface = Gfx::PaintingSurface::wrap_bitmap(target);
    m_painted_staged_rasterization = rasterization;
    return rasterization->target_surface.ptr();
}

void CompositorState::finish_staged_rasterization(WebContentClientId client, u64 token)
{
    auto staged = m_staged_rasterizations.find(client);
    if (staged == m_staged_rasterizations.end())
        return;
    auto rasterization = staged->value.take(token);
    if (!rasterization.has_value())
        return;
    if (m_painted_staged_rasterization == rasterization->ptr())
        m_painted_staged_rasterization = nullptr;
}

namespace {

struct VideoFrameForRust {
    AK_ALLOC_WITH_KMALLOC;

    NonnullRefPtr<Media::VideoFrame> frame;
};

}

static RustFFI::FfiVideoColorMetadata ffi_video_color_metadata_of(Media::ColorMetadata const& color_metadata)
{
    auto const& cicp = color_metadata.cicp;
    RustFFI::FfiVideoColorMetadata metadata {};
    metadata.color_primaries = to_underlying(cicp.color_primaries());
    metadata.transfer_characteristics = to_underlying(cicp.transfer_characteristics());
    metadata.matrix_coefficients = to_underlying(cicp.matrix_coefficients());
    if (auto const& volume = color_metadata.mastering_display_color_volume; volume.has_value()) {
        metadata.has_mastering_display_color_volume = true;
        metadata.mastering_display_color_volume = {
            .red = { volume->red.x, volume->red.y },
            .green = { volume->green.x, volume->green.y },
            .blue = { volume->blue.x, volume->blue.y },
            .white_point = { volume->white_point.x, volume->white_point.y },
            .maximum_luminance = volume->maximum_luminance,
            .minimum_luminance = volume->minimum_luminance,
        };
    }
    if (auto const& information = color_metadata.content_light_level_information; information.has_value()) {
        metadata.has_content_light_level_information = true;
        metadata.content_light_level_information = {
            .maximum_content_light_level = information->maximum_content_light_level,
            .maximum_frame_average_light_level = information->maximum_frame_average_light_level,
        };
    }
    return metadata;
}

void CompositorState::report_live_content(Web::CompositorContextId context_id, ReadonlySpan<u64> canvas_ids, ReadonlySpan<u64> video_sink_handles, void* receiver, void (*receive)(void*, RustFFI::FfiLiveContent const*))
{
    auto& context = presented_context(context_id);
    auto& raster_targets = context.raster_targets;

    // The surfaces are lent for the call.
    Vector<RefPtr<PresentableSurface>> canvas_surfaces;
    canvas_surfaces.ensure_capacity(canvas_ids.size());
    Vector<RustFFI::FfiCanvasContent> canvases;
    canvases.ensure_capacity(canvas_ids.size());
    for (auto id : canvas_ids) {
        Compositing::CanvasId canvas_id { id };
        canvas_surfaces.unchecked_append(raster_targets.canvas_surfaces().presentable_canvas_surface(canvas_id));
        canvases.unchecked_append({
            .id = id,
            .content_generation = raster_targets.canvas_surfaces().canvas_content_generation(canvas_id),
            .presentable_surface = canvas_surfaces.last().ptr(),
        });
    }
    Vector<RustFFI::FfiVideoSinkContent> video_sinks;
    video_sinks.ensure_capacity(video_sink_handles.size());
    for (auto id : video_sink_handles) {
        Media::VideoSinkHandle handle { id };
        auto frame = current_video_frame(context.web_content_client, handle);
        RustFFI::FfiCppObject frame_object {};
        void* frame_surface = nullptr;
        RustFFI::FfiVideoColorMetadata frame_color {};
        Optional<Gfx::AlphaType> frame_alpha_type;
        // The window server shows one surface, so it cannot show a frame whose alpha is in another.
        auto frame_has_surface = frame && frame->surface() && !frame->attached_alpha().has_value();
        if (frame) {
            frame_object.object = make<VideoFrameForRust>(*frame).leak_ptr();
            frame_object.destroy = [](void* object) { delete static_cast<VideoFrameForRust*>(object); };
#ifdef AK_OS_MACOS
            // The frame holds its surface, so the IOSurface lives as long as the frame.
            if (frame_has_surface)
                frame_surface = frame->surface()->io_surface().core_foundation_pointer();
#endif
            frame_color = ffi_video_color_metadata_of(frame->color_metadata());
            frame_alpha_type = frame->alpha_type();
        }
        video_sinks.unchecked_append({
            .handle = handle.value(),
            .frame_id = frame ? frame->id() : 0,
            .frame_has_surface = frame_has_surface,
            .frame = frame_object,
            .frame_surface = frame_surface,
            .frame_visible_size = frame ? frame->size().to_type<int>() : Gfx::IntSize {},
            .frame_color = frame_color,
            .frame_has_alpha = frame_alpha_type.has_value(),
            .frame_alpha_is_premultiplied = frame_alpha_type == Gfx::AlphaType::Premultiplied,
        });
    }
    Vector<RustFFI::FfiImageFrameContent> image_frames;
    raster_targets.image_frames().for_each([&](auto id, auto const& image_frame) {
        auto pixel_generation = image_frame.generation_of_replaced_pixels();
        auto const* gain_map = image_frame.frame().gain_map();
        bool has_gain_map = gain_map && gain_map->metadata.base_hdr_headroom < gain_map->metadata.alternate_hdr_headroom;
        if (pixel_generation.has_value() || has_gain_map) {
            image_frames.append({
                .id = id.value(),
                .pixel_generation = pixel_generation.value_or(NumericLimits<u64>::max()),
                .gain_map_headroom = has_gain_map ? AK::exp2(gain_map->metadata.alternate_hdr_headroom) : 1.f,
            });
        }
    });

    RustFFI::FfiLiveContent content {
        .canvases = canvases.span(),
        .video_sinks = video_sinks.span(),
        .image_frames = image_frames.span(),
    };
    receive(receiver, &content);
}

bool CompositorState::window_server_gpu_device([[maybe_unused]] RustFFI::FfiWindowServerGpuDevice& device)
{
#ifdef USE_DIRECTX
    auto skia_backend_context = Gfx::SkiaBackendContext::the_main_thread_context();
    if (!skia_backend_context || !skia_backend_context->sk_context() || skia_backend_context->sk_context()->backend() != GrBackendApi::kDirect3D)
        return false;
    auto& direct3d_context = skia_backend_context->direct3d_context();
    device.adapter = direct3d_context.adapter();
    device.queue = direct3d_context.queue();
    device.backend_context = skia_backend_context.ptr();
    return true;
#else
    return false;
#endif
}

Gfx::PaintingSurface const* CompositorState::wrap_d3d12_resource_as_surface([[maybe_unused]] void* resource, [[maybe_unused]] Gfx::IntSize size)
{
#ifdef USE_DIRECTX
    auto skia_backend_context = Gfx::SkiaBackendContext::the_main_thread_context();
    if (!skia_backend_context)
        return nullptr;
    auto surface = Gfx::PaintingSurface::create_over_swap_chain_buffer(skia_backend_context.release_nonnull(), resource, size);
    if (surface.is_error()) {
        dbgln("Compositor: {}", surface.error());
        return nullptr;
    }
    return &surface.release_value().leak_ref();
#else
    return nullptr;
#endif
}

static void flush_surface_for_presentation([[maybe_unused]] Gfx::PaintingSurface& surface)
{
#ifdef USE_DIRECTX
    surface.flush_for_presentation();
#endif
}

void CompositorState::finish_gpu_work()
{
#ifdef USE_DIRECTX
    if (auto skia_backend_context = Gfx::SkiaBackendContext::the_main_thread_context(); skia_backend_context && skia_backend_context->sk_context())
        skia_backend_context->sk_context()->flushAndSubmit(GrSyncCpu::kYes);
#endif
}

static void call_function_and_delete_it(void* function)
{
    auto* function_to_call = static_cast<Function<void()>*>(function);
    auto function_to_invoke = move(*function_to_call);
    delete function_to_call;
    function_to_invoke();
}

u64 CompositorState::submit_frame(Gfx::PaintingSurface* surface, bool is_in_texture_of_renderer, int work_done_sync_file)
{
    auto token = m_next_gpu_work_token++;
    m_gpu_work_in_flight.set(token);
    if (work_done_sync_file >= 0) {
#if defined(AK_OS_WINDOWS)
        // NB: Sync files are files of Unix, so the renderer gives none on Windows.
        VERIFY_NOT_REACHED();
#else
        watch_sync_file_of_gpu_work(token, work_done_sync_file);
        return token;
#endif
    }
    auto& event_loop = Core::EventLoop::current();
    auto did_finish = [self = NonnullRefPtr { *this }, &event_loop, token] {
        if (self->m_frame_being_submitted == token)
            self->m_frame_submitted_with_no_gpu_work_in_flight = token;
        event_loop.deferred_invoke([self, token] {
            self->gpu_work_finished(token);
        });
    };
    // A flush that finds no GPU work to submit, with none submitted before still in flight, finishes before it returns.
    m_frame_being_submitted = token;
    if (is_in_texture_of_renderer)
        RustFFI::compositor_renderer_gpu_device_call_when_work_is_done(m_renderer_gpu_device, call_function_and_delete_it, new Function<void()>(move(did_finish)));
    else if (surface)
        DisplayListPlayerSkia::flush_async(*surface, move(did_finish));
    else if (m_skia_backend_context)
        m_skia_backend_context->flush_and_submit_async(move(did_finish));
#ifdef AK_OS_MACOS
    else if (m_renderer_gpu_device)
        RustFFI::compositor_renderer_gpu_device_call_when_work_is_done(m_renderer_gpu_device, call_function_and_delete_it, new Function<void()>(move(did_finish)));
#endif
    else
        did_finish();
    m_frame_being_submitted = {};
    if (m_frame_submitted_with_no_gpu_work_in_flight != token)
        schedule_gpu_completion_check();
    return token;
}

#if !defined(AK_OS_WINDOWS)
// The event loop waits until the sync file is readable, which it is once the GPU is done with the work.
void CompositorState::watch_sync_file_of_gpu_work(u64 token, int sync_file)
{
    auto notifier = Core::Notifier::construct(sync_file, Core::Notifier::Type::Read);
    notifier->on_activation = [self = NonnullRefPtr { *this }, token] {
        self->sync_file_of_gpu_work_signaled(token);
    };
    m_gpu_work_sync_files.set(token, move(notifier));
}

void CompositorState::sync_file_of_gpu_work_signaled(u64 token)
{
    auto notifier = m_gpu_work_sync_files.take(token);
    if (!notifier.has_value())
        return;
    auto sync_file = (*notifier)->fd();
    (*notifier)->close();
    (void)Core::System::close(sync_file);
    Core::deferred_invoke([notifier = notifier.release_value()] { });
    RustFFI::compositor_renderer_gpu_device_poll(m_renderer_gpu_device);
    gpu_work_finished(token);
}
#endif

void CompositorState::gpu_work_finished(u64 token)
{
    m_gpu_work_in_flight.remove(token);
    if (m_gpu_work_in_flight.size() == m_gpu_work_sync_files.size() && m_gpu_completion_timer)
        m_gpu_completion_timer->stop();
    RustFFI::compositor_core_gpu_work_finished(m_core, token, now_nanoseconds());
}

void CompositorState::hand_off_once_gpu_work_is_scheduled(u64 token)
{
    // The frame waits for no GPU work, and is delivered as finished on the next turn of the event loop.
    if (m_frame_submitted_with_no_gpu_work_in_flight == token)
        return;
#if defined(AK_OS_MACOS) || (defined(AK_OS_WINDOWS) && defined(USE_DIRECTX))
    auto deliver = [self = NonnullRefPtr { *this }, token] {
        RustFFI::compositor_core_frame_ready_for_hand_off(self->m_core, token, now_nanoseconds());
    };
#endif
#ifdef AK_OS_MACOS
    // The window server's reads of an IOSurface wait for GPU work that is already scheduled to write it.
    auto* metal_context = m_skia_backend_context ? &m_skia_backend_context->metal_context() : metal_context_of_renderer_device();
    VERIFY(metal_context);
    metal_context->when_committed_work_is_scheduled(move(deliver));
#elif defined(AK_OS_WINDOWS) && defined(USE_DIRECTX)
    Core::deferred_invoke(move(deliver));
#else
    VERIFY_NOT_REACHED();
#endif
}

void CompositorState::release_store_later(Web::CompositorContextId context_id, i32 bitmap_id)
{
    Core::deferred_invoke([self = NonnullRefPtr { *this }, context_id, bitmap_id] {
        self->presented_bitmap_ready_to_paint(context_id, bitmap_id);
    });
}

static void log_presented_frame(u64 page_id, Gfx::IntRect damage)
{
    auto* log = Core::StatsLog::the();
    if (!log)
        return;
    JsonObject data;
    data.set("page_id"sv, page_id);
    data.set("changed"sv, !damage.is_empty());
    data.set("damage_x"sv, damage.x());
    data.set("damage_y"sv, damage.y());
    data.set("damage_width"sv, damage.width());
    data.set("damage_height"sv, damage.height());
    log->event("frame"sv, move(data));
}

void CompositorState::schedule_gpu_completion_check()
{
    if ((!m_skia_backend_context && !m_renderer_gpu_device) || m_gpu_work_in_flight.size() == m_gpu_work_sync_files.size())
        return;
#ifdef USE_DIRECTX
    if (m_gpu_completion_fence) {
        m_gpu_completion_fence->signal_once_submitted_work_completes();
        return;
    }
#endif
    if (!m_gpu_completion_timer) {
        m_gpu_completion_timer = Core::Timer::create_repeating(AK::Duration::from_milliseconds(gpu_completion_check_interval_ms), [this] {
            check_gpu_completions();
        });
    }
    if (!m_gpu_completion_timer->is_active())
        m_gpu_completion_timer->start();
}

void CompositorState::check_gpu_completions()
{
    if (m_gpu_work_in_flight.size() == m_gpu_work_sync_files.size()) {
        if (m_gpu_completion_timer)
            m_gpu_completion_timer->stop();
        return;
    }

    if (m_skia_backend_context)
        m_skia_backend_context->check_async_work_completion();
    if (m_renderer_gpu_device)
        RustFFI::compositor_renderer_gpu_device_poll(m_renderer_gpu_device);

    if (m_gpu_work_in_flight.size() == m_gpu_work_sync_files.size() && m_gpu_completion_timer)
        m_gpu_completion_timer->stop();
}

VSyncScheduler& CompositorState::vsync_scheduler_for_display(Optional<u64> display_id)
{
    return *m_vsync_schedulers_by_display.ensure(display_id, [this, display_id] {
        return create_vsync_scheduler(display_id, [this, display_id](MonotonicTime frame_time) {
            RustFFI::compositor_core_vsync(m_core, display_id.has_value(), display_id.value_or(0), frame_time.nanoseconds(), now_nanoseconds());
        });
    });
}

namespace {

struct ImageForRust {
    AK_ALLOC_WITH_KMALLOC;

    sk_sp<SkImage> image;
};

struct ConvertedPixelsForRust {
    AK_ALLOC_WITH_KMALLOC;

    ByteBuffer buffer;
};

// NB: `ExportFormat` of libcompositing_rust lists the formats in this order.
static_assert(to_underlying(Gfx::ExportFormat::Luminance8) == 0);
static_assert(to_underlying(Gfx::ExportFormat::Red8) == 3);
static_assert(to_underlying(Gfx::ExportFormat::RGBA8888) == 9);
static_assert(to_underlying(Gfx::ExportFormat::RGBA32F) == 16);
static_assert(to_underlying(Gfx::ExportFormat::RGBA16F) == 23);

struct SharedMemoryMapping {
    AK_ALLOC_WITH_KMALLOC;

    explicit SharedMemoryMapping(Core::AnonymousBuffer buffer)
        : buffer(move(buffer))
    {
    }

    Core::AnonymousBuffer buffer;
};

}

static CompositorState& state_of(void* host)
{
    return *static_cast<CompositorState*>(host);
}

static Gfx::PaintingSurface& mutable_surface(Gfx::PaintingSurface const* surface)
{
    return const_cast<Gfx::PaintingSurface&>(*surface);
}

static Optional<u64> display_of(bool has_display_id, u64 display_id)
{
    if (!has_display_id)
        return {};
    return display_id;
}

static MonotonicTime time_of(i64 nanoseconds)
{
    return MonotonicTime {} + AK::Duration::from_nanoseconds(nanoseconds);
}

RustFFI::FfiCompositorCoreHost CompositorState::core_host(CompositorState& state)
{
    return {
        .host = &state,
        .post_message_to_web_content = [](void* host, u64 client_id, ReadonlyBytes bytes, ReadonlySpan<IPC::RawAttachment> attachments) {
            auto buffer = IPC::adopt_encoded_message(bytes, attachments);
            if (auto* client = state_of(host).web_content_client_if_present(WebContentClientId { client_id }))
                (void)client->post_message(buffer); },
        .post_message_to_render_clock_of_web_content = [](void* host, u64 client_id, ReadonlyBytes bytes, ReadonlySpan<IPC::RawAttachment> attachments) {
            auto buffer = IPC::adopt_encoded_message(bytes, attachments);
            if (auto* client = state_of(host).web_content_client_if_present(WebContentClientId { client_id }))
                client->post_message_to_render_clock(buffer); },
        .post_message_to_presentation = [](void* host, u64 presentation_id, ReadonlyBytes bytes, ReadonlySpan<IPC::RawAttachment> attachments) {
            auto buffer = IPC::adopt_encoded_message(bytes, attachments);
            if (auto* presentation = state_of(host).presentation_if_present(PresentationId { presentation_id }))
                (void)presentation->post_message(buffer); },
        .set_timer = [](void* host, u64 timer_number, i64 delay_nanoseconds) {
            auto& state = state_of(host);
            auto delay = AK::Duration::from_nanoseconds(delay_nanoseconds);
            auto& timer = state.m_timers.ensure(timer_number, [&] {
                return Core::Timer::create_single_shot(delay, [&state, timer_number] {
                    RustFFI::compositor_core_timer_fired(state.m_core, timer_number, now_nanoseconds());
                });
            });
            timer->restart(delay); },
        .cancel_timer = [](void* host, u64 timer_number) {
            if (auto timer = state_of(host).m_timers.get(timer_number); timer.has_value())
                (*timer)->stop(); },
        .destroy_timer = [](void* host, u64 timer_number) {
            auto timer = state_of(host).m_timers.take(timer_number);
            if (!timer.has_value())
                return;
            (*timer)->stop();
            // NB: The timer may be the one whose callback is running.
            Core::deferred_invoke([timer = timer.release_value()] { }); },
        .shape_overlay_label = [](void* host, u64 context_id, bool has_font_family, ReadonlyBytes font_family, float font_size_in_points, double device_pixel_ratio, ReadonlyBytes text, void* receiver, void (*receive)(void*, RustFFI::FfiOverlayLabel const*)) {
            auto* context = state_of(host).presented_context_if_present(Web::CompositorContextId { context_id });
            if (!context)
                return;
            Optional<StringView> font_family_view;
            if (has_font_family)
                font_family_view = StringView { font_family };
            context->raster_targets.shape_overlay_label(font_family_view, font_size_in_points, device_pixel_ratio, StringView { text }, receiver, receive); },
    };
}

RustFFI::FfiRasterHost CompositorState::raster_host(CompositorState& state)
{
    using Context = Web::CompositorContextId;
    return {
        .host = &state,
        .create_surface = [](void* host, Gfx::IntSize size, Gfx::PaintingSurface const* like, bool draws_lcd_text, RustFFI::PixelRange pixel_range) -> Gfx::PaintingSurface const* {
            auto& state = state_of(host);
            auto skia_backend_context = like ? like->skia_backend_context() : state.m_skia_backend_context;
            auto text_antialiasing = draws_lcd_text ? Gfx::PaintingSurface::TextAntialiasing::LCD : Gfx::PaintingSurface::TextAntialiasing::Grayscale;
#if defined(USE_VULKAN_DMABUF_IMAGES) || defined(AK_OS_MACOS)
            if (!skia_backend_context && state.m_renderer_gpu_device && pixel_range == RustFFI::PixelRange::Standard) {
                auto surface = Gfx::PaintingSurface::create_with_discardable_pixels(size, text_antialiasing);
                if (surface.is_error())
                    return nullptr;
                return &surface.release_value().leak_ref();
            }
#endif
            auto surface = Gfx::PaintingSurface::try_create_with_size(size, Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, skia_backend_context, {}, text_antialiasing, static_cast<Gfx::PixelRange>(pixel_range), Gfx::PaintingSurface::HostView::Deferred);
            if (surface.is_error())
                return nullptr;
            return &surface.release_value().leak_ref();
        },
        .surface_clear = [](Gfx::PaintingSurface const* surface, RustFFI::TargetState const* start, Gfx::Color color) {
            auto& canvas = *surface->host_view(RustFFI::SurfaceAccess::Draw).getCanvas();
            SkAutoCanvasRestore restore(&canvas, true);
            DisplayListPlayerSkia::apply_target_state(canvas, paint_start_matrix(*start), start->device_clip);
            canvas.clear(Gfx::to_skia_color(color)); },
        .surface_draw_surface = [](Gfx::PaintingSurface const* target, RustFFI::TargetState const* start, Gfx::PaintingSurface const* source, Gfx::IntRect source_rect, Gfx::IntRect target_rect, RustFFI::SurfaceBlend blend, RustFFI::SurfaceSampling sampling) {
            auto image = source->host_image_snapshot();
            if (!image)
                return false;
            SkPaint paint;
            paint.setBlendMode(blend == RustFFI::SurfaceBlend::Source ? SkBlendMode::kSrc : SkBlendMode::kSrcOver);
            auto& canvas = target->host_canvas();
            SkAutoCanvasRestore restore(&canvas, true);
            DisplayListPlayerSkia::apply_target_state(canvas, paint_start_matrix(*start), start->device_clip);
            // Only tiles are drawn filtered.
            Gfx::draw_tile_image_rect(canvas, *image, Gfx::to_skia_rect(source_rect), Gfx::to_skia_rect(target_rect), sampling == RustFFI::SurfaceSampling::Linear, paint);
            return true; },
        .flush_surface = [](Gfx::PaintingSurface const* surface) { DisplayListPlayerSkia::flush(mutable_surface(surface)); },
        .surface_pixels = [](Gfx::PaintingSurface const* surface, bool will_write, RustFFI::FfiSurfacePixels* pixels) { return surface->lend_backing_pixels(*pixels, will_write); },
        .discard_surface_pixels = [](Gfx::PaintingSurface const* surface) { return mutable_surface(surface).discard_pixels(); },
        .begin_painting = [](void* host, u64 context_id, Gfx::PaintingSurface const* surface, RustFFI::TargetState const* start, RustFFI::PaintingResources resources, bool allows_lcd_text, float gain_map_headroom, Compositing::RustFFI::FfiRasterPainter* painter) { *painter = state_of(host).begin_painting(Context { context_id }, mutable_surface(surface), *start, resources, allows_lcd_text, gain_map_headroom); },
        .end_painting = [](void* host) { state_of(host).end_painting(); },
        .glyph_run_font = [](void* host, RustFFI::FfiGlyphRun const* run, RustFFI::FfiGlyphRunFont* font) {
            auto const* drawn_font = state_of(host).font_of_glyph_run(*run);
            if (!drawn_font) {
                *font = {};
                font->drawing = RustFFI::GlyphRunDrawing::UnknownFont;
                return;
            }
            *font = describe_glyph_run_font(*drawn_font, *run); },
        .glyph_run_gfx_font = [](void* host, RustFFI::FfiGlyphRun const* run) -> void const* { return state_of(host).font_of_glyph_run(*run); },
        .canvas_text_coverage = canvas_text_coverage,
        .make_glyph_masks = [](void* host, RustFFI::FfiGlyphRun const* run, Gfx::Color color, ReadonlySpan<RustFFI::FfiGlyphMaskRequest> requests, void* receiver, GlyphMaskReceiver receive) {
            auto const* font = state_of(host).font_of_glyph_run(*run);
            if (!font) {
                for (size_t i = 0; i < requests.size(); ++i)
                    receive(receiver, i, { 0, 0, -1, -1 }, {});
                return;
            }
            make_glyph_masks(*font, *run, color, requests, receiver, receive); },
        .create_store = [](void* host, u64 context_id, RustFFI::StoreKind kind, Gfx::IntSize size, RustFFI::FfiNewStore* new_store) { return state_of(host).create_store(Context { context_id }, kind, size, *new_store); },
        .publish_stores = [](void* host, u64 presentation_id, u64 context_id, bool added, ReadonlySpan<i32> bitmap_ids, ReadonlySpan<void*> images) { state_of(host).publish_stores(PresentationId { presentation_id }, Context { context_id }, added, bitmap_ids, images); },
        .retire_published_stores = [](void* host, u64 presentation_id, u64 context_id, ReadonlySpan<i32> bitmap_ids) { state_of(host).retire_published_stores(PresentationId { presentation_id }, Context { context_id }, bitmap_ids); },
        .create_presentable_surface = [](void*, Gfx::IntSize size, Gfx::PaintingSurface const* like, RustFFI::PixelRange pixel_range, [[maybe_unused]] RustFFI::FfiRendererImage* renderer_image) -> PresentableSurface const* {
#ifdef AK_OS_MACOS
            if (pixel_range == RustFFI::PixelRange::Standard && !like->skia_backend_context() && metal_context_of_renderer_device()) {
                OwnPtr<Gfx::MetalTexture> texture;
                auto surface = create_presentable_surface_on_renderer_device(size, texture);
                if (!surface.is_error() && texture) {
                    *renderer_image = renderer_image_of(move(texture));
                    return &surface.release_value().leak_ref();
                }
            }
#endif
            auto surface = PresentableSurfacePool::create_surface(size, like->skia_backend_context(), static_cast<Gfx::PixelRange>(pixel_range));
            if (surface.is_error())
                return nullptr;
            return &surface.release_value().leak_ref();
        },
        .set_iosurface_content_headroom = []([[maybe_unused]] void* iosurface, [[maybe_unused]] float headroom) {
#ifdef AK_OS_MACOS
            Core::IOSurfaceHandle::from_ref(iosurface).set_content_headroom(headroom);
#endif
        },
        .live_content = [](void* host, u64 context_id, ReadonlySpan<u64> canvas_ids, ReadonlySpan<u64> video_sink_handles, void* receiver, void (*receive)(void*, RustFFI::FfiLiveContent const*)) { state_of(host).report_live_content(Context { context_id }, canvas_ids, video_sink_handles, receiver, receive); },
        .submit_frame = [](void* host, u64, Gfx::PaintingSurface const* surface, bool is_in_texture_of_renderer, int work_done_sync_file) { return state_of(host).submit_frame(const_cast<Gfx::PaintingSurface*>(surface), is_in_texture_of_renderer, work_done_sync_file); },
        .hand_off_once_gpu_work_is_scheduled = [](void* host, u64 token) { state_of(host).hand_off_once_gpu_work_is_scheduled(token); },
        .window_server_gpu_device = [](void* host, RustFFI::FfiWindowServerGpuDevice* device) { return state_of(host).window_server_gpu_device(*device); },
        .wrap_d3d12_resource_as_surface = [](void* host, void* resource, Gfx::IntSize size) { return state_of(host).wrap_d3d12_resource_as_surface(resource, size); },
        .flush_surface_for_presentation = [](Gfx::PaintingSurface const* surface) { flush_surface_for_presentation(mutable_surface(surface)); },
        .finish_gpu_work = [](void* host) { state_of(host).finish_gpu_work(); },
        .purge_unused_gpu_resources_once_idle = [](void*) {
            if (auto skia_backend_context = Gfx::SkiaBackendContext::the_main_thread_context())
                skia_backend_context->purge_unused_resources_once_idle(); },
        .forget_images_of_image_frames = [](void* host, u64 context_id) { state_of(host).presented_context(Context { context_id }).raster_targets.raster_cache().forget_images_of_image_frames(); },
        .log_presented_frame = [](void*, u64 page_id, Gfx::IntRect damage_rect) { log_presented_frame(page_id, damage_rect); },
        .has_stats_log = [](void*) { return Core::StatsLog::the() != nullptr; },
        .log_stats_event = [](void*, ReadonlyBytes name, ReadonlyBytes data) {
            auto* log = Core::StatsLog::the();
            if (!log)
                return;
            auto json = JsonValue::from_string(StringView { data });
            if (!json.is_error() && json.value().is_object())
                log->event(StringView { name }, json.value().as_object()); },
        .release_store_later = [](void* host, u64 context_id, i32 bitmap_id) { state_of(host).release_store_later(Context { context_id }, bitmap_id); },
        .request_vsync = [](void* host, bool has_display_id, u64 display_id, double refresh_rate) { state_of(host).vsync_scheduler_for_display(display_of(has_display_id, display_id)).schedule(refresh_rate); },
        .most_recent_tick_time = [](void* host, bool has_display_id, u64 display_id, i64 now_nanoseconds, double refresh_rate, i64* tick_time_nanoseconds) {
            auto tick_time = state_of(host).vsync_scheduler_for_display(display_of(has_display_id, display_id)).most_recent_tick_time(time_of(now_nanoseconds), refresh_rate);
            if (!tick_time.has_value())
                return false;
            *tick_time_nanoseconds = tick_time->nanoseconds();
            return true; },
        .did_receive_input_that_next_frame_shows = [](void* host, bool has_display_id, u64 display_id) { state_of(host).vsync_scheduler_for_display(display_of(has_display_id, display_id)).did_receive_input_that_next_frame_shows(); },
        .update_video_sinks = [](void* host, void* receiver, void (*receive)(void*, ReadonlySpan<u64>)) {
            auto& state = state_of(host);
            Vector<u64> contexts_with_new_video_frames;
            {
                TemporaryChange collecting { state.m_contexts_with_new_video_frames, &contexts_with_new_video_frames };
                (void)state.update_all_video_sinks();
            }
            receive(receiver, contexts_with_new_video_frames.span()); },
        .context_video_sinks_require_updates = [](void* host, u64 context_id) { return state_of(host).context_video_sinks_require_updates(Context { context_id }); },
        .set_maximum_display_refresh_rate = [](void* host, double refresh_rate) { state_of(host).set_maximum_display_refresh_rate(refresh_rate); },
        .shared_memory_mapper = {
            .map = [](Core::Handle::NativeType descriptor, u64 size, u8** data, size_t* data_size) -> void* {
                auto buffer = Core::AnonymousBuffer::create_from_handle(Core::Handle::adopt(descriptor), size);
                if (buffer.is_error()) {
                    dbgln("Compositor: Could not map shared memory from WebContent: {}", buffer.error());
                    return nullptr;
                }
                if (auto validation = buffer.value().validate_backing_size(); validation.is_error()) {
                    dbgln("Compositor: Could not map shared memory from WebContent: {}", validation.error());
                    return nullptr;
                }
                auto mapping = make<SharedMemoryMapping>(buffer.release_value());
                *data = mapping->buffer.data<u8>();
                *data_size = mapping->buffer.bytes().size();
                return mapping.leak_ptr();
            },
            .unmap = [](void* mapping) { delete static_cast<SharedMemoryMapping*>(mapping); },
        },
        .take_registered_image_frames = [](void* host, u64 context_id, ReadonlySpan<u64> image_frame_ids) { return state_of(host).take_registered_image_frames(Context { context_id }, image_frame_ids); },
        .set_drawn_resources = [](void* host, u64 context_id, RustFFI::FfiDrawnResources const* resources) { state_of(host).set_drawn_resources(Context { context_id }, *resources); },
        .context_holds_fonts = [](void* host, u64 context_id, ReadonlySpan<u64> font_ids) { return state_of(host).context_holds_fonts(Context { context_id }, font_ids); },
        .lend_image_frame_pixels = [](void* host, u64 context_id, u64 image_frame_id, u64 held_pixels_id, bool gain_map, void* receiver, void (*receive)(void*, RustFFI::FfiImageFramePixels const*)) { return state_of(host).lend_image_frame_pixels(Context { context_id }, Compositing::ImageFrameResourceId { image_frame_id }, held_pixels_id, gain_map, receiver, receive); },
        .image_frame_should_force_dark = [](void* host, u64 context_id, u64 image_frame_id) { return state_of(host).image_frame_should_force_dark(Context { context_id }, Compositing::ImageFrameResourceId { image_frame_id }); },
        .lend_video_frame_planes = [](void* host, u64 context_id, u64 sink, u64 held_frame_id, void* receiver, void (*receive)(void*, RustFFI::FfiVideoFramePlanes const*)) { return state_of(host).lend_video_frame_planes(Context { context_id }, Media::VideoSinkHandle { sink }, held_frame_id, receiver, receive); },
        .lend_held_video_frame_planes = [](void* host, u64 client, u64 sink, u64 generation, u64 held_frame_id, void* receiver, void (*receive)(void*, RustFFI::FfiVideoFramePlanes const*)) { return state_of(host).lend_held_video_frame_planes(WebContentClientId { client }, Media::VideoSinkHandle { sink }, generation, held_frame_id, receiver, receive); },
        .request_video_frames_in_memory = [](void* host) { state_of(host).request_video_frames_in_memory(); },
        .canvas_surface = [](void* host, u64 context_id, u64 canvas_id) { return state_of(host).canvas_surface(Context { context_id }, Compositing::CanvasId { canvas_id }); },
        .staged_rasterization_has_resources = [](void* host, u64 client, u64 token, ReadonlySpan<u64> font_ids, ReadonlySpan<u64> image_frame_ids) { return state_of(host).staged_rasterization_has_resources(WebContentClientId { client }, token, font_ids, image_frame_ids); },
        .begin_staged_rasterization = [](void* host, u64 client, u64 token) { return state_of(host).begin_staged_rasterization(WebContentClientId { client }, token); },
        .finish_staged_rasterization = [](void* host, u64 client, u64 token) { state_of(host).finish_staged_rasterization(WebContentClientId { client }, token); },
        .reserve_canvas_ids = [](void* host, u64 count) { return state_of(host).m_canvas_surface_registry.reserve_canvas_ids(count).value(); },
        .create_canvas_2d_context = [](void* host, u64 client, Compositing::CanvasId canvas_id, Gfx::IntSize size, bool alpha, bool will_read_frequently, Web::Bindings::PredefinedColorSpace color_space) { return state_of(host).canvas_host_of(WebContentClientId { client }).create_2d_context(canvas_id, size, alpha, will_read_frequently, Compositing::gfx_color_space_for(color_space)); },
        .destroy_canvas_2d_context = [](void* host, u64 client, Compositing::CanvasId canvas_id) { state_of(host).canvas_host_of(WebContentClientId { client }).destroy_2d_context(canvas_id); },
        .read_back_canvas_2d_pixels = [](void* host, u64 client, Compositing::CanvasId canvas_id, Gfx::IntRect rect, u8 alpha_type, Web::Bindings::PredefinedColorSpace color_space, u8* pixels, size_t pixels_size, Gfx::IntSize* size) {
            VERIFY(Gfx::is_valid_alpha_type(alpha_type));
            auto read_size = state_of(host).canvas_host_of(WebContentClientId { client }).read_back_canvas_2d_pixels(canvas_id, rect, static_cast<Gfx::AlphaType>(alpha_type), Compositing::gfx_color_space_for(color_space), { pixels, pixels_size });
            if (!read_size.has_value())
                return false;
            *size = *read_size;
            return true; },
        .begin_canvas_2d_painting = [](void* host, u64 client, Compositing::CanvasId canvas_id, RustFFI::FfiCanvas2DPainter* painter) { state_of(host).begin_canvas_2d_painting(WebContentClientId { client }, canvas_id, *painter); },
        .end_canvas_2d_painting = [](void* host) { return state_of(host).end_canvas_2d_painting_reporting_whether_video_frames_were_sampled_on_gpu(); },
        .present_canvas_2d_context = [](void* host, u64 client, Compositing::CanvasId canvas_id) { return state_of(host).canvas_host_of(WebContentClientId { client }).try_present_2d_context(canvas_id); },
        .stop_double_buffering_canvas_2d_context = [](void* host, u64 client, Compositing::CanvasId canvas_id) { return state_of(host).canvas_host_of(WebContentClientId { client }).try_stop_double_buffering_2d_context(canvas_id); },
        .resume_double_buffering_canvas_2d_context = [](void* host, u64 client, Compositing::CanvasId canvas_id) { return state_of(host).canvas_host_of(WebContentClientId { client }).try_resume_double_buffering_2d_context(canvas_id); },
        .flush_canvas_2d_contexts = [](void* host, u64 client, ReadonlySpan<Compositing::CanvasId> canvas_ids) { state_of(host).canvas_host_of(WebContentClientId { client }).flush_2d_contexts(canvas_ids); },
        .gl_proc_address = [](void*, char const* name) { return OpenGLContext::address_of_function(name); },
        .create_webgl_context = [](void* host, u64 client, Compositing::CanvasId canvas_id, RustFFI::ContextOptions options) {
            auto version = options.webgl2 ? Compositing::WebGL::WebGLVersion::WebGL2 : Compositing::WebGL::WebGLVersion::WebGL1;
            return state_of(host).canvas_host_of(WebContentClientId { client }).create_webgl_context(canvas_id, version, { .depth = options.depth, .stencil = options.stencil, .antialias = options.antialias, .premultiplied_alpha = options.premultiplied_alpha || !options.alpha }, options.size); },
        .destroy_webgl_context = [](void* host, u64 client, Compositing::CanvasId canvas_id) { state_of(host).canvas_host_of(WebContentClientId { client }).destroy_webgl_context(canvas_id); },
        .make_webgl_context_current = [](void* host, u64 client, Compositing::CanvasId canvas_id, RustFFI::DefaultBuffers* defaults) {
            auto& gl_context = state_of(host).canvas_host_of(WebContentClientId { client }).webgl_context(canvas_id);
            gl_context.make_current();
            *defaults = { .framebuffer = gl_context.default_framebuffer(), .renderbuffer = gl_context.default_renderbuffer(), .resolve_framebuffer = gl_context.resolve_framebuffer() }; },
        .resolve_webgl_drawing_buffer = [](void* host, u64 client, Compositing::CanvasId canvas_id) { state_of(host).canvas_host_of(WebContentClientId { client }).webgl_context(canvas_id).resolve_drawing_buffer(); },
        .set_webgl_drawing_buffer_size = [](void* host, u64 client, Compositing::CanvasId canvas_id, Gfx::IntSize size) { state_of(host).canvas_host_of(WebContentClientId { client }).webgl_context(canvas_id).set_size(size); },
        .present_webgl_context = [](void* host, u64 client, Compositing::CanvasId canvas_id, bool preserve_drawing_buffer, bool show_presented_frame) { return state_of(host).canvas_host_of(WebContentClientId { client }).present_webgl_context(canvas_id, preserve_drawing_buffer, show_presented_frame); },
        .read_back_webgl_drawing_buffer = [](void* host, u64 client, Compositing::CanvasId canvas_id, bool from_presented_frame, Gfx::IntRect rect, u8* pixels, size_t pixels_size, Gfx::IntSize* size) {
            auto read_size = state_of(host).canvas_host_of(WebContentClientId { client }).read_back_webgl_drawing_buffer(canvas_id, from_presented_frame, rect, { pixels, pixels_size });
            if (!read_size.has_value())
                return false;
            *size = *read_size;
            return true; },
        .webgl_can_copy_images_into_textures = [](void* host, u64 client, Compositing::CanvasId canvas_id) { return !RustFFI::compositor_native_pixel_operations_enabled() && state_of(host).canvas_host_of(WebContentClientId { client }).webgl_context(canvas_id).can_copy_images_into_textures(); },
        .held_video_frame = [](void* host, u64 client, u64 sink_handle, u64 generation, RustFFI::FfiCppObject* frame, Gfx::IntSize* size) {
            auto held_frame = state_of(host).canvas_host_of(WebContentClientId { client }).held_video_frame(Media::VideoSinkHandle { sink_handle }, generation);
            if (!held_frame)
                return false;
            *size = held_frame->size().to_type<int>();
            frame->object = make<VideoFrameForRust>(held_frame.release_nonnull()).leak_ptr();
            frame->destroy = [](void* object) { delete static_cast<VideoFrameForRust*>(object); };
            return true; },
        .canvas_2d_image = [](void* host, u64 client, Compositing::CanvasId canvas_id, RustFFI::FfiCppObject* image, Gfx::IntSize* size) {
            auto surface = state_of(host).canvas_host_of(WebContentClientId { client }).canvas_2d_surface(canvas_id);
            if (!surface)
                return false;
            auto sk_image = surface->host_image_snapshot();
            if (!sk_image)
                return false;
            *size = surface->size();
            image->object = make<ImageForRust>(move(sk_image)).leak_ptr();
            image->destroy = [](void* object) { delete static_cast<ImageForRust*>(object); };
            return true; },
        .video_frame_image = [](void* host, void* frame, RustFFI::FfiCppObject* image) {
            auto sk_image = sk_image_from_video_frame(*static_cast<VideoFrameForRust*>(frame)->frame, state_of(host).m_skia_backend_context);
            if (!sk_image)
                return;
            image->object = make<ImageForRust>(move(sk_image)).leak_ptr();
            image->destroy = [](void* object) { delete static_cast<ImageForRust*>(object); }; },
        .copy_image_into_bound_texture = [](void* host, u64 client, Compositing::CanvasId canvas_id, void* image, RustFFI::ImageCopy copy) {
            auto& gl_context = state_of(host).canvas_host_of(WebContentClientId { client }).webgl_context(canvas_id);
            return gl_context.copy_image_into_bound_texture(*static_cast<ImageForRust*>(image)->image, copy.source_size, copy.size, copy.target, copy.level, copy.xoffset, copy.yoffset, copy.flip_y, copy.premultiply_alpha); },
        .convert_image_source_for_webgl = [](void* host, u64 client_id, RustFFI::FfiImageSource source, RustFFI::FfiImageConversion conversion, RustFFI::FfiConvertedPixels* converted) {
            auto* client = state_of(host).web_content_client_if_present(WebContentClientId { client_id });
            VERIFY(client);
            VERIFY(conversion.export_format <= to_underlying(Gfx::ExportFormat::RGBA16F));
            int export_flags = 0;
            if (conversion.flip_y)
                export_flags |= Gfx::ExportFlags::FlipY;
            if (conversion.premultiply_alpha)
                export_flags |= Gfx::ExportFlags::PremultiplyAlpha;
            Optional<Gfx::IntSize> target_size;
            if (conversion.has_target_size)
                target_size = conversion.target_size;
            Gfx::BitmapExportResult pixels;
            auto outcome = client->canvas_host().convert_image_for_webgl_upload(client_id, source, client->registered_image_frames(), static_cast<Gfx::ExportFormat>(conversion.export_format), export_flags, target_size, pixels);
            if (outcome != RustFFI::FfiImageConversionOutcome::Converted)
                return outcome;
            auto owned_pixels = make<ConvertedPixelsForRust>(move(pixels.buffer));
            *converted = {
                .pixels = { .object = owned_pixels.ptr(), .destroy = [](void* object) { delete static_cast<ConvertedPixelsForRust*>(object); } },
                .data = owned_pixels->buffer.data(),
                .size = owned_pixels->buffer.size(),
                .width = pixels.width,
                .height = pixels.height,
            };
            (void)owned_pixels.leak_ptr();
            return RustFFI::FfiImageConversionOutcome::Converted; },
    };
}

}
