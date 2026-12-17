/*
 * Copyright (c) 2022, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2025-2026, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Base64.h>
#include <AK/NumericLimits.h>
#include <AK/StdLibExtras.h>
#include <AK/String.h>
#include <AK/StringBuilder.h>
#include <AK/Utf8View.h>
#include <AK/Vector.h>
#include <LibCompositing/CanvasColorSpace.h>
#include <LibCore/Timer.h>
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
#include <LibWeb/ContentSecurityPolicy/BlockingAlgorithms.h>
#include <LibWeb/Crypto/Crypto.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/EventTiming/PerformanceEventTiming.h>
#include <LibWeb/HTML/CanvasRenderingContext2D.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/HTMLImageElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Scripting/Agent.h>
#include <LibWeb/HTML/Scripting/ClassicScript.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/Fetching.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/StructuredSerialize.h>
#include <LibWeb/HTML/Timer.h>
#include <LibWeb/HTML/VisibilityStateEntry.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowOrWorkerGlobalScope.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/HTML/WorkerGlobalScope.h>
#include <LibWeb/HighResolutionTime/Performance.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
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
#include <LibWeb/TrustedTypes/RequireTrustedTypesForDirective.h>
#include <LibWeb/TrustedTypes/TrustedScript.h>
#include <LibWeb/TrustedTypes/TrustedTypePolicy.h>
#include <LibWeb/TrustedTypes/TrustedTypePolicyFactory.h>
#include <LibWeb/WebIDL/AbstractOperations.h>
#include <LibWeb/WebIDL/CallbackType.h>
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
    visitor.visit(m_timers);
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

void WindowOrWorkerGlobalScopeMixin::finalize()
{
    clear_map_of_active_timers();
    if (m_intensive_timer_throttling_grace_timer)
        m_intensive_timer_throttling_grace_timer->stop();
}

// https://html.spec.whatwg.org/multipage/webappapis.html#dom-origin
Utf16String WindowOrWorkerGlobalScopeMixin::origin() const
{
    // The origin getter steps are to return this's relevant settings object's origin, serialized.
    return utf16_string_from_url_ascii(relevant_settings_object(*this).origin().serialize());
}

// https://html.spec.whatwg.org/multipage/webappapis.html#dom-issecurecontext
bool WindowOrWorkerGlobalScopeMixin::is_secure_context() const
{
    // The isSecureContext getter steps are to return true if this's relevant settings object is a secure context, or false otherwise.
    return HTML::is_secure_context(relevant_settings_object(*this));
}

// https://html.spec.whatwg.org/multipage/webappapis.html#dom-crossoriginisolated
bool WindowOrWorkerGlobalScopeMixin::cross_origin_isolated() const
{
    // The crossOriginIsolated getter steps are to return this's relevant settings object's cross-origin isolated capability.
    return relevant_settings_object(*this).cross_origin_isolated_capability() == CanUseCrossOriginIsolatedAPIs::Yes;
}

// https://html.spec.whatwg.org/multipage/webappapis.html#dom-btoa
WebIDL::ExceptionOr<Utf16String> WindowOrWorkerGlobalScopeMixin::btoa(Utf16View data) const
{
    // The btoa(data) method must throw an "InvalidCharacterError" DOMException if data contains any character whose code point is greater than U+00FF.
    Vector<u8> byte_string;
    byte_string.ensure_capacity(data.length_in_code_units());
    for (u32 code_point : data) {
        if (code_point > 0xff)
            return WebIDL::InvalidCharacterError::create("Data contains characters outside the range U+0000 and U+00FF"_utf16);
        byte_string.append(code_point);
    }

    // Otherwise, the user agent must convert data to a byte sequence whose nth byte is the eight-bit representation of the nth code point of data,
    // and then must apply forgiving-base64 encode to that byte sequence and return the result.
    return MUST(encode_base64_to_utf16(byte_string.span()));
}

// https://html.spec.whatwg.org/multipage/webappapis.html#dom-atob
WebIDL::ExceptionOr<Utf16String> WindowOrWorkerGlobalScopeMixin::atob(Utf16View data) const
{
    // 1. Let decodedData be the result of running forgiving-base64 decode on data.
    ByteBuffer decoded_data;
    decoded_data.resize(size_required_to_decode_base64(data));
    auto decode_result = decode_base64_into(data, decoded_data);

    // 2. If decodedData is failure, then throw an "InvalidCharacterError" DOMException.
    if (decode_result.is_error())
        return WebIDL::InvalidCharacterError::create("Input string is not valid base64 data"_utf16);

    // 3. Return decodedData.
    Utf16StringBuilder builder { decoded_data.size() };
    for (auto byte : decoded_data.bytes())
        builder.append_code_unit(byte);
    return builder.to_string();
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

// Invokes the handler of a timer, a Function, given the global scope, whether it is a Window, and the arguments that
// the Rust bindings keep for the timer, or null for none. See Bindings/Rust/src/html/window_or_worker_global_scope.rs.
// NB: The active script, which the Rust bindings find, in Libraries/LibWeb/Bindings/Rust/src/html/microtask_queue.rs.
extern "C" Script* web_html_active_script();

extern "C" void web_html_invoke_timer_handler(WebIDL::CallbackType&, DOM::EventTarget& global_scope, bool is_window, GC::Cell* arguments);

// https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#dom-settimeout
WebIDL::ExceptionOr<i32> WindowOrWorkerGlobalScopeMixin::set_timeout(TimerHandler handler, i32 timeout, GC::Ptr<GC::Cell> arguments, GC::Ptr<GC::Cell> world_realm)
{
    return run_timer_initialization_steps(move(handler), timeout, arguments, world_realm, Repeat::No);
}

// https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#dom-setinterval
WebIDL::ExceptionOr<i32> WindowOrWorkerGlobalScopeMixin::set_interval(TimerHandler handler, i32 timeout, GC::Ptr<GC::Cell> arguments, GC::Ptr<GC::Cell> world_realm)
{
    return run_timer_initialization_steps(move(handler), timeout, arguments, world_realm, Repeat::Yes);
}

// https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#dom-cleartimeout
void WindowOrWorkerGlobalScopeMixin::clear_timeout(i32 id)
{
    // The clearTimeout(id) and clearInterval(id) method steps are to remove this's map of setTimeout and setInterval IDs[id].
    if (m_internal_timer_ids.contains(id))
        return;
    cancel_timeout_steps(id);
}

// https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#dom-clearinterval
void WindowOrWorkerGlobalScopeMixin::clear_interval(i32 id)
{
    clear_timeout(id);
}

void WindowOrWorkerGlobalScopeMixin::cancel_timeout_steps(i32 timer_key)
{
    if (auto timer = m_timers.get(timer_key); timer.has_value())
        timer.value()->stop();
    m_timers.remove(timer_key);
    m_internal_timer_ids.remove(timer_key);
}

void WindowOrWorkerGlobalScopeMixin::clear_map_of_active_timers()
{
    for (auto& it : m_timers)
        it.value->stop();
    m_timers.clear();
    m_internal_timer_ids.clear();
}

// https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#timer-initialisation-steps
WebIDL::ExceptionOr<i32> WindowOrWorkerGlobalScopeMixin::run_timer_initialization_steps(TimerHandler handler, i32 timeout, GC::Ptr<GC::Cell> arguments, GC::Ptr<GC::Cell> world_realm, Repeat repeat, Optional<i32> previous_id)
{
    // 1. If handler is not a Function and previousId was not given:
    // INTEROP: The policies of the page do not govern the strings that script of a wrapper world other than the main
    //          one compiles. The string of a handler of such a world is a script of its realm, so the world skips the
    //          steps that check them, and only takes the data of a TrustedScript.
    // FIXME: An extension world should get the content script policy of its extension.
    if (world_realm) {
        if (auto const* trusted_script = handler.get_pointer<GC::Ref<TrustedTypes::TrustedScript>>())
            handler = (*trusted_script)->to_string();
    } else if (!handler.has<GC::Ref<WebIDL::CallbackType>>() && !previous_id.has_value()) {
        // 1. Let globalName be "Window" if global is a Window object; "WorkerGlobalScope" otherwise.
        // 2. Let methodName be "setInterval" if repeat is true; "setTimeout" otherwise.
        // 3. Let sink be a concatenation of globalName, U+0020 SPACE, and methodName.
        auto sink = [&] {
            if (is<Window>(this_impl()))
                return repeat == Repeat::Yes ? TrustedTypes::InjectionSink::Window_setInterval : TrustedTypes::InjectionSink::Window_setTimeout;
            return repeat == Repeat::Yes ? TrustedTypes::InjectionSink::WorkerGlobalScope_setInterval : TrustedTypes::InjectionSink::WorkerGlobalScope_setTimeout;
        }();

        // 4. Set handler to the result of invoking the get trusted type compliant string algorithm with TrustedScript,
        //    global, handler, sink, and "script".
        handler = TRY(TrustedTypes::get_trusted_type_compliant_string(
            TrustedTypes::TrustedTypeName::TrustedScript,
            relevant_settings_object(*this),
            move(handler).downcast<Utf16String, GC::Ref<TrustedTypes::TrustedScript>>(),
            sink,
            TrustedTypes::Script.view()));

        // 5. Perform EnsureCSPDoesNotBlockStringCompilation(global's relevant realm, « », handler, handler, timer, « »,
        //    handler). If this throws an exception, catch it and return 0.
        // NB: For a timer, EnsureCSPDoesNotBlockStringCompilation skips the steps that check Trusted Types, and throws
        //     if it returns "Blocked".
        auto const& source = handler.get<Utf16String>();
        if (ContentSecurityPolicy::web_content_security_policy_ensure_does_not_block_string_compilation(relevant_settings_object(*this), source.raw_identity(), false) == ContentSecurityPolicy::StringCompilationResult::Blocked)
            return 0;
    }
    auto function_or_string = move(handler).downcast<GC::Ref<WebIDL::CallbackType>, Utf16String>();

    // 2. Let thisArg be global if that is a WorkerGlobalScope object; otherwise let thisArg be the WindowProxy that corresponds to global.

    // 3. If previousId was given, let id be previousId; otherwise, let id be an implementation-defined integer that is greater than zero and does not already exist in global's map of setTimeout and setInterval IDs.
    auto id = previous_id.has_value() ? previous_id.value() : allocate_timer_id();

    // 4. If the surrounding agent's event loop's currently running task is a task that was created by this algorithm,
    //    then let nesting level be the task's timer nesting level. Otherwise, let nesting level be 0.
    // NB: Only a task created by this algorithm, or a microtask run in such a task's checkpoint, carries a nonzero
    //     timer nesting level — so reading the level of whatever task is running covers both cases.
    u32 nesting_level = relevant_agent(*this).event_loop->timer_nesting_level_of_currently_running_task();

    // 5. If timeout is less than 0, then set timeout to 0.
    if (timeout < 0)
        timeout = 0;

    // 6. If nesting level is greater than 5, and timeout is less than 4, then set timeout to 4.
    if (nesting_level > 5 && timeout < 4)
        timeout = 4;

    // A hidden document leaves a timer with no delay alone — the page's own yield points, which Chrome keeps prompt
    // too — and holds every other one back, a timer past nesting level 5 the hardest: a page re-arming timers from
    // their own callbacks is just what a hidden page shouldn't stay busy with (see throttled_timer_delay()).
    auto throttling_class = TimerThrottlingClass::Delayed;
    if (nesting_level > 5)
        throttling_class = TimerThrottlingClass::Chained;
    else if (timeout == 0)
        throttling_class = TimerThrottlingClass::Immediate;

    // 7. Let initiating script be the active script.
    auto const* initiating_script = web_html_active_script();

    // FIXME: 8. Let uniqueHandle be null.

    // 9. Let task be a task that runs the following substeps:
    auto task = GC::create_function(GC::Heap::the(), GC::captures(this_impl(), move(function_or_string), timeout, arguments, world_realm, repeat, id, initiating_script), [](auto& this_object, auto& handler, auto& timeout, auto& arguments, auto& world_realm, auto& repeat, auto& id, auto& initiating_script) {
        auto& self = as<WindowOrWorkerGlobalScopeMixin>(this_object);

        // FIXME: 1. Assert: uniqueHandle is a unique internal value, not null.

        // 2. If id does not exist in global's map of setTimeout and setInterval IDs, then abort these steps.
        if (!self.m_timers.contains(id))
            return;

        // FIXME: 3. If global's map of setTimeout and setInterval IDs[id] does not equal uniqueHandle, then abort these steps.
        // FIXME: 4. Record timing info for timer handler given handler, global's relevant settings object, and repeat.

        handler.visit(
            // 5. If handler is a Function, then invoke handler given arguments and "report", and with callback this value set to thisArg.
            [&](GC::Root<WebIDL::CallbackType> const& callback) {
                // NB: The Rust bindings find thisArg (step 2), and invoke the handler.
                web_html_invoke_timer_handler(*callback, self.this_impl(), is<Window>(self.this_impl()), arguments.ptr());
            },
            // 6. Otherwise:
            [&](Utf16String const& source) {
                // 1. Assert: handler is a string.

                // 2. Let settings object be global's relevant settings object.
                auto& settings_object = relevant_settings_object(self);

                // 3. Let fetch options be the default classic script fetch options.
                auto options = default_script_fetch_options();

                // 4. Let base URL be settings object's API base URL.
                auto base_url = settings_object.api_base_url();

                // 5. If initiating script is not null, then:
                if (initiating_script) {
                    // 1. Set fetch options to a script fetch options whose cryptographic nonce is initiating script's fetch options's cryptographic nonce,
                    //    integrity metadata is the empty string, parser metadata is "not-parser-inserted", credentials mode is initiating script's fetch
                    //    options's credentials mode, referrer policy is initiating script's fetch options's referrer policy, and fetch priority is "auto".
                    auto const& initiating_options = initiating_script->fetch_options();
                    options = ScriptFetchOptions {
                        .cryptographic_nonce = initiating_options.cryptographic_nonce,
                        .integrity_metadata = {},
                        .parser_metadata = Fetch::Infrastructure::Request::ParserMetadata::NotParserInserted,
                        .credentials_mode = initiating_options.credentials_mode,
                        .referrer_policy = initiating_options.referrer_policy,
                        .fetch_priority = Fetch::Infrastructure::Request::Priority::Auto,
                    };

                    // 2. Set base URL to initiating script's base URL.
                    base_url = initiating_script->base_url().value();

                    // Spec Note: The effect of these steps ensures that the string compilation done by setTimeout() and setInterval() behaves equivalently to that
                    //            done by eval(). That is, module script fetches via import() will behave the same in both contexts.
                }

                // 6. Let script be the result of creating a classic script given handler, settings object, base URL, and fetch options.
                // AD-HOC: The settings object of the realm of a wrapper world other than the main one is that of the
                //         principal realm, whose scripts are of the main world. The string of script of that world is
                //         a script of the realm of that world instead.
                auto filename = initiating_script ? initiating_script->filename() : base_url.to_byte_string();
                auto script = ClassicScript::create(move(filename), source, settings_object, move(base_url), 1, ClassicScript::MutedErrors::No, ScriptRegistry::IsInlineSource::No, world_realm);
                script->set_fetch_options(move(options));

                // 7. Run the classic script script.
                (void)script->run();
            });

        // 7. If id does not exist in global's map of setTimeout and setInterval IDs, then abort these steps.
        if (!self.m_timers.contains(id))
            return;

        // FIXME: 8. If global's map of setTimeout and setInterval IDs[id] does not equal uniqueHandle, then abort these steps.

        switch (repeat) {
        // 9. If repeat is true, then perform the timer initialization steps again, given global, handler, timeout, arguments, true, and id.
        case Repeat::Yes:
            MUST(self.run_timer_initialization_steps(handler, timeout, arguments, world_realm, repeat, id));
            break;

        // 10. Otherwise, remove global's map of active timers[id].
        case Repeat::No:
            self.m_timers.remove(id);
            break;
        }
    });

    // 11. Increment nesting level by one.
    nesting_level++;

    // 12. Set task's timer nesting level to nesting level.
    // 13. Let completionStep be an algorithm step which queues a global task on the timer task source given global to run task.
    // NB: The task the event loop runs is the one completionStep queues — so that's what carries step 12's nesting
    //     level. queue_global_task() creates its task internally; so, this queues one by hand to get at it — and a
    //     fresh one per firing.
    auto completion_step = GC::create_function(GC::Heap::the(), GC::captures(this_impl(), task, nesting_level, id), [](auto& this_object, auto& task, auto& nesting_level, auto& id) {
        auto& self = as<WindowOrWorkerGlobalScopeMixin>(this_object);

        // NB: The spec arms a timer's next firing only once its task has run — so only a firing that timer claims
        //     queues one. Queueing the rest would run a burst of callbacks back to back, at a stale nesting level
        //     that keeps them from being clamped, and the burst grows the busier the event loop is.
        auto timer = self.m_timers.get(id);
        if (!timer.has_value() || !(*timer)->claim_firing())
            return;

        GC::Ptr<DOM::Document const> document;
        if (auto* window = as_if<Window>(self.this_impl()))
            document = &window->associated_document();
        auto queued_task = Task::create(Task::Source::TimerTask, document, GC::create_function(GC::Heap::the(), GC::captures(this_object, task, *timer), [](auto& this_object, auto& task, auto& timer) {
            auto& self = as<WindowOrWorkerGlobalScopeMixin>(this_object);
            timer->release_firing();
            HTML::TemporaryExecutionContext execution_context { relevant_settings_object(self), HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };
            task->function()();
        }));
        queued_task->set_timer_nesting_level(nesting_level);
        relevant_agent(self).event_loop->task_queue().add(queued_task);
    });

    // 14. Set uniqueHandle to the result of running steps after a timeout given global, "setTimeout/setInterval",
    //     timeout, and completionStep.
    //     FIXME: run_steps_after_a_timeout() needs to be updated to return a unique internal value that can be used here.
    run_steps_after_a_timeout_impl(timeout, throttling_class, completion_step, id, repeat);

    // FIXME: 15. Set global's map of setTimeout and setInterval IDs[id] to uniqueHandle.

    // 16. Return id.
    return id;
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

// Timer IDs count up from 1, wrapping at the largest i32 and skipping any still in use, since pages clear "every timer"
// by counting down from the ID of a new one.
i32 WindowOrWorkerGlobalScopeMixin::allocate_timer_id()
{
    for (;;) {
        auto id = m_next_timer_id;
        m_next_timer_id = id == NumericLimits<i32>::max() ? 1 : id + 1;
        if (!m_timers.contains(id) && !m_internal_timer_ids.contains(id))
            return id;
    }
}

// https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#run-steps-after-a-timeout
i32 WindowOrWorkerGlobalScopeMixin::run_steps_after_a_timeout(u64 timeout, GC::Ref<GC::Function<void()>> completion_step)
{
    auto timer_key = allocate_timer_id();
    m_internal_timer_ids.set(timer_key);
    run_internal_timer(timer_key, timeout, completion_step);
    return timer_key;
}

void WindowOrWorkerGlobalScopeMixin::run_internal_timer(i32 timer_key, u64 timeout, GC::Ref<GC::Function<void()>> completion_step)
{
    // AD-HOC: A timer waits at most NumericLimits<i32>::max() milliseconds, so a longer timeout waits in parts under
    //         the same timer key.
    auto part = min(timeout, static_cast<u64>(NumericLimits<i32>::max()));
    auto remaining = timeout - part;
    auto complete_part = GC::create_function(GC::Heap::the(), GC::captures(this_impl(), timer_key, remaining, completion_step), [](auto& this_object, auto& timer_key, auto& remaining, auto& completion_step) {
        auto& global_scope = as<WindowOrWorkerGlobalScopeMixin>(this_object);
        global_scope.m_timers.remove(timer_key);
        if (remaining > 0) {
            global_scope.run_internal_timer(timer_key, remaining, completion_step);
            return;
        }
        global_scope.m_internal_timer_ids.remove(timer_key);
        completion_step->function()();
    });
    // NB: A timeout another specification waits on — an idle callback's, an AbortSignal's — isn't one of the page's
    //     own yield points, so a hidden document holds it back like a chained timer, however short it is.
    run_steps_after_a_timeout_impl(static_cast<i32>(part), TimerThrottlingClass::Chained, complete_part, timer_key);
}

void WindowOrWorkerGlobalScopeMixin::run_steps_after_a_timeout_impl(i32 timeout, TimerThrottlingClass throttling_class, GC::Ref<GC::Function<void()>> completion_step, Optional<i32> timer_key, Repeat repeat)
{
    // 1. Assert: if timerKey is given, then the caller of this algorithm is the timer initialization steps. (Other specifications must not pass timerKey.)
    // Note: This is enforced by the caller.

    // NB: Step 5.1 has a Window's timer wait until its associated Document has been fully active for a further
    //     milliseconds milliseconds. A destroyed document is never fully active again — so a timer set on its window
    //     can never fire, and there's nothing to arm: an armed one would only wake the event loop every period to
    //     queue a task that can't run. Blink refuses such a timer outright, and Gecko makes the call a no-op.
    if (auto* window = as_if<Window>(this_impl()); window && window->associated_document().has_been_destroyed())
        return;

    // NB: A hidden document holds a delayed timer back past its deadline to its next wake-up (see
    //     throttled_timer_delay()), so the delay the timer is armed with can differ from the one it was asked for.
    auto deadline = HighResolutionTime::unsafe_shared_current_time() + timeout;
    auto throttled_delay = throttled_timer_delay(throttling_class, deadline);
    if (throttling_class != TimerThrottlingClass::Immediate || repeat == Repeat::Yes)
        m_earliest_timer_deadline = min(m_earliest_timer_deadline, deadline);

    // NB: The intensive tier paces chained timers by their wake-ups (see throttled_timer_delay()), so note when one
    //     runs while the document is hidden.
    Timer::Callback timer_callback = completion_step;
    if (throttling_class == TimerThrottlingClass::Chained) {
        timer_callback = GC::create_function(GC::Heap::the(), GC::captures(this_impl(), completion_step), [](auto& global, auto& completion_step) {
            auto& scope = relevant_window_or_worker_global_scope(global);
            if (scope.timers_are_throttled())
                scope.m_last_chained_timer_wake_up = HighResolutionTime::unsafe_shared_current_time();
            (*completion_step)();
        });
    }

    // NB: We deviate from the spec here slightly by reusing existing timers if a timer_key is provided.
    GC::Ptr<Timer> existing_timer;
    if (timer_key.has_value()) {
        auto result = m_timers.get(timer_key.value());
        if (result.has_value()) {
            existing_timer = result.value().ptr();
            existing_timer->set_callback(timer_callback);
            existing_timer->set_throttling_class(throttling_class);
            existing_timer->set_deadline(deadline);
            // A throttled delay runs from now to the wake-up, so the timer restarts on it; unthrottled, a repeating
            // timer keeps the schedule it's on (see below).
            if (throttled_delay.has_value())
                existing_timer->restart(*throttled_delay);
            else
                existing_timer->set_interval(timeout);
        }
    } else {
        // 2. If timerKey is not given, then set it to a new unique non-numeric value.
        timer_key = allocate_timer_id();
    }

    // FIXME: 3. Let startTime be the current high resolution time given global.

    // NB: For repeating timers (setInterval), we use a repeating Core::Timer to reduce drift.
    // The next firing is based on when the timer was supposed to fire, not when the callback
    // completed. The task callback still calls run_timer_initialization_steps to update nesting
    // levels and potentially clamp the interval.
    auto repeating = repeat == Repeat::Yes ? Timer::Repeating::Yes : Timer::Repeating::No;
    auto timer = existing_timer ? GC::Ref { *existing_timer } : Timer::create(throttled_delay.value_or(timeout), timer_callback, timer_key.value(), repeating, throttling_class, deadline);

    // FIXME: 4. Set global's map of active timers[timerKey] to startTime plus milliseconds.
    m_timers.set(timer_key.value(), timer);

    // FIXME: 5. Run the following steps in parallel:
    // FIXME:    1. If global is a Window object, wait until global's associated Document has been fully active for a further milliseconds milliseconds (not necessarily consecutively).
    //              Otherwise, global is a WorkerGlobalScope object; wait until milliseconds milliseconds have passed with the worker not suspended (not necessarily consecutively).
    // FIXME:    2. Wait until any invocations of this algorithm that had the same global and orderingIdentifier, that started before this one, and whose milliseconds is equal to or less than this one's, have completed.
    // FIXME:    3. Optionally, wait a further implementation-defined length of time.
    // FIXME:    4. Perform completionSteps.
    // FIXME:    5. If timerKey is a non-numeric value, remove global's map of active timers[timerKey].

    // NB: Don't restart an already-active repeating timer. It's already firing on schedule and
    // restarting it would cause drift (next fire = now + interval instead of previous fire + interval).
    if (!existing_timer) {
        // OPTIMIZATION: A timer with no delay has nothing to wait for. Unless a timer that expired before this one started
        //               still waits for the platform event loop, it needs no pass through that loop, so its task comes
        //               before the tasks queued after this. One that does not repeat needs no clock at all.
        bool can_fire_now = throttling_class == TimerThrottlingClass::Immediate && !has_expired_timer_yet_to_fire(deadline);
        if (!can_fire_now || repeating == Timer::Repeating::Yes)
            timer->start();
        if (can_fire_now)
            timer->fire_now();
    }
}

// NB: An expired timer's firing comes from the platform event loop, and its task goes ahead of those of the timers that
//     started after it expired. m_earliest_timer_deadline never comes after the real earliest deadline, so this only
//     looks through the timers after that deadline has passed.
bool WindowOrWorkerGlobalScopeMixin::has_expired_timer_yet_to_fire(double now)
{
    if (now < m_earliest_timer_deadline)
        return false;
    m_earliest_timer_deadline = NumericLimits<double>::max();
    for (auto& it : m_timers) {
        if (it.value->is_active() && !it.value->has_queued_firing())
            m_earliest_timer_deadline = min(m_earliest_timer_deadline, it.value->deadline());
    }
    return now >= m_earliest_timer_deadline;
}

// A delay for Core::Timer: whole milliseconds, never negative, and no more than it can hold.
static i32 timer_delay_from(double milliseconds)
{
    return static_cast<i32>(min(ceil(max(milliseconds, 0.0)), static_cast<double>(NumericLimits<i32>::max())));
}

// Whether the document holds its timers back at all. A document takes its visibility state from its navigable when
// that activates it; until then — while it's still being populated, e.g. — the state is the default, hidden. So only
// a fully active document counts as hidden here.
bool WindowOrWorkerGlobalScopeMixin::document_is_hidden() const
{
    auto const* window = as_if<Window>(this_impl());
    if (!window)
        return false;
    auto& document = window->associated_document();
    return document.is_fully_active() && document.hidden();
}

// Whether the document holds its timers back right now: it's hidden, and it isn't playing audio — a document playing
// audio is doing what the user asked of it, as a music player is, so it keeps its timers, as it does in Chrome. The
// background page of an extension keeps its timers as well, as it does in Firefox: it is never shown, and the extension
// does its work there, which pages and the popup of the extension may be waiting for.
bool WindowOrWorkerGlobalScopeMixin::timers_are_throttled() const
{
    if (!document_is_hidden())
        return false;
    auto& document = as<Window>(this_impl()).associated_document();
    return !document.is_playing_audio() && document.page().extension_view_type() != WebExtensions::ExtensionViewType::BackgroundPage;
}

// A hidden document runs a delayed timer only at a wake-up. The wake-ups are one wake-up interval apart, on a grid
// aligned to the time origin of the page's local root document — the same grid for every frame of the page, so all
// of their timers run in one wake-up rather than each frame's in its own — and the timer runs at the first wake-up
// at or after its deadline. Once the document has been hidden for the grace period, a chained timer runs only at an
// intensive wake-up, an intensive interval apart on the same grid — though the next ordinary wake-up will do when no
// chained timer has run for an intensive interval, so a page that wakes rarely isn't made to wait a whole one for a
// single wake-up. That's Chrome's rule too. Returns the delay that takes the timer to its wake-up, or nothing when the
// timer runs at its deadline as usual: the document is visible or playing audio or is the background page of an
// extension, the timer has no delay, or the global is not a Window.
Optional<i32> WindowOrWorkerGlobalScopeMixin::throttled_timer_delay(TimerThrottlingClass throttling_class, double deadline) const
{
    if (throttling_class == TimerThrottlingClass::Immediate || !timers_are_throttled())
        return {};

    auto& document = as<Window>(this_impl()).associated_document();
    auto grid_origin = [&] {
        if (auto navigable = document.navigable()) {
            if (auto root_document = navigable->local_root()->active_document())
                return relevant_settings_object(*root_document).time_origin();
        }
        return relevant_settings_object(document).time_origin();
    }();
    auto wake_up_at_or_after = [&](double time, double interval) {
        return grid_origin + ceil((time - grid_origin) / interval) * interval;
    };

    auto now = HighResolutionTime::unsafe_shared_current_time();
    auto due = max(now, deadline);
    auto interval = m_hidden_document_timer_wake_up_interval;
    auto wake_up = wake_up_at_or_after(due, interval);
    if (throttling_class == TimerThrottlingClass::Chained && m_chained_timers_intensively_throttled) {
        auto intensive_interval = m_intensive_timer_wake_up_interval;
        auto ordinary_wake_up_from = m_last_chained_timer_wake_up.has_value() ? max(due, *m_last_chained_timer_wake_up + intensive_interval) : due;
        wake_up = min(wake_up_at_or_after(due, intensive_interval), wake_up_at_or_after(ordinary_wake_up_from, interval));
    }
    return timer_delay_from(wake_up - now);
}

// Re-arms every timer still on the clock for the wake-up it's due at now (see throttled_timer_delay()).
void WindowOrWorkerGlobalScopeMixin::realign_timers()
{
    auto now = HighResolutionTime::unsafe_shared_current_time();
    for (auto& [id, timer] : m_timers) {
        // A timer that has fired and has its task queued is done with the clock.
        if (!timer->is_active())
            continue;
        auto delay = throttled_timer_delay(timer->throttling_class(), timer->deadline());
        timer->restart(delay.value_or(timer_delay_from(timer->deadline() - now)));
    }
}

// The page visibility change steps for timers: every timer still on the clock is re-armed for the document's new
// visibility — a hidden document's delayed timers wait for their wake-up, and a visible document's fire at their own
// deadlines, right away if those have passed. And the grace period before a hidden document's chained timers move
// to the intensive tier starts over whenever the document hides, playing audio or not, and is off while it's
// visible. Which grace period applies is decided as the document hides — the shorter one if it had finished loading
// by then, the longer one if it was still loading — so a document that finishes loading while hidden keeps the
// longer one, as in Chrome.
void WindowOrWorkerGlobalScopeMixin::document_visibility_state_changed(Badge<DOM::Document>)
{
    m_chained_timers_intensively_throttled = false;
    if (document_is_hidden()) {
        if (!m_intensive_timer_throttling_grace_timer) {
            m_intensive_timer_throttling_grace_timer = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(0), [this] {
                m_chained_timers_intensively_throttled = true;
                realign_timers();
            });
        }
        auto& document = as<Window>(this_impl()).associated_document();
        auto grace_period = document.readiness() == DocumentReadyState::Complete
            ? m_intensive_timer_throttling_grace_period_once_loaded
            : m_intensive_timer_throttling_grace_period_while_loading;
        m_intensive_timer_throttling_grace_timer->restart(AK::Duration::from_milliseconds(timer_delay_from(grace_period)));
    } else if (m_intensive_timer_throttling_grace_timer) {
        m_intensive_timer_throttling_grace_timer->stop();
    }
    realign_timers();
}

// A document that starts or stops playing audio while hidden loses or regains its throttling (see
// timers_are_throttled()); the grace period keeps running either way.
void WindowOrWorkerGlobalScopeMixin::document_audio_play_state_changed(Badge<DOM::Document>)
{
    realign_timers();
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

extern "C" void web_html_window_or_worker_global_scope_register_permission_status(EnvironmentSettingsObject& global_settings_object, DOM::EventTarget* status);

void web_html_window_or_worker_global_scope_register_permission_status(EnvironmentSettingsObject& global_settings_object, DOM::EventTarget* status)
{
    if (auto* global_scope = HTML::global_window_or_worker_global_scope_if_any(global_settings_object))
        global_scope->register_permission_status(*status);
}

extern "C" i32 web_html_window_or_worker_global_scope_run_steps_after_a_timeout(EnvironmentSettingsObject& global_settings_object, u64 milliseconds, void* cell, void (*steps)(void*));
extern "C" void web_html_window_or_worker_global_scope_cancel_timeout_steps(EnvironmentSettingsObject& global_settings_object, i32 timer_key);

i32 web_html_window_or_worker_global_scope_run_steps_after_a_timeout(EnvironmentSettingsObject& global_settings_object, u64 milliseconds, void* cell, void (*steps)(void*))
{
    auto* scope = HTML::global_window_or_worker_global_scope_if_any(global_settings_object);
    VERIFY(scope);
    return scope->run_steps_after_a_timeout(milliseconds, GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *static_cast<GC::Cell*>(cell) }, steps), [](auto& cell, auto& steps) {
        steps(cell.ptr());
    }));
}

void web_html_window_or_worker_global_scope_cancel_timeout_steps(EnvironmentSettingsObject& global_settings_object, i32 timer_key)
{
    auto* scope = HTML::global_window_or_worker_global_scope_if_any(global_settings_object);
    VERIFY(scope);
    scope->cancel_timeout_steps(timer_key);
}

}
