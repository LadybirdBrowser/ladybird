/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16String.h>
#include <LibGC/RootVector.h>
#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/Realm.h>
#include <LibWeb/Bindings/CSS.h>
#include <LibWeb/Bindings/MessagePort.h>
#include <LibWeb/Bindings/RustSerialization.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/CSS/CSSStyleProperties.h>
#include <LibWeb/CSS/MediaQueryList.h>
#include <LibWeb/CSS/Screen.h>
#include <LibWeb/CSS/VisualViewport.h>
#include <LibWeb/CookieStore/CookieStore.h>
#include <LibWeb/Crypto/Crypto.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/HTML/BarProp.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/CustomElements/CustomElementRegistry.h>
#include <LibWeb/HTML/DedicatedWorkerGlobalScope.h>
#include <LibWeb/HTML/External.h>
#include <LibWeb/HTML/History.h>
#include <LibWeb/HTML/Location.h>
#include <LibWeb/HTML/Navigation.h>
#include <LibWeb/HTML/Navigator.h>
#include <LibWeb/HTML/RemoteWindow.h>
#include <LibWeb/HTML/Scripting/ExceptionReporter.h>
#include <LibWeb/HTML/SharedWorkerGlobalScope.h>
#include <LibWeb/HTML/Storage.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/HTML/WorkerGlobalScope.h>
#include <LibWeb/HighResolutionTime/Performance.h>
#include <LibWeb/IndexedDB/IDBFactory.h>
#include <LibWeb/RequestIdleCallback/IdleDeadline.h>
#include <LibWeb/Selection/Selection.h>
#include <LibWeb/ServiceWorker/CacheStorage.h>
#include <LibWeb/ServiceWorker/ServiceWorkerGlobalScope.h>
#include <LibWeb/Speech/SpeechSynthesis.h>
#include <LibWeb/TrustedTypes/TrustedScript.h>
#include <LibWeb/TrustedTypes/TrustedTypePolicyFactory.h>
#include <LibWeb/WebIDL/AbstractOperations.h>
#include <LibWeb/WebIDL/CallbackType.h>
#include <LibWeb/WebIDL/Promise.h>

// NB: The engine functions that the Rust bindings of the members of Window and of the worker global scopes call. The
//     Rust bindings check the this value and pass the start of its cell, the DOM::EventTarget of the global scope, and
//     whether it is a Window where a member of WindowOrWorkerGlobalScope runs on either.

namespace Web::HTML {

enum class WindowMetric : u8 {
    InnerWidth,
    InnerHeight,
    ScrollX,
    ScrollY,
    ScreenX,
    ScreenY,
    OuterWidth,
    OuterHeight,
    DevicePixelRatio,
};

enum class WindowMoveOrResize : u8 {
    MoveTo,
    MoveBy,
    ResizeTo,
    ResizeBy,
};

enum class GlobalScopeObject : u8 {
    History,
    Navigation,
    Locationbar,
    Menubar,
    Personalbar,
    Scrollbars,
    Statusbar,
    Toolbar,
    FrameElement,
    Navigator,
    CookieStore,
    Screen,
    VisualViewport,
    Event,
    External,
    SpeechSynthesis,
    LocalStorage,
    SessionStorage,
    Crypto,
    Performance,
    IndexedDB,
    Caches,
    TrustedTypes,
    WorkerLocation,
    WorkerNavigator,
    ServiceWorkerCookieStore,
    Document,
};

enum class WindowCrossOriginValue : u8 {
    Window,
    Self,
    Location,
    Closed,
    Frames,
    Length,
    Top,
    Opener,
    Parent,
};

enum class WindowCrossOriginSteps : u8 {
    Close,
    Focus,
    Blur,
};

enum class GlobalScopeString : u8 {
    WindowName,
    WindowStatus,
    Origin,
    WorkerName,
};

enum class GlobalScopeBoolean : u8 {
    OriginAgentCluster,
    IsSecureContext,
    CrossOriginIsolated,
};

enum class WindowScroll : u8 {
    Scroll,
    ScrollBy,
};

enum class TimerHandlerKind : u8 {
    String,
    Function,
    TrustedScript,
};

static Window& as_window(DOM::EventTarget* target)
{
    return static_cast<Window&>(*target);
}

static WorkerGlobalScope& as_worker_global_scope(DOM::EventTarget* target)
{
    return static_cast<WorkerGlobalScope&>(*target);
}

static WindowOrWorkerGlobalScopeMixin& as_window_or_worker_global_scope(DOM::EventTarget* target, bool is_window)
{
    if (is_window)
        return as_window(target);
    return as_worker_global_scope(target);
}

// The completion of a result, whose exception is thrown in the current realm, as the bindings throw it.
static JSCompletion completion_of(JS::VM& vm, WebIDL::ExceptionOr<JS::Value> result)
{
    return Bindings::completion_to_abi(*vm.current_realm(), move(result));
}

template<typename T>
static JS::Value wrapped(JS::Realm& realm, GC::Ref<T> object)
{
    return wrap(Bindings::host_defined_wrapper_world(realm), realm, object).ptr();
}

template<typename T>
static JS::Value wrapped(JS::Realm& realm, GC::Ptr<T> object)
{
    if (!object)
        return JS::js_null();
    return wrapped(realm, GC::Ref { *object });
}

static JS::Value window_proxy_value(JS::Realm& realm, GC::Ptr<WindowProxy const> window_proxy)
{
    if (!window_proxy)
        return JS::js_null();
    if (auto browsing_context = window_proxy->associated_browsing_context())
        return &browsing_context->window_proxy_for(Bindings::host_defined_wrapper_world(realm), realm)->object();
    return &const_cast<WindowProxy&>(*window_proxy).object();
}

// NB: Invokes an animation frame callback with « now », and reports what it throws in the realm. The Rust bindings
//     implement it, in Libraries/LibWeb/Bindings/Rust/src/html/window_or_worker_global_scope.rs.
extern "C" void web_html_invoke_animation_frame_callback(JS::VM&, WebIDL::CallbackType&, double now, JS::Realm&);

extern "C" {
double web_html_window_metric(DOM::EventTarget*, WindowMetric);
void web_html_window_move_or_resize(DOM::EventTarget*, WindowMoveOrResize, i32, i32);
JSCompletion web_html_global_scope_object(DOM::EventTarget*, bool is_window, JS::Realm*, GlobalScopeObject);
CSS::FontFaceSet* web_html_worker_global_scope_fonts(DOM::EventTarget*);
CustomElementRegistry* web_html_window_custom_elements(DOM::EventTarget*);
FlatPtr web_html_global_scope_string(DOM::EventTarget*, bool is_window, GlobalScopeString);
void web_html_global_scope_set_string(DOM::EventTarget*, GlobalScopeString, FlatPtr);
bool web_html_global_scope_boolean(DOM::EventTarget*, bool is_window, GlobalScopeBoolean);
void web_html_window_stop(DOM::EventTarget*);
void web_html_window_print(DOM::EventTarget*);
void web_html_window_alert(DOM::EventTarget*, FlatPtr message);
bool web_html_window_confirm(DOM::EventTarget*, FlatPtr message);
bool web_html_window_prompt(DOM::EventTarget*, FlatPtr message, FlatPtr default_, FlatPtr* result);
bool web_html_window_find(DOM::EventTarget*, FlatPtr string);
JSCompletion web_html_window_open(DOM::EventTarget*, JS::Realm*, FlatPtr url, FlatPtr target, FlatPtr features);
JSValue web_html_window_cross_origin_value(DOM::EventTarget*, RemoteWindow*, JS::Realm*, WindowCrossOriginValue);
void web_html_window_cross_origin_steps(DOM::EventTarget*, RemoteWindow*, WindowCrossOriginSteps);
RemoteNavigable* web_html_remote_window_navigable(RemoteWindow*);
JSCompletion web_html_window_set_opener(DOM::EventTarget*, JS::Realm*, JSValue);
void* web_html_window_get_computed_style(DOM::EventTarget*, DOM::Element*, bool has_pseudo_element, FlatPtr pseudo_element);
CSS::MediaQueryList* web_html_window_match_media(DOM::EventTarget*, FlatPtr query);
Selection::Selection* web_html_window_get_selection(DOM::EventTarget*);
void web_html_window_scroll(DOM::EventTarget*, WindowScroll, u8 behavior, bool has_left, double left, bool has_top, double top, WebIDL::Promise*);
void web_html_window_scroll_to_coordinates(DOM::EventTarget*, WindowScroll, double x, double y, WebIDL::Promise*);
u32 web_html_window_request_idle_callback(DOM::EventTarget*, WebIDL::CallbackType*, bool has_timeout, u32 timeout);
void web_html_window_cancel_idle_callback(DOM::EventTarget*, u32);
JSCompletion web_html_global_scope_request_animation_frame(DOM::EventTarget*, bool is_window, WebIDL::CallbackType*);
JSCompletion web_html_global_scope_cancel_animation_frame(DOM::EventTarget*, bool is_window, u32);
void web_html_global_scope_report_error(DOM::EventTarget*, bool is_window, JSValue);
JSCompletion web_html_global_scope_btoa(DOM::EventTarget*, bool is_window, FlatPtr data, FlatPtr* result);
JSCompletion web_html_global_scope_atob(DOM::EventTarget*, bool is_window, FlatPtr data, FlatPtr* result);
JSCompletion web_html_global_scope_set_timer(DOM::EventTarget*, bool is_window, TimerHandlerKind, FlatPtr string, void* handler, i32 timeout, JSValue const* arguments, size_t argument_count, bool repeat, i32* id);
void web_html_global_scope_clear_timer(DOM::EventTarget*, bool is_window, i32 id, bool repeat);
void web_html_global_scope_queue_microtask(DOM::EventTarget*, bool is_window, WebIDL::CallbackType*);
JSCompletion web_html_worker_global_scope_import_scripts(DOM::EventTarget*, FlatPtr const* urls, size_t count);
JSCompletion web_html_dedicated_worker_global_scope_post_message(DOM::EventTarget*, JS::Realm*, JSValue message, JSObject* const* transfer, size_t count);
void web_html_worker_global_scope_close(DOM::EventTarget*, bool is_dedicated);
}

double web_html_window_metric(DOM::EventTarget* target, WindowMetric metric)
{
    auto& window = as_window(target);
    switch (metric) {
    case WindowMetric::InnerWidth:
        return window.inner_width();
    case WindowMetric::InnerHeight:
        return window.inner_height();
    case WindowMetric::ScrollX:
        return window.scroll_x();
    case WindowMetric::ScrollY:
        return window.scroll_y();
    case WindowMetric::ScreenX:
        return window.screen_x();
    case WindowMetric::ScreenY:
        return window.screen_y();
    case WindowMetric::OuterWidth:
        return window.outer_width();
    case WindowMetric::OuterHeight:
        return window.outer_height();
    case WindowMetric::DevicePixelRatio:
        return window.device_pixel_ratio();
    }
    VERIFY_NOT_REACHED();
}

void web_html_window_move_or_resize(DOM::EventTarget* target, WindowMoveOrResize kind, i32 x, i32 y)
{
    auto& window = as_window(target);
    switch (kind) {
    case WindowMoveOrResize::MoveTo:
        return window.move_to(x, y);
    case WindowMoveOrResize::MoveBy:
        return window.move_by(x, y);
    case WindowMoveOrResize::ResizeTo:
        return window.resize_to(x, y);
    case WindowMoveOrResize::ResizeBy:
        return window.resize_by(x, y);
    }
    VERIFY_NOT_REACHED();
}

JSCompletion web_html_global_scope_object(DOM::EventTarget* target, bool is_window, JS::Realm* realm, GlobalScopeObject which)
{
    auto& vm = realm->vm();
    auto value = [&]() -> WebIDL::ExceptionOr<JS::Value> {
        switch (which) {
        case GlobalScopeObject::History:
            return wrapped(*realm, as_window(target).history());
        case GlobalScopeObject::Navigation:
            return wrapped(*realm, as_window(target).navigation());
        case GlobalScopeObject::Locationbar:
            return wrapped(*realm, as_window(target).locationbar());
        case GlobalScopeObject::Menubar:
            return wrapped(*realm, as_window(target).menubar());
        case GlobalScopeObject::Personalbar:
            return wrapped(*realm, as_window(target).personalbar());
        case GlobalScopeObject::Scrollbars:
            return wrapped(*realm, as_window(target).scrollbars());
        case GlobalScopeObject::Statusbar:
            return wrapped(*realm, as_window(target).statusbar());
        case GlobalScopeObject::Toolbar:
            return wrapped(*realm, as_window(target).toolbar());
        case GlobalScopeObject::FrameElement:
            return wrapped(*realm, GC::Ptr { const_cast<DOM::Element*>(as_window(target).frame_element().ptr()) });
        case GlobalScopeObject::Navigator:
            return wrapped(*realm, as_window(target).navigator());
        case GlobalScopeObject::CookieStore:
            return wrapped(*realm, as_window(target).cookie_store());
        case GlobalScopeObject::Screen:
            return wrapped(*realm, as_window(target).screen());
        case GlobalScopeObject::VisualViewport:
            return wrapped(*realm, as_window(target).visual_viewport());
        case GlobalScopeObject::Event: {
            auto event = as_window(target).event();
            if (!event.has<GC::Ref<DOM::Event>>())
                return JS::js_undefined();
            return wrapped(*realm, event.get<GC::Ref<DOM::Event>>());
        }
        case GlobalScopeObject::External:
            return wrapped(*realm, as_window(target).external());
        case GlobalScopeObject::SpeechSynthesis:
            return wrapped(*realm, as_window(target).speech_synthesis());
        case GlobalScopeObject::LocalStorage:
            return wrapped(*realm, TRY(as_window(target).local_storage()));
        case GlobalScopeObject::SessionStorage:
            return wrapped(*realm, TRY(as_window(target).session_storage()));
        case GlobalScopeObject::WorkerLocation:
            return wrapped(*realm, as_worker_global_scope(target).location());
        case GlobalScopeObject::WorkerNavigator:
            return wrapped(*realm, as_worker_global_scope(target).navigator());
        case GlobalScopeObject::ServiceWorkerCookieStore:
            return wrapped(*realm, static_cast<ServiceWorker::ServiceWorkerGlobalScope&>(*target).cookie_store());
        case GlobalScopeObject::Document:
            return wrapped(*realm, GC::Ref { const_cast<DOM::Document&>(*as_window(target).document()) });
        default:
            break;
        }
        auto& global_scope = as_window_or_worker_global_scope(target, is_window);
        switch (which) {
        case GlobalScopeObject::Crypto:
            return wrapped(*realm, global_scope.crypto());
        case GlobalScopeObject::Performance:
            return wrapped(*realm, global_scope.performance());
        case GlobalScopeObject::IndexedDB:
            return wrapped(*realm, global_scope.indexed_db());
        case GlobalScopeObject::Caches:
            return wrapped(*realm, global_scope.caches());
        case GlobalScopeObject::TrustedTypes:
            return wrapped(*realm, global_scope.trusted_types());
        default:
            VERIFY_NOT_REACHED();
        }
    }();
    return completion_of(vm, move(value));
}

FlatPtr web_html_global_scope_string(DOM::EventTarget* target, bool is_window, GlobalScopeString which)
{
    switch (which) {
    case GlobalScopeString::WindowName:
        return as_window(target).name().to_raw_leaked();
    case GlobalScopeString::WindowStatus:
        return as_window(target).status().to_raw_leaked();
    case GlobalScopeString::Origin:
        return as_window_or_worker_global_scope(target, is_window).origin().to_raw_leaked();
    case GlobalScopeString::WorkerName:
        return as_worker_global_scope(target).name().to_raw_leaked();
    }
    VERIFY_NOT_REACHED();
}

void web_html_global_scope_set_string(DOM::EventTarget* target, GlobalScopeString which, FlatPtr raw_value)
{
    auto value = Utf16String::from_raw(raw_value);
    switch (which) {
    case GlobalScopeString::WindowName:
        return as_window(target).set_name(value);
    case GlobalScopeString::WindowStatus:
        return as_window(target).set_status(value);
    default:
        VERIFY_NOT_REACHED();
    }
}

bool web_html_global_scope_boolean(DOM::EventTarget* target, bool is_window, GlobalScopeBoolean which)
{
    switch (which) {
    case GlobalScopeBoolean::OriginAgentCluster:
        return as_window(target).origin_agent_cluster();
    case GlobalScopeBoolean::IsSecureContext:
        return as_window_or_worker_global_scope(target, is_window).is_secure_context();
    case GlobalScopeBoolean::CrossOriginIsolated:
        return as_window_or_worker_global_scope(target, is_window).cross_origin_isolated();
    }
    VERIFY_NOT_REACHED();
}

void web_html_window_stop(DOM::EventTarget* target)
{
    as_window(target).stop();
}

void web_html_window_print(DOM::EventTarget* target)
{
    as_window(target).print();
}

void web_html_window_alert(DOM::EventTarget* target, FlatPtr message)
{
    as_window(target).alert(Utf16String::from_raw(message));
}

bool web_html_window_confirm(DOM::EventTarget* target, FlatPtr message)
{
    return as_window(target).confirm(Utf16String::from_raw(message));
}

bool web_html_window_prompt(DOM::EventTarget* target, FlatPtr message, FlatPtr default_, FlatPtr* result)
{
    *result = 0;
    auto answer = as_window(target).prompt(Utf16String::from_raw(message), Utf16String::from_raw(default_));
    if (!answer.has_value())
        return false;
    *result = answer.release_value().to_raw_leaked();
    return true;
}

bool web_html_window_find(DOM::EventTarget* target, FlatPtr string)
{
    return as_window(target).find(Utf16String::from_raw(string));
}

JSCompletion web_html_window_open(DOM::EventTarget* target, JS::Realm* realm, FlatPtr url, FlatPtr window_target, FlatPtr features)
{
    auto result = as_window(target).open(Utf16String::from_raw(url), Utf16String::from_raw(window_target), Utf16String::from_raw(features));
    if (result.is_exception())
        return completion_of(realm->vm(), result.release_error());
    return completion_of(realm->vm(), window_proxy_value(*realm, result.release_value()));
}

JSValue web_html_window_cross_origin_value(DOM::EventTarget* target, RemoteWindow* remote_window, JS::Realm* realm, WindowCrossOriginValue which)
{
    // NB: A RemoteWindow declares the members that cross-origin access allows as Window does.
    auto value = [&](auto& window) -> JS::Value {
        switch (which) {
        case WindowCrossOriginValue::Window:
            return window_proxy_value(*realm, window.window());
        case WindowCrossOriginValue::Self:
            return window_proxy_value(*realm, window.self());
        case WindowCrossOriginValue::Location:
            return wrapped(*realm, window.location());
        case WindowCrossOriginValue::Closed:
            return JS::Value(window.closed());
        case WindowCrossOriginValue::Frames:
            return window_proxy_value(*realm, window.frames());
        case WindowCrossOriginValue::Length:
            return JS::Value(window.length());
        case WindowCrossOriginValue::Top:
            return window_proxy_value(*realm, window.top());
        case WindowCrossOriginValue::Opener:
            return window.opener();
        case WindowCrossOriginValue::Parent:
            return window_proxy_value(*realm, window.parent());
        }
        VERIFY_NOT_REACHED();
    };
    if (remote_window)
        return JS::HostABI::value_to_abi(value(*remote_window));
    return JS::HostABI::value_to_abi(value(as_window(target)));
}

void web_html_window_cross_origin_steps(DOM::EventTarget* target, RemoteWindow* remote_window, WindowCrossOriginSteps which)
{
    auto steps = [&](auto& window) {
        switch (which) {
        case WindowCrossOriginSteps::Close:
            return window.close();
        case WindowCrossOriginSteps::Focus:
            return window.focus();
        case WindowCrossOriginSteps::Blur:
            return window.blur();
        }
        VERIFY_NOT_REACHED();
    };
    if (remote_window)
        return steps(*remote_window);
    return steps(as_window(target));
}

RemoteNavigable* web_html_remote_window_navigable(RemoteWindow* remote_window)
{
    return remote_window->post_message_target().ptr();
}

JSCompletion web_html_window_set_opener(DOM::EventTarget* target, JS::Realm* realm, JSValue value)
{
    auto result = as_window(target).set_opener(JS::HostABI::value_from_abi(value));
    if (result.is_exception())
        return completion_of(realm->vm(), result.release_error());
    return completion_of(realm->vm(), JS::js_undefined());
}

void* web_html_window_get_computed_style(DOM::EventTarget* target, DOM::Element* element, bool has_pseudo_element, FlatPtr pseudo_element)
{
    Optional<Utf16String> pseudo_element_string;
    if (has_pseudo_element)
        pseudo_element_string = Utf16String::from_raw(pseudo_element);
    return &as_window(target).get_computed_style(*element, pseudo_element_string)->ensure_owner();
}

CSS::FontFaceSet* web_html_worker_global_scope_fonts(DOM::EventTarget* target)
{
    return as_worker_global_scope(target).fonts().ptr();
}

CustomElementRegistry* web_html_window_custom_elements(DOM::EventTarget* target)
{
    return as_window(target).custom_elements().ptr();
}

CSS::MediaQueryList* web_html_window_match_media(DOM::EventTarget* target, FlatPtr query)
{
    return MUST(as_window(target).match_media(Utf16String::from_raw(query))).ptr();
}

Selection::Selection* web_html_window_get_selection(DOM::EventTarget* target)
{
    return as_window(target).get_selection().ptr();
}

void web_html_window_scroll(DOM::EventTarget* target, WindowScroll kind, u8 behavior, bool has_left, double left, bool has_top, double top, WebIDL::Promise* promise)
{
    HTML::ScrollToOptions options;
    options.behavior = static_cast<Bindings::ScrollBehavior>(behavior);
    if (has_left)
        options.left = left;
    if (has_top)
        options.top = top;
    if (kind == WindowScroll::Scroll)
        return as_window(target).scroll(options, promise);
    as_window(target).scroll_by(options, promise);
}

void web_html_window_scroll_to_coordinates(DOM::EventTarget* target, WindowScroll kind, double x, double y, WebIDL::Promise* promise)
{
    if (kind == WindowScroll::Scroll)
        return as_window(target).scroll(x, y, promise);
    as_window(target).scroll_by(x, y, promise);
}

u32 web_html_window_request_idle_callback(DOM::EventTarget* target, WebIDL::CallbackType* callback, bool has_timeout, u32 timeout)
{
    // NB: A plain GC reference rather than a GC::Root, for the same reason as in
    //     web_html_global_scope_request_animation_frame() below: the window's idle callback lists trace the handler, so
    //     the callback lives exactly as long as the window's document.
    auto handler = GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *callback }), [](GC::Ref<WebIDL::CallbackType>& callback, GC::Ref<RequestIdleCallback::IdleDeadline> deadline) -> JS::Completion {
        auto& callback_realm = callback->callback->shape().realm();
        return WebIDL::invoke_callback(*callback, {}, { { wrap(Bindings::host_defined_wrapper_world(callback_realm), callback_realm, deadline) } });
    });
    Optional<u32> options_timeout;
    if (has_timeout)
        options_timeout = timeout;
    return as_window(target).request_idle_callback(handler, options_timeout);
}

void web_html_window_cancel_idle_callback(DOM::EventTarget* target, u32 handle)
{
    as_window(target).cancel_idle_callback(handle);
}

JSCompletion web_html_global_scope_request_animation_frame(DOM::EventTarget* target, bool is_window, WebIDL::CallbackType* callback)
{
    auto& vm = callback->callback->vm();
    if (!is_window) {
        auto handle = static_cast<DedicatedWorkerGlobalScope&>(*target).request_animation_frame(*callback);
        if (handle.is_exception())
            return completion_of(vm, handle.release_error());
        return completion_of(vm, JS::Value(handle.release_value()));
    }

    // NB: The handler captures the callback as a plain GC reference, not a GC::Root: the driver that stores the
    //     handler belongs to the window, so the callback lives exactly as long as the window's document. A root here
    //     would keep a callback that never runs (a hidden document gets no animation frames) alive for the life of
    //     the process, and with it the window, its document, and everything the document holds.
    auto handler = GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *callback }), [](GC::Ref<WebIDL::CallbackType>& callback, double now) {
        web_html_invoke_animation_frame_callback(callback->vm(), *callback, now, callback->callback->shape().realm());
    });
    return completion_of(vm, JS::Value(as_window(target).request_animation_frame(handler)));
}

JSCompletion web_html_global_scope_cancel_animation_frame(DOM::EventTarget* target, bool is_window, u32 handle)
{
    auto& vm = target->vm();
    if (!is_window) {
        auto result = static_cast<DedicatedWorkerGlobalScope&>(*target).cancel_animation_frame(handle);
        if (result.is_exception())
            return completion_of(vm, result.release_error());
        return completion_of(vm, JS::js_undefined());
    }
    as_window(target).cancel_animation_frame(handle);
    return completion_of(vm, JS::js_undefined());
}

void web_html_global_scope_report_error(DOM::EventTarget* target, bool is_window, JSValue error)
{
    as_window_or_worker_global_scope(target, is_window).report_error(JS::HostABI::value_from_abi(error));
}

static JSCompletion string_completion(JS::VM& vm, WebIDL::ExceptionOr<Utf16String> result, FlatPtr* out)
{
    *out = 0;
    if (result.is_exception())
        return completion_of(vm, result.release_error());
    *out = result.release_value().to_raw_leaked();
    return completion_of(vm, JS::js_undefined());
}

JSCompletion web_html_global_scope_btoa(DOM::EventTarget* target, bool is_window, FlatPtr data, FlatPtr* result)
{
    auto string = Utf16String::from_raw(data);
    return string_completion(target->vm(), as_window_or_worker_global_scope(target, is_window).btoa(string), result);
}

JSCompletion web_html_global_scope_atob(DOM::EventTarget* target, bool is_window, FlatPtr data, FlatPtr* result)
{
    auto string = Utf16String::from_raw(data);
    return string_completion(target->vm(), as_window_or_worker_global_scope(target, is_window).atob(string), result);
}

JSCompletion web_html_global_scope_set_timer(DOM::EventTarget* target, bool is_window, TimerHandlerKind kind, FlatPtr string, void* handler, i32 timeout, JSValue const* arguments, size_t argument_count, bool repeat, i32* id)
{
    *id = 0;
    auto& vm = target->vm();
    TimerHandler timer_handler = [&]() -> TimerHandler {
        switch (kind) {
        case TimerHandlerKind::String:
            return Utf16String::from_raw(string);
        case TimerHandlerKind::Function:
            return GC::Ref { *static_cast<WebIDL::CallbackType*>(handler) };
        case TimerHandlerKind::TrustedScript:
            return GC::Ref { *static_cast<TrustedTypes::TrustedScript*>(handler) };
        }
        VERIFY_NOT_REACHED();
    }();
    GC::RootVector<JS::Value> timer_arguments;
    timer_arguments.ensure_capacity(argument_count);
    for (size_t i = 0; i < argument_count; ++i)
        timer_arguments.unchecked_append(JS::HostABI::value_from_abi(arguments[i]));
    auto& global_scope = as_window_or_worker_global_scope(target, is_window);
    auto result = repeat ? global_scope.set_interval(move(timer_handler), timeout, move(timer_arguments))
                         : global_scope.set_timeout(move(timer_handler), timeout, move(timer_arguments));
    if (result.is_exception())
        return completion_of(vm, result.release_error());
    *id = result.release_value();
    return completion_of(vm, JS::js_undefined());
}

void web_html_global_scope_clear_timer(DOM::EventTarget* target, bool is_window, i32 id, bool repeat)
{
    auto& global_scope = as_window_or_worker_global_scope(target, is_window);
    if (repeat)
        return global_scope.clear_interval(id);
    global_scope.clear_timeout(id);
}

void web_html_global_scope_queue_microtask(DOM::EventTarget* target, bool is_window, WebIDL::CallbackType* callback)
{
    as_window_or_worker_global_scope(target, is_window).queue_microtask(*callback);
}

JSCompletion web_html_worker_global_scope_import_scripts(DOM::EventTarget* target, FlatPtr const* urls, size_t count)
{
    Vector<Utf16String> url_strings;
    url_strings.ensure_capacity(count);
    for (size_t i = 0; i < count; ++i)
        url_strings.unchecked_append(Utf16String::from_raw(urls[i]));
    auto result = as_worker_global_scope(target).import_scripts(url_strings);
    if (result.is_exception())
        return completion_of(target->vm(), result.release_error());
    return completion_of(target->vm(), JS::js_undefined());
}

JSCompletion web_html_dedicated_worker_global_scope_post_message(DOM::EventTarget* target, JS::Realm* realm, JSValue message, JSObject* const* transfer, size_t count)
{
    GC::RootVector<GC::Ref<JS::Object>> transfer_objects;
    transfer_objects.ensure_capacity(count);
    for (size_t i = 0; i < count; ++i)
        transfer_objects.unchecked_append(*JS::HostABI::object_from_abi(transfer[i]));
    auto result = static_cast<DedicatedWorkerGlobalScope&>(*target).post_message(*realm, JS::HostABI::value_from_abi(message), transfer_objects);
    if (result.is_exception())
        return completion_of(realm->vm(), result.release_error());
    return completion_of(realm->vm(), JS::js_undefined());
}

void web_html_worker_global_scope_close(DOM::EventTarget* target, bool is_dedicated)
{
    if (is_dedicated)
        return static_cast<DedicatedWorkerGlobalScope&>(*target).close();
    static_cast<SharedWorkerGlobalScope&>(*target).close();
}

}
