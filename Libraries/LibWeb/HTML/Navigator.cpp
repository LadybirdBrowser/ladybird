/*
 * Copyright (c) 2022, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/System.h>
#include <LibFetch/Loader/LoaderConfig.h>
#include <LibGC/Heap.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Fetch/Fetching/ClientContextSnapshots.h>
#include <LibWeb/HTML/Navigator.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Loader/ResourceLoader.h>
#include <LibWeb/MediaCapture/MediaDevices.h>
#include <LibWeb/MediaSession/MediaSession.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/WebIDL/AbstractOperations.h>
#include <LibWeb/WebIDL/CallbackType.h>
#include <LibWeb/WebIDL/Promise.h>
#include <LibWebCommon/Loader/UserAgent.h>

namespace Web::HTML {

extern "C" {

// The objects of a Navigator that web_html_navigator_object() reads.
enum class NavigatorObject : u8 {
    MediaSession,
    MediaDevices,
};

// The booleans of a Navigator that web_html_navigator_boolean() reads.
enum class NavigatorBoolean : u8 {
    PdfViewerEnabled,
    Webdriver,
};

// Defined in Bindings/Rust/src/webidl/promise.rs.
void web_webidl_react_to_promise_with_callbacks(WebIDL::Promise&, WebIDL::CallbackType& on_fulfilled, WebIDL::CallbackType& on_rejected);

// Called by Bindings/Rust/src/html/navigator.rs.
Window* web_html_navigator_window(Navigator&);
Window* web_html_navigator_window_and_current_window(Navigator&, Window** current_window);
void* web_html_navigator_object(Navigator&, NavigatorObject);
bool web_html_navigator_boolean(Navigator&, NavigatorBoolean);

// Called by Bindings/Rust/src/html/navigator_mixins.rs.
void web_html_environment_default_user_agent_value(EnvironmentSettingsObject*, void* context, void (*on_value)(void*, ReadonlyBytes));
void web_html_default_platform(void* context, void (*on_value)(void*, ReadonlyBytes));
void web_html_preferred_languages(void* context, void (*on_language)(void*, ReadonlyBytes));
bool web_html_global_privacy_control_enabled();
u32 web_html_hardware_concurrency();
u64 web_html_physical_memory_bytes();
StorageAPI::StorageManager* web_html_environment_settings_object_storage_manager(EnvironmentSettingsObject*);
WebLocks::LockManager* web_html_environment_settings_object_lock_manager(EnvironmentSettingsObject*);
}

GC_DEFINE_ALLOCATOR(Navigator);

GC::Ref<Navigator> Navigator::create(Window& window)
{
    return GC::Heap::the().allocate<Navigator>(window);
}

Navigator::Navigator(Window& window)
    : m_window(window)
{
    NavigatorGamepadPartial::check_for_connected_gamepads();
}

Navigator::~Navigator() = default;

// https://html.spec.whatwg.org/multipage/system-state.html#dom-navigator-pdfviewerenabled
bool Navigator::pdf_viewer_enabled() const
{
    // The NavigatorPlugins mixin's pdfViewerEnabled getter steps are to return the user agent's PDF viewer supported.
    // NOTE: The NavigatorPlugins mixin should only be exposed on the Window object.
    return m_window->page().pdf_viewer_supported();
}

// https://w3c.github.io/webdriver/#dfn-webdriver
bool Navigator::webdriver() const
{
    // Returns true if webdriver-active flag is set, false otherwise.

    // NOTE: The NavigatorAutomationInformation interface should not be exposed on WorkerNavigator.
    return m_window->page().is_webdriver_active();
}

void Navigator::visit_edges(GC::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_window);
    visitor.visit(m_media_session);
    visitor.visit(m_media_devices);
}

// https://w3c.github.io/mediasession/#dom-navigator-mediasession
GC::Ref<MediaSession::MediaSession> Navigator::media_session()
{
    // The mediaSession attribute MUST return the MediaSession instance associated with the Navigator object.
    if (!m_media_session)
        m_media_session = MediaSession::MediaSession::create(*m_window);
    return *m_media_session;
}

GC::Ref<MediaCapture::MediaDevices> Navigator::media_devices()
{
    if (!m_media_devices)
        m_media_devices = MediaCapture::MediaDevices::create(*m_window);
    return *m_media_devices;
}

// https://w3c.github.io/mediacapture-main/#dom-navigator-getusermedia
void Navigator::webkit_get_user_media(MediaCapture::MediaStreamConstraints const& constraints, GC::Ref<WebIDL::CallbackType> success_callback, GC::Ref<WebIDL::CallbackType> error_callback)
{
    // 1. Let constraints be the method's first argument.
    // 2. Let successCallback be the callback indicated by the method's second argument.
    // 3. Let errorCallback be the callback indicated by the method's third argument.

    // 4. Run the steps specified by the getUserMedia() algorithm with constraints as the argument, and let p be the
    //    resulting promise.
    auto promise = WebIDL::create_promise_for(*m_window);
    media_devices()->get_user_media(constraints, promise);

    // 5. Upon fulfillment of p with value stream, run the following step:
    //     1. Invoke successCallback with stream as the argument.
    // 6. Upon rejection of p with reason r, run the following step:
    //     1. Invoke errorCallback with r as the argument.
    // NB: The Rust bindings react to the promise, and invoke the callbacks with "report".
    web_webidl_react_to_promise_with_callbacks(*promise, *success_callback, *error_callback);
}

Window* web_html_navigator_window(Navigator& navigator)
{
    return &navigator.window();
}

Window* web_html_navigator_window_and_current_window(Navigator& navigator, Window** current_window)
{
    *current_window = &HTML::current_window();
    return &navigator.window();
}

void* web_html_navigator_object(Navigator& navigator, NavigatorObject which)
{
    switch (which) {
    case NavigatorObject::MediaSession:
        return navigator.media_session().ptr();
    case NavigatorObject::MediaDevices:
        return navigator.media_devices().ptr();
    }
    VERIFY_NOT_REACHED();
}

bool web_html_navigator_boolean(Navigator& navigator, NavigatorBoolean which)
{
    switch (which) {
    case NavigatorBoolean::PdfViewerEnabled:
        return navigator.pdf_viewer_enabled();
    case NavigatorBoolean::Webdriver:
        return navigator.webdriver();
    }
    VERIFY_NOT_REACHED();
}

void web_html_environment_default_user_agent_value(EnvironmentSettingsObject* settings, void* context, void (*on_value)(void*, ReadonlyBytes))
{
    auto user_agent = Fetch::Fetching::environment_default_user_agent_value(current_loader_config()->config, *settings);
    on_value(context, user_agent.bytes());
}

void web_html_default_platform(void* context, void (*on_value)(void*, ReadonlyBytes))
{
    on_value(context, default_platform.bytes());
}

void web_html_preferred_languages(void* context, void (*on_language)(void*, ReadonlyBytes))
{
    auto loader_config = current_loader_config();
    for (auto const& preferred_language : loader_config->config.preferred_languages)
        on_language(context, preferred_language.bytes());
}

bool web_html_global_privacy_control_enabled()
{
    return current_loader_config()->config.enable_global_privacy_control;
}

u32 web_html_hardware_concurrency()
{
    return Core::System::hardware_concurrency();
}

u64 web_html_physical_memory_bytes()
{
    return Core::System::physical_memory_bytes();
}

StorageAPI::StorageManager* web_html_environment_settings_object_storage_manager(EnvironmentSettingsObject* settings)
{
    return settings->storage_manager().ptr();
}

WebLocks::LockManager* web_html_environment_settings_object_lock_manager(EnvironmentSettingsObject* settings)
{
    return settings->lock_manager().ptr();
}

}
