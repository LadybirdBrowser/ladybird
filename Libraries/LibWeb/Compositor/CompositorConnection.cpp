/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCompositing/CanvasColorSpace.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibIPC/EncodedBytes.h>
#include <LibWeb/Compositor/CompositorConnection.h>
#include <LibWeb/Compositor/CompositorHost.h>
#include <LibWeb/Compositor/CompositorRustFFI.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/Canvas/PredefinedColorSpace.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/Page/EventHandler.h>
#include <LibWeb/Page/Page.h>

// Defined in Bindings/Rust/src/html/html_canvas_element.rs.
extern "C" void web_html_placeholder_canvas_frame_committed(u64 token_high, u64 token_low, Gfx::IntSize, bool origin_clean);

extern "C" {

void web_webgl_lose_context_of_canvas(u64 canvas_id);
}

namespace Web::Compositor {

static CompositorConnectionClient& client_of(void* client)
{
    return *static_cast<CompositorConnectionClient*>(client);
}

static HTML::LocalNavigable* navigable_of_context(u64 context_id)
{
    for (auto& navigable : HTML::all_local_navigables()) {
        if (navigable.has_compositor_context() && navigable.compositor_context().id() == context_id)
            return &navigable;
    }
    return nullptr;
}

// NB: A page hosting an isolated iframe paints through the context of that local root, not of a traversable.
static void request_rendering_update()
{
    for (auto& navigable : HTML::all_local_navigables()) {
        if (navigable.is_local_root() && navigable.has_compositor_context())
            navigable.page().client().request_frame();
    }
}

static void rendering_opportunity(u64 context_id, i64 frame_time_nanoseconds, double frame_interval_milliseconds, double display_interval_milliseconds, u8 frame_time_kind)
{
    if (auto* navigable = navigable_of_context(context_id); navigable && navigable->is_local_root())
        navigable->page().client().rendering_opportunity(frame_time_nanoseconds, frame_interval_milliseconds, display_interval_milliseconds, static_cast<Compositing::RenderingOpportunityFrameTime>(frame_time_kind));
}

static void animated_content_moved_under_pointer(u64 context_id, i64 frame_time_nanoseconds)
{
    if (auto* navigable = navigable_of_context(context_id))
        navigable->event_handler().note_animated_content_moved_under_pointer(frame_time_nanoseconds);
}

// The scroller belongs to the active document of one of our navigables, which takes the visibility of its scrollbar.
static void overlay_scrollbar_visibility_changed(i64 node_id, u8 kind, u8 pseudo_element_type, bool vertical, bool hidden)
{
    AsyncScrollNodeStableID scroller { .node_id = node_id, .kind = static_cast<AsyncScrollNodeKind>(kind), .pseudo_element_type = pseudo_element_type };
    for (auto& navigable : HTML::all_local_navigables()) {
        if (auto document = navigable.active_document(); document && DOM::RustFFI::rust_dom_document_set_overlay_scrollbar_hidden(document.ptr(), &scroller, vertical, hidden))
            break;
    }
}

static void paint_contexts_for_screenshot(ReadonlySpan<u64> context_ids)
{
    // The compositor names a context before those below it, and each is painted after them, as a rendering update
    // would.
    GC::RootVector<GC::Ref<HTML::LocalNavigable>> navigables;
    for (size_t i = context_ids.size(); i-- > 0;) {
        if (auto* navigable = navigable_of_context(context_ids[i]); navigable && !navigable->has_been_destroyed())
            navigables.append(*navigable);
    }
    GC::RootVector<GC::Ref<Page>> prepared_pages;
    for (auto& navigable : navigables) {
        if (any_of(prepared_pages, [&](auto const& page) { return page.ptr() == &navigable->page(); }))
            continue;
        prepared_pages.append(navigable->page());
        navigable->page().prepare_canvas_contexts_for_compositing();
    }
    // A document that has just loaded may not have painted since, and the screenshot would show the frame it painted
    // before, so paint each one.
    for (auto& navigable : navigables)
        navigable->paint_next_frame_if_needed(DOM::UpdateLayoutReason::ProcessScreenshot);
    // The frames reach the compositor on this connection once the Paint thread has handed them over, ahead of the
    // answer.
    HTML::main_thread_event_loop().take_committed_frames_in();
}

ErrorOr<NonnullRefPtr<CompositorConnection>> CompositorConnection::create(IPC::ChannelEnd<CompositorWebContentClientEndpoint> const& end, CompositorConnectionClient& client, u64 registration)
{
    RustFFI::FfiCompositorConnectionHost host {
        .client = &client,
        .mouse_event = [](void* client, u64 page_id, ReadonlyBytes event) { client_of(client).compositor_forwarded_mouse_event(page_id, MUST(IPC::decode_from_bytes<MouseEvent>(event))); },
        .pinch_event = [](void* client, u64 page_id, ReadonlyBytes event) { client_of(client).compositor_forwarded_pinch_event(page_id, MUST(IPC::decode_from_bytes<PinchEvent>(event))); },
        .did_finish_keyboard_scroll = [](void* client, u64 dispatch_id, bool performed_default_action, u64 const* user_input_scroll_count_with_nothing_to_scroll) { client_of(client).compositor_finished_keyboard_scroll(dispatch_id, performed_default_action, user_input_scroll_count_with_nothing_to_scroll ? *user_input_scroll_count_with_nothing_to_scroll : Optional<u64> {}); },
        .compositor_was_lost = [](void* client) { client_of(client).compositor_was_lost(); },
        .request_video_presentation_channel = [](void* client) { client_of(client).request_video_presentation_channel(); },
        .request_rendering_update = request_rendering_update,
        .rendering_opportunity = rendering_opportunity,
        .animated_content_moved_under_pointer = animated_content_moved_under_pointer,
        .overlay_scrollbar_visibility_changed = overlay_scrollbar_visibility_changed,
        .paint_contexts_for_screenshot = paint_contexts_for_screenshot,
        .did_lose_webgl_context = web_webgl_lose_context_of_canvas,
        .placeholder_canvas_committed = web_html_placeholder_canvas_frame_committed,
    };
    CompositorConnection const* connection = nullptr;
    TRY(end.handle().hand_over_to_rust([&](auto handle) { connection = RustFFI::compositor_connection_create(handle, host, registration); }));
    if (!connection)
        return Error::from_string_literal("Could not take up a connection to the compositor");
    return adopt_ref(const_cast<CompositorConnection&>(*connection));
}

void CompositorConnection::ref() const
{
    RustFFI::compositor_connection_ref(this);
}

void CompositorConnection::unref() const
{
    RustFFI::compositor_connection_unref(this);
}

bool CompositorConnection::is_open() const
{
    return RustFFI::compositor_connection_is_open(this);
}

bool CompositorConnection::can_reach_compositor() const
{
    return RustFFI::compositor_connection_can_reach_compositor(this);
}

void CompositorConnection::stop_telling_client() const
{
    RustFFI::compositor_connection_stop_telling_host(this);
}

void CompositorConnection::after_context_registration(u64 registration) const
{
    RustFFI::compositor_connection_after_context_registration(this, registration);
    RustFFI::render_clock_after_context_registration(registration);
}

void CompositorConnection::present_frames() const
{
    RustFFI::compositor_connection_present_frames(this);
}

void CompositorConnection::set_delay_before_decoding_still_images_smaller_for_testing(Optional<u32> delay_in_milliseconds) const
{
    RustFFI::compositor_connection_set_delay_before_decoding_still_images_smaller_for_testing(this, delay_in_milliseconds.has_value() ? &*delay_in_milliseconds : nullptr);
}

// Shared memory Rust writes a message into, which stays mapped until Rust releases it.
struct SharedBufferForRust {
    AK_ALLOC_WITH_KMALLOC;

    Core::AnonymousBuffer buffer;
};

}

extern "C" WEB_API bool web_compositor_create_shared_buffer(size_t size, Web::Compositor::FfiSharedBuffer* out);
extern "C" WEB_API void web_compositor_shared_buffer_release(void* owner);
extern "C" WEB_API Core::Handle::NativeType web_compositor_shared_buffer_clone_descriptor(void* owner);
extern "C" WEB_API Gfx::DecodedImageFrame* web_compositor_shared_buffer_image_frame(void* owner, i32 width, i32 height, u8 alpha_type, u8 color_space);

extern "C" WEB_API bool web_compositor_create_shared_buffer(size_t size, Web::Compositor::FfiSharedBuffer* out)
{
    // Sealed where the platform supports it, so the receiver cannot be faulted by the file shrinking.
    auto buffer = Core::AnonymousBuffer::create_with_size(size);
    if (buffer.is_error())
        return false;
    auto descriptor = buffer.value().handle().duplicate();
    if (descriptor.is_error())
        return false;
    auto owner = make<Web::Compositor::SharedBufferForRust>(buffer.release_value());
    *out = {
        .data = owner->buffer.data<u8>(),
        .size = owner->buffer.size(),
        .descriptor = descriptor.value().release(),
        .owner = owner.leak_ptr(),
    };
    return true;
}

extern "C" WEB_API void web_compositor_shared_buffer_release(void* owner)
{
    delete static_cast<Web::Compositor::SharedBufferForRust*>(owner);
}

extern "C" WEB_API Core::Handle::NativeType web_compositor_shared_buffer_clone_descriptor(void* owner)
{
    auto descriptor = static_cast<Web::Compositor::SharedBufferForRust*>(owner)->buffer.handle().duplicate();
    if (descriptor.is_error())
        return Core::Handle {}.native();
    return descriptor.value().release();
}

// NB: `AlphaType` of canvas_2d_recorder.rs is a u8 with these values.
static_assert(to_underlying(Gfx::AlphaType::Premultiplied) == 0);
static_assert(to_underlying(Gfx::AlphaType::Unpremultiplied) == 1);

// NB: A color space is the underlying value of a Bindings::PredefinedColorSpace.
extern "C" WEB_API Gfx::DecodedImageFrame* web_compositor_shared_buffer_image_frame(void* owner, i32 width, i32 height, u8 alpha_type, u8 color_space)
{
    VERIFY(Gfx::is_valid_alpha_type(alpha_type));
    auto& buffer = static_cast<Web::Compositor::SharedBufferForRust*>(owner)->buffer;
    auto format = static_cast<Gfx::AlphaType>(alpha_type) == Gfx::AlphaType::Unpremultiplied ? Gfx::BitmapFormat::RGBA8888 : Gfx::BitmapFormat::BGRA8888;
    auto gfx_color_space = Compositing::gfx_color_space_for(Web::HTML::predefined_color_space_from_underlying(color_space));
    auto frame = Gfx::DecodedImageFrame::create_over_shared_memory(buffer, 0, { width, height }, format, static_cast<Gfx::AlphaType>(alpha_type), move(gfx_color_space));
    if (frame.is_error())
        return nullptr;
    return new Gfx::DecodedImageFrame { frame.release_value() };
}
