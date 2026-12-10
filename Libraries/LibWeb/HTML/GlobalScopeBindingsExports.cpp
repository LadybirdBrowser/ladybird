/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16String.h>
#include <LibGC/RootVector.h>
#include <LibWeb/Bindings/CSS.h>
#include <LibWeb/Bindings/MessagePort.h>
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
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/HTML/BarProp.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/CustomElements/CustomElementRegistry.h>
#include <LibWeb/HTML/DedicatedWorkerGlobalScope.h>
#include <LibWeb/HTML/External.h>
#include <LibWeb/HTML/History.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Location.h>
#include <LibWeb/HTML/Navigation.h>
#include <LibWeb/HTML/Navigator.h>
#include <LibWeb/HTML/RemoteWindow.h>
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
#include <LibWeb/ServiceWorker/Clients.h>
#include <LibWeb/ServiceWorker/ServiceWorker.h>
#include <LibWeb/ServiceWorker/ServiceWorkerGlobalScope.h>
#include <LibWeb/ServiceWorker/ServiceWorkerRegistration.h>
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
    ServiceWorkerRegistration,
    ServiceWorker,
    ServiceWorkerClients,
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

// NB: An object that the Rust bindings wrap: the cell of a Bindings::GCAllocatedWrappable, or that of an object of an
//     interface implemented in Rust, which they wrap as an object of the interface it names. A null cell is null,
//     or for the event of a Window, undefined.
struct ObjectToWrap {
    void* cell { nullptr };
    bool is_rust_interface_object { false };
    u16 interface_name { 0 };
};

template<typename T>
static ObjectToWrap object_to_wrap(GC::Ref<T> object)
{
    if constexpr (Bindings::RustInterfaceHandle<T>)
        return { static_cast<Bindings::RustInterfaceCell*>(object.ptr()), true, to_underlying(T::s_interface_name) };
    else
        return { static_cast<GC::Cell*>(object.ptr()), false, 0 };
}

template<typename T>
static ObjectToWrap object_to_wrap(GC::Ptr<T> object)
{
    if (!object)
        return {};
    return object_to_wrap(GC::Ref { *object });
}

// NB: The Rust bindings invoke the callbacks of requestIdleCallback() and requestAnimationFrame() of a Window, in
//     Libraries/LibWeb/Bindings/Rust/src/html/window.rs and window_or_worker_global_scope.rs.
extern "C" {
// Invokes the idle request callback with the wrapper of the deadline in the realm of the callback function, and reports
// what it throws to the console of the relevant realm of the window.
void web_html_invoke_idle_request_callback(WebIDL::CallbackType&, RequestIdleCallback::IdleDeadline&, Window&);
// Invokes the frame request callback with the timestamp, and reports what it throws to the console of the realm of the
// callback function.
void web_html_invoke_frame_request_callback(WebIDL::CallbackType&, double now);
}

extern "C" {
double web_html_window_metric(DOM::EventTarget*, WindowMetric);
void web_html_window_move_or_resize(DOM::EventTarget*, WindowMoveOrResize, i32, i32);
bool web_html_global_scope_object(DOM::RustFFI::HookException*, DOM::EventTarget*, bool is_window, Bindings::WrapperWorld*, GlobalScopeObject, ObjectToWrap* result);
WebIDL::Promise* web_html_service_worker_global_scope_skip_waiting(DOM::EventTarget*);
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
bool web_html_window_open(DOM::RustFFI::HookException*, DOM::EventTarget*, FlatPtr url, FlatPtr target, FlatPtr features, WindowProxy** result);
WindowProxy* web_html_window_cross_origin_window_proxy(DOM::EventTarget*, RemoteWindow*, WindowCrossOriginValue);
GC::Cell* web_html_window_cross_origin_location(DOM::EventTarget*, RemoteWindow*);
u32 web_html_window_cross_origin_number(DOM::EventTarget*, RemoteWindow*, WindowCrossOriginValue);
void web_html_window_cross_origin_steps(DOM::EventTarget*, RemoteWindow*, WindowCrossOriginSteps);
RemoteNavigable* web_html_remote_window_navigable(RemoteWindow*);
void web_html_window_set_opener_browsing_context_to_null(DOM::EventTarget*);
void* web_html_window_get_computed_style(DOM::EventTarget*, DOM::Element*, bool has_pseudo_element, FlatPtr pseudo_element);
CSS::MediaQueryList* web_html_window_match_media(DOM::EventTarget*, FlatPtr query);
Selection::Selection* web_html_window_get_selection(DOM::EventTarget*);
void web_html_window_scroll(DOM::EventTarget*, WindowScroll, u8 behavior, bool has_left, double left, bool has_top, double top, WebIDL::Promise*);
void web_html_window_scroll_to_coordinates(DOM::EventTarget*, WindowScroll, double x, double y, WebIDL::Promise*);
u32 web_html_window_request_idle_callback(DOM::EventTarget*, WebIDL::CallbackType*, bool has_timeout, u32 timeout);
void web_html_window_cancel_idle_callback(DOM::EventTarget*, u32);
bool web_html_global_scope_request_animation_frame(DOM::RustFFI::HookException*, DOM::EventTarget*, bool is_window, WebIDL::CallbackType*, u32* handle);
bool web_html_global_scope_cancel_animation_frame(DOM::RustFFI::HookException*, DOM::EventTarget*, bool is_window, u32);
EnvironmentSettingsObject* web_html_global_scope_relevant_settings_object(DOM::EventTarget*, bool is_window);
bool web_html_global_scope_btoa(DOM::RustFFI::HookException*, DOM::EventTarget*, bool is_window, FlatPtr data, FlatPtr* result);
bool web_html_global_scope_atob(DOM::RustFFI::HookException*, DOM::EventTarget*, bool is_window, FlatPtr data, FlatPtr* result);
bool web_html_global_scope_set_timer(DOM::RustFFI::HookException*, DOM::EventTarget*, bool is_window, TimerHandlerKind, FlatPtr string, void* handler, i32 timeout, GC::Cell* arguments, bool repeat, GC::Cell* world_realm, i32* id);
void web_html_global_scope_clear_timer(DOM::EventTarget*, bool is_window, i32 id, bool repeat);
bool web_html_worker_global_scope_import_scripts(DOM::RustFFI::HookException*, DOM::EventTarget*, FlatPtr const* urls, size_t count, bool (*run_classic_script)(void*, ClassicScript&), void* context);
MessagePort* web_html_dedicated_worker_global_scope_internal_port(DOM::EventTarget*);
void web_html_worker_global_scope_close(DOM::EventTarget*, bool is_dedicated);
}

double web_html_window_metric(DOM::EventTarget* target, WindowMetric metric)
{
    auto& window = as_window(target);
    switch (metric) {
    case WindowMetric::InnerWidth:
        window.update_layout_that_sizes_viewport();
        return window.inner_width();
    case WindowMetric::InnerHeight:
        window.update_layout_that_sizes_viewport();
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

bool web_html_global_scope_object(DOM::RustFFI::HookException* exception, DOM::EventTarget* target, bool is_window, Bindings::WrapperWorld* wrapper_world, GlobalScopeObject which, ObjectToWrap* result)
{
    auto value = [&]() -> WebIDL::ExceptionOr<ObjectToWrap> {
        switch (which) {
        case GlobalScopeObject::History:
            return object_to_wrap(as_window(target).history());
        case GlobalScopeObject::Navigation:
            return object_to_wrap(as_window(target).navigation());
        case GlobalScopeObject::Locationbar:
            return object_to_wrap(as_window(target).locationbar());
        case GlobalScopeObject::Menubar:
            return object_to_wrap(as_window(target).menubar());
        case GlobalScopeObject::Personalbar:
            return object_to_wrap(as_window(target).personalbar());
        case GlobalScopeObject::Scrollbars:
            return object_to_wrap(as_window(target).scrollbars());
        case GlobalScopeObject::Statusbar:
            return object_to_wrap(as_window(target).statusbar());
        case GlobalScopeObject::Toolbar:
            return object_to_wrap(as_window(target).toolbar());
        case GlobalScopeObject::FrameElement:
            return object_to_wrap(GC::Ptr { const_cast<DOM::Element*>(as_window(target).frame_element().ptr()) });
        case GlobalScopeObject::Navigator:
            return object_to_wrap(as_window(target).navigator());
        case GlobalScopeObject::CookieStore:
            return object_to_wrap(as_window(target).cookie_store());
        case GlobalScopeObject::Screen:
            return object_to_wrap(as_window(target).screen());
        case GlobalScopeObject::VisualViewport:
            return object_to_wrap(as_window(target).visual_viewport());
        case GlobalScopeObject::Event: {
            auto event = as_window(target).event(*wrapper_world);
            if (!event.has<GC::Ref<DOM::Event>>())
                return ObjectToWrap {};
            return object_to_wrap(event.get<GC::Ref<DOM::Event>>());
        }
        case GlobalScopeObject::External:
            return object_to_wrap(as_window(target).external());
        case GlobalScopeObject::SpeechSynthesis:
            return object_to_wrap(as_window(target).speech_synthesis());
        case GlobalScopeObject::LocalStorage:
            return object_to_wrap(TRY(as_window(target).local_storage()));
        case GlobalScopeObject::SessionStorage:
            return object_to_wrap(TRY(as_window(target).session_storage()));
        case GlobalScopeObject::WorkerLocation:
            return object_to_wrap(as_worker_global_scope(target).location());
        case GlobalScopeObject::WorkerNavigator:
            return object_to_wrap(as_worker_global_scope(target).navigator());
        case GlobalScopeObject::ServiceWorkerCookieStore:
            return object_to_wrap(static_cast<ServiceWorker::ServiceWorkerGlobalScope&>(*target).cookie_store());
        case GlobalScopeObject::Document:
            return object_to_wrap(GC::Ref { const_cast<DOM::Document&>(*as_window(target).document()) });
        case GlobalScopeObject::ServiceWorkerRegistration:
            return object_to_wrap(static_cast<ServiceWorker::ServiceWorkerGlobalScope&>(*target).registration());
        case GlobalScopeObject::ServiceWorker:
            return object_to_wrap(static_cast<ServiceWorker::ServiceWorkerGlobalScope&>(*target).service_worker());
        case GlobalScopeObject::ServiceWorkerClients:
            return object_to_wrap(static_cast<ServiceWorker::ServiceWorkerGlobalScope&>(*target).clients());
        default:
            break;
        }
        auto& global_scope = as_window_or_worker_global_scope(target, is_window);
        switch (which) {
        case GlobalScopeObject::Crypto:
            return object_to_wrap(global_scope.crypto());
        case GlobalScopeObject::Performance:
            return object_to_wrap(global_scope.performance());
        case GlobalScopeObject::IndexedDB:
            return object_to_wrap(global_scope.indexed_db());
        case GlobalScopeObject::Caches:
            return object_to_wrap(global_scope.caches());
        case GlobalScopeObject::TrustedTypes:
            return object_to_wrap(global_scope.trusted_types());
        default:
            VERIFY_NOT_REACHED();
        }
    }();
    if (!DOM::completed_normally(*exception, value))
        return false;
    *result = value.release_value();
    return true;
}

WebIDL::Promise* web_html_service_worker_global_scope_skip_waiting(DOM::EventTarget* target)
{
    return static_cast<ServiceWorker::ServiceWorkerGlobalScope&>(*target).skip_waiting().ptr();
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

bool web_html_window_open(DOM::RustFFI::HookException* exception, DOM::EventTarget* target, FlatPtr url, FlatPtr window_target, FlatPtr features, WindowProxy** result)
{
    *result = nullptr;
    auto window_proxy = as_window(target).open(Utf16String::from_raw(url), Utf16String::from_raw(window_target), Utf16String::from_raw(features));
    if (!DOM::completed_normally(*exception, window_proxy))
        return false;
    *result = window_proxy.release_value().ptr();
    return true;
}

// NB: The WindowProxy that a member of a Window, or of the RemoteWindow that stands for one, returns, which cross-origin
//     access allows, or null if it returns null. A RemoteWindow declares those members as Window does.
WindowProxy* web_html_window_cross_origin_window_proxy(DOM::EventTarget* target, RemoteWindow* remote_window, WindowCrossOriginValue which)
{
    auto window_proxy = [&](auto& window) -> GC::Ptr<WindowProxy const> {
        switch (which) {
        case WindowCrossOriginValue::Window:
            return window.window();
        case WindowCrossOriginValue::Self:
            return window.self();
        case WindowCrossOriginValue::Frames:
            return window.frames();
        case WindowCrossOriginValue::Top:
            return window.top();
        case WindowCrossOriginValue::Opener:
            return window.opener();
        case WindowCrossOriginValue::Parent:
            return window.parent();
        default:
            VERIFY_NOT_REACHED();
        }
    };
    return const_cast<WindowProxy*>(remote_window ? window_proxy(*remote_window).ptr() : window_proxy(as_window(target)).ptr());
}

GC::Cell* web_html_window_cross_origin_location(DOM::EventTarget* target, RemoteWindow* remote_window)
{
    if (remote_window)
        return remote_window->location().ptr();
    return as_window(target).location().ptr();
}

u32 web_html_window_cross_origin_number(DOM::EventTarget* target, RemoteWindow* remote_window, WindowCrossOriginValue which)
{
    auto number = [&](auto& window) -> u32 {
        switch (which) {
        case WindowCrossOriginValue::Closed:
            return window.closed();
        case WindowCrossOriginValue::Length:
            return window.length();
        default:
            VERIFY_NOT_REACHED();
        }
    };
    if (remote_window)
        return number(*remote_window);
    return number(as_window(target));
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

// Step 1 of https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-opener, whose other step runs in Rust.
void web_html_window_set_opener_browsing_context_to_null(DOM::EventTarget* target)
{
    auto& window = as_window(target);
    // 1. If the given value is null and this's browsing context is non-null, then set this's browsing context's opener browsing context to null.
    auto browsing_context = window.browsing_context();
    if (!browsing_context)
        return;
    browsing_context->set_opener_browsing_context(nullptr);
    if (auto navigable = window.navigable(); navigable && navigable->active_browsing_context() == browsing_context)
        navigable->report_opener_browsing_context();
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
    // NB: An exception that the callback throws is reported to the console of the window's relevant realm.
    auto& window = as_window(target);
    auto handler = GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *callback }, GC::Ref { window }), [](GC::Ref<WebIDL::CallbackType>& callback, GC::Ref<Window>& window, GC::Ref<RequestIdleCallback::IdleDeadline> deadline) {
        web_html_invoke_idle_request_callback(*callback, *deadline, *window);
    });
    Optional<u32> options_timeout;
    if (has_timeout)
        options_timeout = timeout;
    return window.request_idle_callback(handler, options_timeout);
}

void web_html_window_cancel_idle_callback(DOM::EventTarget* target, u32 handle)
{
    as_window(target).cancel_idle_callback(handle);
}

bool web_html_global_scope_request_animation_frame(DOM::RustFFI::HookException* exception, DOM::EventTarget* target, bool is_window, WebIDL::CallbackType* callback, u32* handle)
{
    *handle = 0;
    if (!is_window) {
        auto result = static_cast<DedicatedWorkerGlobalScope&>(*target).request_animation_frame(*callback);
        if (!DOM::completed_normally(*exception, result))
            return false;
        *handle = result.release_value();
        return true;
    }

    // NB: The handler captures the callback as a plain GC reference, not a GC::Root: the driver that stores the
    //     handler belongs to the window, so the callback lives exactly as long as the window's document. A root here
    //     would keep a callback that never runs (a hidden document gets no animation frames) alive for the life of
    //     the process, and with it the window, its document, and everything the document holds.
    auto handler = GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *callback }), [](GC::Ref<WebIDL::CallbackType>& callback, double now) {
        web_html_invoke_frame_request_callback(*callback, now);
    });
    *handle = as_window(target).request_animation_frame(handler);
    return true;
}

bool web_html_global_scope_cancel_animation_frame(DOM::RustFFI::HookException* exception, DOM::EventTarget* target, bool is_window, u32 handle)
{
    if (!is_window) {
        auto result = static_cast<DedicatedWorkerGlobalScope&>(*target).cancel_animation_frame(handle);
        return DOM::completed_normally(*exception, result);
    }
    as_window(target).cancel_animation_frame(handle);
    return true;
}

EnvironmentSettingsObject* web_html_global_scope_relevant_settings_object(DOM::EventTarget* target, bool is_window)
{
    return &relevant_settings_object(as_window_or_worker_global_scope(target, is_window));
}

static bool string_completed(DOM::RustFFI::HookException& exception, WebIDL::ExceptionOr<Utf16String> result, FlatPtr* out)
{
    *out = 0;
    if (!DOM::completed_normally(exception, result))
        return false;
    *out = result.release_value().to_raw_leaked();
    return true;
}

bool web_html_global_scope_btoa(DOM::RustFFI::HookException* exception, DOM::EventTarget* target, bool is_window, FlatPtr data, FlatPtr* result)
{
    auto string = Utf16String::from_raw(data);
    return string_completed(*exception, as_window_or_worker_global_scope(target, is_window).btoa(string), result);
}

bool web_html_global_scope_atob(DOM::RustFFI::HookException* exception, DOM::EventTarget* target, bool is_window, FlatPtr data, FlatPtr* result)
{
    auto string = Utf16String::from_raw(data);
    return string_completed(*exception, as_window_or_worker_global_scope(target, is_window).atob(string), result);
}

bool web_html_global_scope_set_timer(DOM::RustFFI::HookException* exception, DOM::EventTarget* target, bool is_window, TimerHandlerKind kind, FlatPtr string, void* handler, i32 timeout, GC::Cell* arguments, bool repeat, GC::Cell* world_realm, i32* id)
{
    *id = 0;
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
    auto& global_scope = as_window_or_worker_global_scope(target, is_window);
    auto result = repeat ? global_scope.set_interval(move(timer_handler), timeout, arguments, world_realm)
                         : global_scope.set_timeout(move(timer_handler), timeout, arguments, world_realm);
    if (!DOM::completed_normally(*exception, result))
        return false;
    *id = result.release_value();
    return true;
}

void web_html_global_scope_clear_timer(DOM::EventTarget* target, bool is_window, i32 id, bool repeat)
{
    auto& global_scope = as_window_or_worker_global_scope(target, is_window);
    if (repeat)
        return global_scope.clear_interval(id);
    global_scope.clear_timeout(id);
}

bool web_html_worker_global_scope_import_scripts(DOM::RustFFI::HookException* exception, DOM::EventTarget* target, FlatPtr const* urls, size_t count, bool (*run_classic_script)(void*, ClassicScript&), void* context)
{
    Vector<Utf16String> url_strings;
    url_strings.ensure_capacity(count);
    for (size_t i = 0; i < count; ++i)
        url_strings.unchecked_append(Utf16String::from_raw(urls[i]));
    auto result = as_worker_global_scope(target).import_scripts(url_strings, [&](ClassicScript& script) {
        return run_classic_script(context, script);
    });
    return DOM::completed_normally(*exception, result);
}

MessagePort* web_html_dedicated_worker_global_scope_internal_port(DOM::EventTarget* target)
{
    return static_cast<DedicatedWorkerGlobalScope&>(*target).internal_port().ptr();
}

void web_html_worker_global_scope_close(DOM::EventTarget* target, bool is_dedicated)
{
    if (is_dedicated)
        return static_cast<DedicatedWorkerGlobalScope&>(*target).close();
    static_cast<SharedWorkerGlobalScope&>(*target).close();
}

}
