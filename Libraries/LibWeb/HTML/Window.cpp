/*
 * Copyright (c) 2020-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2022, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2021-2023, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <LibGC/Heap.h>
#include <LibGC/WeakHashSet.h>
#include <LibURL/Origin.h>
#include <LibURL/RustIntegration.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/Bindings/PrincipalHostDefined.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOMURL/DOMURL.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Navigation.h>
#include <LibWeb/HTML/PageTransitionEvent.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/WindowEnvironmentSettingsObject.h>
#include <LibWeb/HTML/Storage.h>
#include <LibWeb/HTML/StructuredSerialize.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowOrWorkerGlobalScope.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/MediaCapture/MediaDevices.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/WebExtensions/ExtensionAPI.h>

namespace Web::Bindings {

// Defined on the Rust side, see Bindings/Rust/src/html/environments.rs.
extern "C" void web_html_initialize_window_web_interfaces(GC::Cell* realm_execution_context, bool is_internals_object_exposed, bool process_hosts_extension_pages);

// Sets up the web interfaces of the window in the realm of a realm execution context from
// create_a_new_javascript_realm(), whose global object is a wrapper of the window.
WebIDL::ExceptionOr<void> initialize_window_web_interfaces(HTML::Window& window, GC::Cell& realm_execution_context)
{
    web_html_initialize_window_web_interfaces(&realm_execution_context, window.is_internals_object_exposed(), WebExtensions::process_hosts_extension_pages());
    return {};
}

extern "C" {
// For the Rust bindings, see Bindings/Rust/src/bindings/world_realms.rs.
GC::Cell* web_bindings_create_a_realm_of_wrapper_world_for_window(Wrappable* window, WrapperWorld* wrapper_world);
// Defined on the Rust side, see Bindings/Rust/src/bindings/world_realms.rs.
GC::Cell* web_bindings_realm_execution_context_of_wrapper_world_for_window(Wrappable* window, WrapperWorld* wrapper_world);
}

// Creates a new realm of the wrapper world for the window, whose principal realm is the principal realm of the window,
// and sets up the web interfaces of the window in it. Setting the host defined data of the realm up registers the realm
// with the window, which keeps it alive. Returns the realm execution context of the new realm.
GC::Cell* web_bindings_create_a_realm_of_wrapper_world_for_window(Wrappable* wrappable, WrapperWorld* wrapper_world)
{
    auto& window = as<HTML::Window>(*wrappable);
    auto& principal_host_defined = window.relevant_settings_object().principal_host_defined();
    auto execution_context = create_a_new_javascript_realm(principal_host_defined.environment_settings_object->agent_cluster_cross_origin_isolation_mode(), window, window.browsing_context(), *wrapper_world);
    set_host_defined_of_new_realm(execution_context, GC::Heap::the().allocate<HostDefined>(*wrapper_world, principal_host_defined));
    MUST(initialize_window_web_interfaces(window, execution_context));
    return execution_context.ptr();
}

GC::Ref<GC::Cell> realm_execution_context_of_wrapper_world_for_window(HTML::Window& window, WrapperWorld& wrapper_world)
{
    VERIFY(!wrapper_world.is_main_world());
    return *web_bindings_realm_execution_context_of_wrapper_world_for_window(&window, &wrapper_world);
}

}

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/window.rs.
GC::ForeignCell* web_html_window_create(Window&);
MediaCapture::MediaDevices* web_html_window_media_devices_if_created(GC::ForeignCell&);
DOM::RustFFI::CloseWatcherManager* web_html_window_close_watcher_manager(GC::ForeignCell&);
Navigation* web_html_window_navigation(GC::ForeignCell&);
void web_html_window_did_dispatch_scroll_event(GC::ForeignCell&);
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
}

GC_DEFINE_ALLOCATOR(Window);

static GC::WeakHashSet<Window>& all_windows()
{
    static NeverDestroyed<GC::WeakHashSet<Window>> windows;
    return *windows;
}

void Window::for_each_active(Function<IterationDecision(Window&)> callback)
{
    auto windows = all_windows();
    for (auto& window : windows) {
        if (!window.m_associated_document)
            continue;

        if (!window.m_associated_document->is_fully_active())
            continue;

        if (callback(window) == IterationDecision::Break)
            break;
    }
}

GC::Ref<Window> Window::create()
{
    return GC::Heap::the().allocate<Window>();
}

Window::Window()
    : DOM::EventTarget()
    , m_state(*web_html_window_create(*this))
{
    set_event_target_core_flag(DOM::RustFFI::EVENT_TARGET_IS_WINDOW);
    all_windows().set(*this);
}

// NB: The window environment settings object of a window is set up right after the principal realm of the window, and
//     before anything can ask for it.
EnvironmentSettingsObject& Window::relevant_settings_object() const
{
    VERIFY(m_environment_settings_object);
    return *m_environment_settings_object;
}

Optional<URL::Origin> Window::extract_an_origin() const
{
    return window_or_worker_global_scope_extract_an_origin(relevant_settings_object());
}

void Window::visit_edges(GC::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);

    visitor.visit(m_associated_document);
    visitor.visit(m_environment_settings_object);
    visitor.visit(m_state);
}

Window::~Window() = default;

bool Window::dispatch_event(DOM::Event& event)
{
    bool legacy_output_did_listeners_throw = false;
    return DOM::RustFFI::rust_dom_dispatch(&event, this, this, &legacy_output_did_listeners_throw);
}

// https://dom.spec.whatwg.org/#concept-event-dispatch
bool Window::dispatch_event_with_legacy_target_override(DOM::Event& event)
{
    // 2. Let targetOverride be target, if legacy target override flag is not given, and target's associated Document
    //    otherwise. [HTML]
    // NOTE: legacy target override flag is only used by HTML and only when target is a Window object.
    bool legacy_output_did_listeners_throw = false;
    return DOM::RustFFI::rust_dom_dispatch(&event, this, &associated_document(), &legacy_output_did_listeners_throw);
}

Page& Window::page()
{
    return associated_document().page();
}

Page const& Window::page() const
{
    return associated_document().page();
}

// https://www.w3.org/TR/mediaqueries-5/#media-descriptor-table
// NB: libweb_rust answers each media feature, see Rust/src/css/media_features.rs.
CSS::Parser::ValueParserFFI::MediaFeatureEnvironment Window::media_feature_environment() const
{
    auto screen_area = page().client().screen_rect();
    auto web_exposed_screen_area = page().web_exposed_screen_area();
    auto viewport_rect = associated_document().viewport_rect();

    // https://github.com/w3c/csswg-drafts/issues/7213
    // An SVG used as an image answers with the used `color-scheme` of the element referencing
    // it rather than with the page's preference, and the same image can be referenced twice on
    // one page with different answers.
    auto color_scheme = associated_document().svg_image_color_scheme().value_or(page().preferred_color_scheme());
    VERIFY(color_scheme == CSS::PreferredColorScheme::Light || color_scheme == CSS::PreferredColorScheme::Dark);

    // NB: The browser resolves Auto from the platform's settings before a page sees it, so Auto only remains where
    //     nothing reads them, and answers as no preference.
    u8 preferred_contrast = CSS::Parser::ValueParserFFI::PREFERRED_CONTRAST_NO_PREFERENCE;
    if (page().preferred_contrast() == CSS::PreferredContrast::Less)
        preferred_contrast = CSS::Parser::ValueParserFFI::PREFERRED_CONTRAST_LESS;
    else if (page().preferred_contrast() == CSS::PreferredContrast::More)
        preferred_contrast = CSS::Parser::ValueParserFFI::PREFERRED_CONTRAST_MORE;

    return {
        .inner_width = inner_width(),
        .inner_height = inner_height(),
        .viewport = { .width = viewport_rect.width().to_double(), .height = viewport_rect.height().to_double() },
        .screen_width = screen_area.width().value(),
        .screen_height = screen_area.height().value(),
        .web_exposed_screen_width = web_exposed_screen_area.width().to_double(),
        .web_exposed_screen_height = web_exposed_screen_area.height().to_double(),
        .screen_shows_high_dynamic_range = page().client().screen_shows_high_dynamic_range(),
        .prefers_dark_color_scheme = color_scheme == CSS::PreferredColorScheme::Dark,
        .preferred_contrast = preferred_contrast,
        .prefers_reduced_motion = page().preferred_motion() == CSS::PreferredMotion::Reduce,
        .device_pixel_ratio = device_pixel_ratio(),
        .scripting_is_enabled = associated_document().is_scripting_enabled(),
    };
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#fire-a-page-transition-event
void Window::fire_a_page_transition_event(Utf16FlyString const& event_name, bool persisted)
{
    // To fire a page transition event named eventName at a Window window with a boolean persisted,
    // fire an event named eventName at window, using PageTransitionEvent,
    // with the persisted attribute initialized to persisted,
    // the cancelable attribute initialized to true,
    // the bubbles attribute initialized to true,
    auto event = create_page_transition_event(HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*this)), event_name, { .bubbles = true, .cancelable = true }, persisted);

    // and legacy target override flag set.
    dispatch_event_with_legacy_target_override(event);
}

GC::Ptr<Navigable> Window::open_window(Utf16String const& url, Utf16String const& target, Utf16String const& features)
{
    return web_html_window_open_window(url.raw_identity(), target.raw_identity(), features.raw_identity());
}

GC::Ptr<Storage> Window::local_storage()
{
    return web_html_window_local_storage(m_state);
}

GC::Ptr<Storage> Window::session_storage()
{
    return web_html_window_session_storage(m_state);
}

bool Window::has_sticky_activation() const
{
    return web_html_window_has_sticky_activation(m_state);
}

bool Window::has_transient_activation() const
{
    return web_html_window_has_transient_activation(m_state);
}

bool Window::has_history_action_activation() const
{
    return web_html_window_has_history_action_activation(m_state);
}

void Window::consume_user_activation_of_windows_hosted_by(Page& page, UserActivationConsumption consumption)
{
    web_html_consume_user_activation_of_windows_hosted_by(page, consumption);
}

void Window::consume_history_action_user_activation()
{
    web_html_window_consume_history_action_user_activation(m_state);
}

void Window::notify_about_user_activation()
{
    web_html_window_notify_about_user_activation(m_state);
}

void Window::run_activation_notification_steps(DOM::Document& document, NotifyPageClient notify_page_client)
{
    web_html_run_activation_notification_steps(document, notify_page_client);
}

void Window::consume_user_activation()
{
    web_html_window_consume_user_activation(m_state);
}

void Window::set_associated_document(DOM::Document& document)
{
    if (m_associated_document.ptr() != &document) {
        // The main-world Window wrapper caches the document attribute's JS
        // value. Clear it before changing the native association so the next
        // access wraps the new Document.
        auto name = "document"sv;
        Bindings::web_bindings_clear_cached_accessor_value_of_main_world_wrapper(this, reinterpret_cast<u8 const*>(name.characters_without_null_termination()), name.length());
    }
    m_associated_document = &document;
}

void Window::set_environment_settings_object(Badge<WindowEnvironmentSettingsObject>, WindowEnvironmentSettingsObject& settings_object)
{
    m_environment_settings_object = &settings_object;
}

// Called by the dispatch in libweb_rust, see Rust/src/dom/dispatch.rs.
extern "C" void web_html_window_set_has_dispatched_scroll_event(DOM::EventTarget*);

void web_html_window_set_has_dispatched_scroll_event(DOM::EventTarget* window)
{
    web_html_window_did_dispatch_scroll_event(as<Window>(*window).state());
}

GC::Ptr<BrowsingContext const> Window::browsing_context() const
{
    if (!m_associated_document)
        return nullptr;
    return m_associated_document->browsing_context();
}

GC::Ptr<BrowsingContext> Window::browsing_context()
{
    if (!m_associated_document)
        return nullptr;
    return m_associated_document->browsing_context();
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#window-navigable
GC::Ptr<LocalNavigable> Window::navigable() const
{
    // A Window's navigable is the navigable whose active document is the Window's associated Document's, or null if there is no such navigable.
    return m_associated_document->navigable();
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

static bool s_internals_object_exposed = false;

void Window::set_internals_object_exposed(bool exposed)
{
    s_internals_object_exposed = exposed;
}

bool Window::is_internals_object_exposed()
{
    return s_internals_object_exposed;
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
    return web_html_window_media_devices_if_created(m_state);
}

DOM::RustFFI::CloseWatcherManager& Window::close_watcher_manager() const
{
    return *web_html_window_close_watcher_manager(m_state);
}

extern "C" {
void web_window_queue_posted_message(Window*, SerializedTransferRecord*, URL::FFI::FfiOrigin const* target_origin, URL::FFI::FfiOrigin const* source_origin, WindowProxy* source);
void web_window_post_message_parse_target_origin(FlatPtr, void*, void (*)(void*, URL::FFI::FfiOrigin const*));
}

void web_window_post_message_parse_target_origin(FlatPtr raw_target_origin, void* context, void (*receive)(void*, URL::FFI::FfiOrigin const*))
{
    // DOMURL parsing also resolves blob URL entries, whose stored origin takes precedence over parsing their path.
    auto target_origin = Utf16String::from_raw(raw_target_origin);
    if (auto url = DOMURL::parse(target_origin.utf16_view()); url.has_value())
        URL::RustIntegration::lend_origin_to_ffi(url->origin(), [&](auto const& origin) { receive(context, &origin); });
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
    web_html_window_focus(m_state);
}

i32 Window::inner_width() const
{
    return web_html_window_inner_width(m_state);
}

i32 Window::inner_height() const
{
    return web_html_window_inner_height(m_state);
}

double Window::device_pixel_ratio() const
{
    return web_html_window_device_pixel_ratio(m_state);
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
    return *web_html_window_navigation(m_state);
}

}
