/*
 * Copyright (c) 2020-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2022, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2021-2023, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibURL/Origin.h>
#include <LibURL/RustIntegration.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Navigation.h>
#include <LibWeb/HTML/Scripting/WindowEnvironmentSettingsObject.h>
#include <LibWeb/HTML/Storage.h>
#include <LibWeb/HTML/StructuredSerialize.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/MediaCapture/MediaDevices.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/window.rs.
GC::ForeignCell* web_html_window_create(Window&);
void web_html_window_set_associated_document(Window&, DOM::Document&);
void web_html_set_internals_object_exposed(bool);
MediaCapture::MediaDevices* web_html_window_media_devices_if_created(GC::ForeignCell&);
DOM::RustFFI::CloseWatcherManager* web_html_window_close_watcher_manager(GC::ForeignCell&);
Navigation* web_html_window_navigation(GC::ForeignCell&);
bool web_html_window_has_sticky_activation(GC::ForeignCell&);
bool web_html_window_has_transient_activation(GC::ForeignCell&);
bool web_html_window_has_history_action_activation(GC::ForeignCell&);
void web_html_consume_user_activation_of_windows_hosted_by(Page&, UserActivationConsumption);
void web_html_window_consume_history_action_user_activation(GC::ForeignCell&);
void web_html_window_notify_about_user_activation(GC::ForeignCell&);
void web_html_run_activation_notification_steps(DOM::Document&, Window::NotifyPageClient);
void web_html_window_consume_user_activation(GC::ForeignCell&);
void web_html_window_focus(GC::ForeignCell&);
Navigable* web_html_window_open_window(FlatPtr url, FlatPtr target, FlatPtr features);
Storage* web_html_window_local_storage(GC::ForeignCell&);
Storage* web_html_window_session_storage(GC::ForeignCell&);
i32 web_html_window_inner_width(GC::ForeignCell&);
i32 web_html_window_inner_height(GC::ForeignCell&);
double web_html_window_device_pixel_ratio(GC::ForeignCell&);

// Called by Bindings/Rust/src/html/window.rs.
Window* web_html_create_window();
}

GC_DEFINE_ALLOCATOR(Window);

GC::Ref<Window> Window::create()
{
    return GC::Heap::the().allocate<Window>();
}

Window* web_html_create_window()
{
    return Window::create().ptr();
}

Window::Window()
    : DOM::EventTarget()
{
    // NB: Rust reads a Window as the WindowPrefix it starts with.
    static_assert(offsetof(Window, m_core) == offsetof(DOM::RustFFI::WindowPrefix, core));
    // NB: The core starts after all of the base class, where every C++ ABI places it, and not in its tail padding,
    //     where only the Itanium ABI could.
    static_assert(offsetof(Window, m_core) >= sizeof(DOM::EventTarget));

    set_event_target_core_flag(event_target_core_flag);
    m_core.state = *web_html_window_create(*this);
}

// NB: The window environment settings object of a window is set up right after the principal realm of the window, and
//     before anything can ask for it.
EnvironmentSettingsObject& Window::relevant_settings_object() const
{
    VERIFY(m_core.environment_settings_object);
    return *m_core.environment_settings_object;
}

void Window::visit_edges(GC::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    DOM::RustFFI::rust_html_trace_window(&m_core, reinterpret_cast<GCVisitor*>(&visitor));
}

Window::~Window() = default;

Page& Window::page()
{
    return associated_document().page();
}

Page const& Window::page() const
{
    return associated_document().page();
}

GC::Ptr<Navigable> Window::open_window(Utf16String const& url, Utf16String const& target, Utf16String const& features)
{
    return web_html_window_open_window(url.raw_identity(), target.raw_identity(), features.raw_identity());
}

GC::Ptr<Storage> Window::local_storage()
{
    return web_html_window_local_storage(state());
}

GC::Ptr<Storage> Window::session_storage()
{
    return web_html_window_session_storage(state());
}

bool Window::has_sticky_activation() const
{
    return web_html_window_has_sticky_activation(state());
}

bool Window::has_transient_activation() const
{
    return web_html_window_has_transient_activation(state());
}

bool Window::has_history_action_activation() const
{
    return web_html_window_has_history_action_activation(state());
}

void Window::consume_user_activation_of_windows_hosted_by(Page& page, UserActivationConsumption consumption)
{
    web_html_consume_user_activation_of_windows_hosted_by(page, consumption);
}

void Window::consume_history_action_user_activation()
{
    web_html_window_consume_history_action_user_activation(state());
}

void Window::notify_about_user_activation()
{
    web_html_window_notify_about_user_activation(state());
}

void Window::run_activation_notification_steps(DOM::Document& document, NotifyPageClient notify_page_client)
{
    web_html_run_activation_notification_steps(document, notify_page_client);
}

void Window::consume_user_activation()
{
    web_html_window_consume_user_activation(state());
}

void Window::set_associated_document(DOM::Document& document)
{
    web_html_window_set_associated_document(*this, document);
}

void Window::set_environment_settings_object(Badge<WindowEnvironmentSettingsObject>, WindowEnvironmentSettingsObject& settings_object)
{
    m_core.environment_settings_object = settings_object;
}

GC::Ptr<BrowsingContext const> Window::browsing_context() const
{
    if (!m_core.associated_document)
        return nullptr;
    return m_core.associated_document->browsing_context();
}

GC::Ptr<BrowsingContext> Window::browsing_context()
{
    if (!m_core.associated_document)
        return nullptr;
    return m_core.associated_document->browsing_context();
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#window-navigable
GC::Ptr<LocalNavigable> Window::navigable() const
{
    // A Window's navigable is the navigable whose active document is the Window's associated Document's, or null if there is no such navigable.
    return m_core.associated_document->navigable();
}

static bool s_test_mode = false;

bool Window::in_test_mode()
{
    return s_test_mode;
}

void Window::set_enable_test_mode(bool exposed)
{
    s_test_mode = exposed;
}

void Window::set_internals_object_exposed(bool exposed)
{
    web_html_set_internals_object_exposed(exposed);
}

// The WindowProxy whose exotic object is the [[GlobalThisValue]] of the [[GlobalEnv]] of the relevant realm of the
// Window, which the Rust bindings read in Libraries/LibWeb/Bindings/Rust/src/html/window_proxy.rs.
extern "C" WindowProxy* web_html_global_this_window_proxy_of_window(Bindings::Wrappable* window);

static GC::Ref<WindowProxy> global_this_window_proxy(Window const& window)
{
    return *web_html_global_this_window_proxy_of_window(const_cast<Window*>(&window));
}

// https://html.spec.whatwg.org/multipage/window-object.html#dom-window
GC::Ref<WindowProxy> Window::window() const
{
    // The window, frames, and self getter steps are to return this's relevant realm.[[GlobalEnv]].[[GlobalThisValue]].
    return global_this_window_proxy(*this);
}

GC::Ptr<MediaCapture::MediaDevices> Window::media_devices_if_created() const
{
    return web_html_window_media_devices_if_created(state());
}

DOM::RustFFI::CloseWatcherManager& Window::close_watcher_manager() const
{
    return *web_html_window_close_watcher_manager(state());
}

extern "C" {
void web_window_queue_posted_message(Window*, SerializedTransferRecord*, URL::FFI::FfiOrigin const* target_origin, URL::FFI::FfiOrigin const* source_origin, WindowProxy* source);
}

void Window::queue_posted_message(SerializedTransferRecord record, Variant<Utf16String, URL::Origin> const& target_origin, URL::Origin const& source_origin, GC::Ptr<WindowProxy> source)
{
    URL::RustIntegration::lend_origin_to_ffi(source_origin, [&](auto const& source_origin) {
        auto queue = [&](URL::FFI::FfiOrigin const* target) {
            web_window_queue_posted_message(this, &record, target, &source_origin, source.ptr());
        };
        if (target_origin.has<URL::Origin>())
            URL::RustIntegration::lend_origin_to_ffi(target_origin.get<URL::Origin>(), [&](auto const& target) { queue(&target); });
        else
            queue(nullptr);
    });
}

void Window::focus()
{
    web_html_window_focus(state());
}

i32 Window::inner_width() const
{
    return web_html_window_inner_width(state());
}

i32 Window::inner_height() const
{
    return web_html_window_inner_height(state());
}

double Window::device_pixel_ratio() const
{
    return web_html_window_device_pixel_ratio(state());
}

// Defined in Bindings/Rust/src/html/animation_frame_callbacks.rs.
extern "C" u32 web_html_window_add_animation_frame_steps(Window&, GC::Function<void(double)>&, bool after_callbacks);

void Window::add_animation_frame_steps(GC::Ref<GC::Function<void(double)>> steps)
{
    (void)web_html_window_add_animation_frame_steps(*this, *steps, false);
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigation
GC::Ref<Navigation> Window::navigation() const
{
    return *web_html_window_navigation(state());
}

}
