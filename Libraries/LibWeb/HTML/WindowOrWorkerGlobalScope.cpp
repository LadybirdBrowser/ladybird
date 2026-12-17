/*
 * Copyright (c) 2022, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2025-2026, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/StdLibExtras.h>
#include <AK/String.h>
#include <AK/StringBuilder.h>
#include <AK/Utf8View.h>
#include <AK/Vector.h>
#include <LibCompositing/CanvasColorSpace.h>
#include <LibFetch/Loader/LoaderConfig.h>
#include <LibGC/Function.h>
#include <LibGC/Heap.h>
#include <LibGC/HeapVector.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibGfx/ScalingMode.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/Bindings/MessagePort.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/Compositor/CompositorHost.h>
#include <LibWeb/Crypto/Crypto.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/EventTiming/PerformanceEventTiming.h>
#include <LibWeb/HTML/CanvasRenderingContext2D.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/HTMLImageElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/StructuredSerialize.h>
#include <LibWeb/HTML/VisibilityStateEntry.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowOrWorkerGlobalScope.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/HTML/WorkerGlobalScope.h>
#include <LibWeb/HighResolutionTime/Performance.h>
#include <LibWeb/IndexedDB/IDBFactory.h>
#include <LibWeb/Infra/SerializedURL.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Page/RenderingStats.h>
#include <LibWeb/Painting/PaintingRustBridge.h>
#include <LibWeb/Platform/EventLoopPlugin.h>
#include <LibWeb/Platform/ImageCodecPlugin.h>
#include <LibWeb/SVG/SVGDecodedImageData.h>
#include <LibWeb/SVG/SVGImageElement.h>
#include <LibWeb/ServiceWorker/CacheStorage.h>
#include <LibWeb/TrustedTypes/TrustedTypePolicyFactory.h>
#include <LibWeb/WebIDL/AbstractOperations.h>
#include <LibWeb/WebIDL/DOMException.h>
#include <LibWeb/WebIDL/ExceptionOr.h>
#include <LibWebCommon/Infra/Strings.h>
#include <LibWebCommon/WebIDL/Types.h>

namespace Web::HTML {

WindowOrWorkerGlobalScopeMixin::~WindowOrWorkerGlobalScopeMixin() = default;

void WindowOrWorkerGlobalScopeMixin::register_permission_status(DOM::EventTarget& status)
{
    m_permission_statuses.append(status);
}

void WindowOrWorkerGlobalScopeMixin::visit_edges(GC::Cell::Visitor& visitor)
{
    visitor.visit(m_indexed_db);
    visitor.visit(m_strongly_referenced_broadcast_channels);
    visitor.visit(m_objects_with_pending_activity);

    // A PermissionStatus with a change listener must stay alive while its global does, so the listener can hear of a
    // change even when nothing else refers to the status.
    m_permission_statuses.remove_all_matching([](auto const& status) { return !status; });
    for (auto const& status : m_permission_statuses) {
        if (status->has_event_listener(EventNames::change))
            visitor.visit(*status);
    }
    visitor.visit(m_crypto);
    visitor.visit(m_cache_storage);
    visitor.visit(m_trusted_type_policy_factory);
}

extern "C" {
// Defined in Bindings/Rust/src/html/exports.rs.
void web_rust_event_source_forcibly_close_all(EnvironmentSettingsObject&);
// Defined in Bindings/Rust/src/performance_timeline/exports.rs.
HighResolutionTime::Performance* web_rust_performance_timeline_performance(EnvironmentSettingsObject&);
void web_rust_performance_timeline_queue_performance_entry(EnvironmentSettingsObject&, PerformanceTimeline::PerformanceEntry*);
void web_rust_performance_timeline_add_performance_entry(EnvironmentSettingsObject&, PerformanceTimeline::PerformanceEntry*, bool check_if_performance_buffer_is_full);
}

static Compositor::CompositorHost* compositor_host_for(EnvironmentSettingsObject& settings_object)
{
    Page* page = nullptr;
    auto& global_scope = global_window_or_worker_global_scope(settings_object);
    if (auto* window = as_if<Window>(global_scope.this_impl()))
        page = &window->page();
    else if (auto* worker = as_if<WorkerGlobalScope>(global_scope.this_impl()))
        page = worker->page();
    if (!page || !page->has_compositor_host())
        return nullptr;
    return &page->compositor_host();
}

// NB: This has the layout of DecodedFrameSlot in Bindings/Rust/src/html/create_image_bitmap.rs, which owns the frame.
struct DecodedFrameSlot {
    Gfx::DecodedImageFrame* frame { nullptr };
    bool decoded { false };
};

// What Bindings/Rust/src/html/create_image_bitmap.rs asks of LibWeb.
extern "C" {
Gfx::DecodedImageFrame* web_html_scale_image_frame(EnvironmentSettingsObject&, Gfx::DecodedImageFrame const&, i32 width, i32 height, u8 scaling_mode, bool flip);
Gfx::DecodedImageFrame* web_html_image_frame_reinterpreted_in_srgb(Gfx::DecodedImageFrame const&);
void web_html_begin_image_decode_for_image_bitmap(EnvironmentSettingsObject&, GC::Cell* token);
void web_html_decode_image_for_image_bitmap(u8 const* data, size_t size, GC::Cell* token, DecodedFrameSlot* slot, GC::Cell* cell, void (*steps)(void*));
}

Gfx::DecodedImageFrame* web_html_scale_image_frame(EnvironmentSettingsObject& settings_object, Gfx::DecodedImageFrame const& frame, i32 width, i32 height, u8 raw_scaling_mode, bool flip)
{
    VERIFY(raw_scaling_mode >= to_underlying(Gfx::ScalingMode::Bilinear) && raw_scaling_mode <= to_underlying(Gfx::ScalingMode::NearestNeighbor));
    auto scaling_mode = static_cast<Gfx::ScalingMode>(raw_scaling_mode);
    auto* compositor_host = compositor_host_for(settings_object);
    if (!compositor_host)
        return nullptr;
    auto output = Gfx::Bitmap::create_shareable(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, { width, height });
    if (output.is_error())
        return nullptr;
    // NB: The pixels are scaled as they are, through a view of the frame in sRGB that shares its pixels, and the scaled
    //     frame is in the color space of the frame.
    auto input = frame.with_pixels_reinterpreted_in({});
    if (!Painting::rasterize_image_frame(*compositor_host, input, output.value()->rect().to_type<float>(), scaling_mode, output.value()))
        return nullptr;
    if (flip) {
        auto& bitmap = *output.value();
        for (i32 y = 0; y < bitmap.height() / 2; ++y) {
            auto* top_row = bitmap.scanline(y);
            auto* bottom_row = bitmap.scanline(bitmap.height() - y - 1);
            for (i32 x = 0; x < bitmap.width(); ++x)
                AK::swap(top_row[x], bottom_row[x]);
        }
    }
    auto scaled = Gfx::DecodedImageFrame::create(*output.release_value(), frame.color_space());
    if (scaled.is_error())
        return nullptr;
    return new Gfx::DecodedImageFrame { scaled.release_value() };
}

Gfx::DecodedImageFrame* web_html_image_frame_reinterpreted_in_srgb(Gfx::DecodedImageFrame const& frame)
{
    return new Gfx::DecodedImageFrame { frame.with_pixels_reinterpreted_in({}) };
}

void web_html_begin_image_decode_for_image_bitmap(EnvironmentSettingsObject& settings_object, GC::Cell* token)
{
    if (!Core::StatsLog::the())
        return;
    if (auto* window = as_if<HTML::Window>(settings_object.global_object_impl()))
        begin_rendering_pending_operation(token, window->associated_document(), RenderingPendingReason::ImageDecodes);
}

void web_html_decode_image_for_image_bitmap(u8 const* data, size_t size, GC::Cell* token, DecodedFrameSlot* slot, GC::Cell* cell, void (*steps)(void*))
{
    auto on_failed_decode = [token, cell = GC::Root(*cell), steps](Error&) {
        if (Core::StatsLog::the())
            end_rendering_pending_operation(token);
        steps(cell.ptr());
    };
    auto on_successful_decode = [token, cell = GC::Root(*cell), steps, slot](Web::Platform::DecodedImage& result) -> ErrorOr<void> {
        // NB: Only the first frame is used, so an animation the decoder opened is stopped right away.
        if (result.session_id != 0)
            Web::Platform::ImageCodecPlugin::the().stop_animation_decode(result.session_id);
        if (Core::StatsLog::the())
            end_rendering_pending_operation(token);
        slot->decoded = true;
        if (auto frame = Gfx::DecodedImageFrame::create(*result.frames.take_first().bitmap, result.color_space); !frame.is_error())
            slot->frame = new Gfx::DecodedImageFrame { frame.release_value() };
        steps(cell.ptr());
        return {};
    };
    (void)Web::Platform::ImageCodecPlugin::the().decode_image({ data, size }, {}, move(on_successful_decode), move(on_failed_decode));
}

void WindowOrWorkerGlobalScopeMixin::queue_performance_entry(GC::Ref<PerformanceTimeline::PerformanceEntry> new_entry)
{
    web_rust_performance_timeline_queue_performance_entry(relevant_settings_object(*this), new_entry.ptr());
}

void WindowOrWorkerGlobalScopeMixin::add_performance_entry(GC::Ref<PerformanceTimeline::PerformanceEntry> new_entry, CheckIfPerformanceBufferIsFull check_if_performance_buffer_is_full)
{
    web_rust_performance_timeline_add_performance_entry(relevant_settings_object(*this), new_entry.ptr(), check_if_performance_buffer_is_full == CheckIfPerformanceBufferIsFull::Yes);
}

void WindowOrWorkerGlobalScopeMixin::forcibly_close_all_event_sources()
{
    web_rust_event_source_forcibly_close_all(relevant_settings_object(*this));
}

void WindowOrWorkerGlobalScopeMixin::add_strong_reference_to_broadcast_channel(GC::Ref<DOM::EventTarget> channel)
{
    m_strongly_referenced_broadcast_channels.set(channel);
}

void WindowOrWorkerGlobalScopeMixin::remove_strong_reference_to_broadcast_channel(GC::Ref<DOM::EventTarget> channel)
{
    m_strongly_referenced_broadcast_channels.remove(channel);
}

void WindowOrWorkerGlobalScopeMixin::close_all_idb_connections()
{
    IndexedDB::close_all_database_connections(relevant_settings_object(*this));
}

void WindowOrWorkerGlobalScopeMixin::set_has_pending_activity(DOM::EventTarget& object, bool has_pending_activity)
{
    if (has_pending_activity)
        m_objects_with_pending_activity.set(object);
    else
        m_objects_with_pending_activity.remove(object);
}

bool WindowOrWorkerGlobalScopeMixin::has_pending_activity(DOM::EventTarget const& object) const
{
    return m_objects_with_pending_activity.contains(const_cast<DOM::EventTarget&>(object));
}

// Defined in Bindings/Rust/src/web_sockets/web_socket.rs.
extern "C" bool web_web_socket_make_disappear_all(EnvironmentSettingsObject&);

WindowOrWorkerGlobalScopeMixin::AffectedAnyWebSockets WindowOrWorkerGlobalScopeMixin::make_disappear_all_web_sockets()
{
    // NB: The WebSockets of the realm are in Rust, which makes them disappear.
    if (web_web_socket_make_disappear_all(relevant_settings_object(*this)))
        return AffectedAnyWebSockets::Yes;
    return AffectedAnyWebSockets::No;
}

// Defined in Bindings/Rust/src/html/timers.rs.
extern "C" void web_html_clear_map_of_active_timers(EnvironmentSettingsObject&);

void WindowOrWorkerGlobalScopeMixin::clear_map_of_active_timers()
{
    web_html_clear_map_of_active_timers(relevant_settings_object(*this));
}

// https://w3c.github.io/hr-time/#dom-windoworworkerglobalscope-performance
GC::Ref<HighResolutionTime::Performance> WindowOrWorkerGlobalScopeMixin::performance()
{
    return *web_rust_performance_timeline_performance(relevant_settings_object(*this));
}

GC::Ref<IndexedDB::IDBFactory> WindowOrWorkerGlobalScopeMixin::indexed_db()
{
    if (!m_indexed_db)
        m_indexed_db = IndexedDB::IDBFactory::create(relevant_settings_object(*this));
    return *m_indexed_db;
}

// https://w3c.github.io/webcrypto/#dom-windoworworkerglobalscope-crypto
GC::Ref<Crypto::Crypto> WindowOrWorkerGlobalScopeMixin::crypto()
{
    if (!m_crypto)
        m_crypto = Crypto::Crypto::create();
    return GC::Ref { *m_crypto };
}

// https://w3c.github.io/ServiceWorker/#cache-storage-interface
GC::Ref<ServiceWorker::CacheStorage> WindowOrWorkerGlobalScopeMixin::caches()
{
    if (!m_cache_storage)
        m_cache_storage = ServiceWorker::CacheStorage::create();
    return GC::Ref { *m_cache_storage };
}

// https://w3c.github.io/trusted-types/dist/spec/#extensions-to-the-windoworworkerglobalscope-interface
GC::Ref<TrustedTypes::TrustedTypePolicyFactory> WindowOrWorkerGlobalScopeMixin::trusted_types()
{
    if (!m_trusted_type_policy_factory)
        m_trusted_type_policy_factory = TrustedTypes::TrustedTypePolicyFactory::create(relevant_settings_object(*this));
    return *m_trusted_type_policy_factory;
}

extern "C" {

// Called by Bindings/Rust/src/html/window_or_worker_global_scope.rs.
TrustedTypes::TrustedTypePolicyFactory* web_html_window_or_worker_global_scope_trusted_types(EnvironmentSettingsObject& global_settings_object);

TrustedTypes::TrustedTypePolicyFactory* web_html_window_or_worker_global_scope_trusted_types(EnvironmentSettingsObject& global_settings_object)
{
    auto* global = HTML::global_window_or_worker_global_scope_if_any(global_settings_object);
    VERIFY(global);
    return global->trusted_types().ptr();
}
}

// https://html.spec.whatwg.org/multipage/webappapis.html#windoworworkerglobalscope-mixin:extract-an-origin
Optional<URL::Origin> WindowOrWorkerGlobalScopeMixin::window_or_worker_global_scope_extract_an_origin() const
{
    auto relevant_origin = relevant_settings_object(*this).origin();

    // 1. If this's relevant settings object's origin is not same origin-domain with the entry settings object's origin, then return null.
    if (!relevant_origin.is_same_origin_domain(entry_settings_object().origin()))
        return {};

    // 2. Return this's relevant settings object's origin.
    return relevant_origin;
}

static bool s_experimental_interfaces_exposed = false;

void WindowOrWorkerGlobalScopeMixin::set_experimental_interfaces_exposed(bool exposed)
{
    s_experimental_interfaces_exposed = exposed;
}

bool WindowOrWorkerGlobalScopeMixin::expose_experimental_interfaces()
{
    return s_experimental_interfaces_exposed;
}

// A site-compatibility rule can expose a gated interface or member to the documents and workers it matches, without
// exposing it to the web at large. The rule is keyed by the environment's top-level site and its own, so it holds for
// the lifetime of that global, the same way the global switch does.
bool WindowOrWorkerGlobalScopeMixin::expose_experimental_interface(EnvironmentSettingsObject const& settings, StringView name)
{
    if (s_experimental_interfaces_exposed)
        return true;

    // NB: A Window's interfaces are set up before it has a document to take the origin of.
    auto origin = settings.creation_url.origin();
    auto top_level_origin = settings.top_level_origin.value_or(origin);
    return current_loader_config()->config.exposes_experimental_interface(top_level_origin, origin, name);
}

}

namespace Web::HTML {

extern "C" DOM::EventTarget* web_html_set_in_error_reporting_mode(Bindings::Wrappable* global, bool enter);

// Sets the in error reporting mode of the global, the wrappable of a global object, if it is a Window or a
// WorkerGlobalScope. When entering the mode, returns its EventTarget if it was not in the mode already, and null
// otherwise.
DOM::EventTarget* web_html_set_in_error_reporting_mode(Bindings::Wrappable* global, bool enter)
{
    WindowOrWorkerGlobalScopeMixin* global_scope = nullptr;
    if (auto* window = as_if<Window>(global))
        global_scope = window;
    else if (auto* worker_global_scope = as_if<WorkerGlobalScope>(global))
        global_scope = worker_global_scope;
    if (!global_scope)
        return nullptr;
    if (!enter) {
        global_scope->set_in_error_reporting_mode(false);
        return nullptr;
    }
    if (global_scope->is_in_error_reporting_mode())
        return nullptr;
    global_scope->set_in_error_reporting_mode(true);
    return &global_scope->this_impl();
}

// What the timers of a Window, in Bindings/Rust/src/html/timers.rs, read of its associated Document.
enum TimerDocumentState : u8 {
    TimerDocumentDestroyed = 1 << 0,
    TimerDocumentLoaded = 1 << 1,
    TimerDocumentHidden = 1 << 2,
    TimerDocumentThrottled = 1 << 3,
};

extern "C" u8 web_html_window_timer_document_state(Window&, double* wake_up_grid_origin);

// Writes the origin of the grid of the wake-ups that a hidden document holds its timers back to, when it does.
u8 web_html_window_timer_document_state(Window& window, double* wake_up_grid_origin)
{
    auto& document = window.associated_document();
    u8 state = 0;
    if (document.has_been_destroyed())
        state |= TimerDocumentDestroyed;
    if (document.readiness() == DocumentReadyState::Complete)
        state |= TimerDocumentLoaded;

    // NB: A document takes its visibility state from its navigable when that activates it; until then — while it's
    //     still being populated, e.g. — the state is the default, hidden. So only a fully active document counts as
    //     hidden here.
    if (!document.is_fully_active() || !document.hidden())
        return state;
    state |= TimerDocumentHidden;

    // NB: A document playing audio is doing what the user asked of it, as a music player is, so it keeps its timers,
    //     as it does in other browsers. The background page of an extension keeps its timers as well: it is never
    //     shown, and the extension does its work there, which pages and the popup of the extension may be waiting for.
    if (document.is_playing_audio() || document.page().extension_view_type() == WebExtensions::ExtensionViewType::BackgroundPage)
        return state;
    state |= TimerDocumentThrottled;

    // NB: The grid is aligned to the time origin of the page's local root document, the same grid for every frame of
    //     the page, so all of their timers run in one wake-up rather than each frame's in its own.
    *wake_up_grid_origin = [&] {
        if (auto navigable = document.navigable()) {
            if (auto root_document = navigable->local_root()->active_document())
                return relevant_settings_object(*root_document).time_origin();
        }
        return relevant_settings_object(document).time_origin();
    }();
    return state;
}

extern "C" void web_html_window_or_worker_global_scope_register_permission_status(EnvironmentSettingsObject& global_settings_object, DOM::EventTarget* status);

void web_html_window_or_worker_global_scope_register_permission_status(EnvironmentSettingsObject& global_settings_object, DOM::EventTarget* status)
{
    if (auto* global_scope = HTML::global_window_or_worker_global_scope_if_any(global_settings_object))
        global_scope->register_permission_status(*status);
}

}
