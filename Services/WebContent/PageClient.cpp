/*
 * Copyright (c) 2020-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2023, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2024, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonObjectSerializer.h>
#include <AK/JsonValue.h>
#include <AK/Math.h>
#include <AK/Utf16FlyString.h>
#include <AK/Utf16String.h>
#include <AK/Utf16StringBuilder.h>
#include <LibAudio/RecordStream.h>
#include <LibCamera/CaptureStream.h>
#include <LibCore/Process.h>
#include <LibCore/Timer.h>
#include <LibDevTools/IndexedDBSerialization.h>
#include <LibFetch/HTML/Scripting/RemoteEnvironmentSettings.h>
#include <LibGC/Heap.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/ShareableBitmap.h>
#include <LibHTTP/Cookie/ParsedCookie.h>
#include <LibIPC/ChannelEnd.h>
#include <LibIPC/ReplyScope.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/CSS/StyleScope.h>
#include <LibWeb/CSS/StyleSheetIdentifier.h>
#include <LibWeb/CSS/StyleSheetImport.h>
#include <LibWeb/CSS/StyleSheetState.h>
#include <LibWeb/Compositor/CompositorHost.h>
#include <LibWeb/ContentSecurityPolicy/BlockingAlgorithms.h>
#include <LibWeb/DOM/CharacterData.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/MutationType.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/DOM/NodeList.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/Editing/EditingHistory.h>
#include <LibWeb/Fetch/Infrastructure/FetchController.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/Bodies.h>
#include <LibWeb/Geolocation/GeolocationPositionResult.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/HTMLIFrameElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/HTML/NavigableContainer.h>
#include <LibWeb/HTML/RemoteNavigable.h>
#include <LibWeb/HTML/Scripting/Agent.h>
#include <LibWeb/HTML/Scripting/ClassicScript.h>
#include <LibWeb/HTML/Scripting/DevToolsConsole.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/SessionHistoryEntry.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Infra/SerializedURL.h>
#include <LibWeb/InvalidateDisplayList.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Layout/NodeArena.h>
#include <LibWeb/MediaClient/RemotePlaybackManager.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/Platform/EventLoopPlugin.h>
#include <LibWeb/PointerLock/PointerLock.h>
#include <LibWeb/SVG/SVGDecodedImageData.h>
#include <LibWeb/Streams/ReadableStreamDefaultReader.h>
#include <LibWeb/WebDriver/Actions.h>
#include <LibWeb/WebDriver/BiDi/BiDi.h>
#include <LibWeb/WebDriver/UserPrompt.h>
#include <LibWebCommon/Geolocation/GeolocationPositionErrorCode.h>
#include <LibWebCommon/HTML/NavigationParamsDescriptor.h>
#include <LibWebCommon/HTML/NavigationPopulationRequest.h>
#include <LibWebCommon/WebDriver/Input.h>
#include <LibWebCommon/WebView/Debugger.h>
#include <LibWebCommon/WebView/PageTitle.h>
#include <LibWebCommon/WebView/ZoomLevel.h>
#include <WebContent/ConnectionFromClient.h>
#include <WebContent/DevToolsIndexedDB.h>
#include <WebContent/PageClient.h>
#include <WebContent/PageHost.h>
#include <WebContent/TestConnection.h>
#include <WebContent/WebContentClientEndpoint.h>
#include <WebContent/WebDriverConnection.h>
#include <WebContent/WebUIConnection.h>
#include <WebContent/Worker/WorkerThread.h>

GC_UNTRACED_CAPTURE(IPC::Reply<Web::WebDriver::Response>);

namespace WebContent {

static bool s_is_headless { false };

GC_DEFINE_ALLOCATOR(PageClient);

static Web::Geolocation::GeolocationPositionErrorCode geolocation_position_error_code_from_ipc(u16 error_code)
{
    using ErrorCode = Web::Geolocation::GeolocationPositionErrorCode;

    switch (error_code) {
    case to_underlying(ErrorCode::PermissionDenied):
        return ErrorCode::PermissionDenied;
    case to_underlying(ErrorCode::PositionUnavailable):
        return ErrorCode::PositionUnavailable;
    case to_underlying(ErrorCode::Timeout):
        return ErrorCode::Timeout;
    default:
        return ErrorCode::PositionUnavailable;
    }
}

// Empty if there is neither an error nor a position.
static Optional<Web::Geolocation::GeolocationPositionResult> geolocation_result_from_ipc(WebView::GeolocationPositionData const& position, Optional<u16> error_code)
{
    if (error_code.has_value())
        return Web::Geolocation::GeolocationPositionResult { .is_error = true, .error_code = geolocation_position_error_code_from_ipc(*error_code) };
    if (!position.latitude.has_value() || !position.longitude.has_value() || !position.accuracy.has_value())
        return {};

    return Web::Geolocation::GeolocationPositionResult {
        .coordinates = {
            .accuracy = *position.accuracy,
            .latitude = *position.latitude,
            .longitude = *position.longitude,
            .has_altitude = position.altitude.has_value(),
            .altitude = position.altitude.value_or(0),
            .has_altitude_accuracy = position.altitude_accuracy.has_value(),
            .altitude_accuracy = position.altitude_accuracy.value_or(0),
            .has_heading = position.heading.has_value(),
            .heading = position.heading.value_or(0),
            .has_speed = position.speed.has_value(),
            .speed = position.speed.value_or(0),
        },
    };
}

// Whether the rendering update lays `document` out: It lays out every document but one whose navigable container, or
// one of whose containers' further up, isn't rendered (a display: none iframe, e.g.).
static bool rendering_lays_out(Web::DOM::Document const& document)
{
    auto navigable = document.navigable();
    if (!navigable)
        return false;
    auto container = navigable->container();
    if (!container)
        return true;
    return container->has_layout_box() && rendering_lays_out(container->document());
}

// Serializing a mutation's target reads the layout of each document it reaches: the target's own, and the document of
// every navigable container in the target's shadow-including subtree, nested ones included. A document no rendering
// update lays out is never waited for, which would hold back every mutation behind it; the serializer leaves out its
// layout instead.
static bool layout_read_by_serialization_is_up_to_date(Web::DOM::Node const& target)
{
    if (rendering_lays_out(target.document()) && !target.document().layout_is_up_to_date())
        return false;
    bool up_to_date = true;
    const_cast<Web::DOM::Node&>(target).for_each_shadow_including_inclusive_descendant([&](Web::DOM::Node& node) {
        auto* element = as_if<Web::DOM::Element>(node);
        if (!element || !element->is_navigable_container())
            return Web::TraversalDecision::Continue;
        auto const* content_document = Web::HTML::content_document_without_origin_check(static_cast<Web::HTML::NavigableContainer const&>(*element));
        if (content_document && !layout_read_by_serialization_is_up_to_date(*content_document)) {
            up_to_date = false;
            return Web::TraversalDecision::Break;
        }
        return Web::TraversalDecision::Continue;
    });
    return up_to_date;
}

static String serialize_dom_mutation_target(Web::DOM::Node const& target)
{
    Utf16StringBuilder builder;
    auto serializer = MUST(JsonObjectSerializer<>::try_create(builder));
    target.serialize_tree_as_json(serializer);
    MUST(serializer.finish());
    auto json = builder.to_string();
    return MUST(json.utf16_view().to_utf8());
}

bool PageClient::is_headless() const
{
    return s_is_headless;
}

void PageClient::set_is_headless(bool is_headless)
{
    s_is_headless = is_headless;
}

GC::Ref<PageClient> PageClient::create(PageHost& page_host, Web::PageId id, Optional<Web::HTML::CrossProcessId> pending_root_navigable_id)
{
    return GC::Heap::the().allocate<PageClient>(page_host, id, pending_root_navigable_id);
}

PageClient::PageClient(PageHost& owner, Web::PageId id, Optional<Web::HTML::CrossProcessId> pending_root_navigable_id)
    : m_owner(owner)
    , m_page(Web::Page::create(*this))
    , m_id(id)
    , m_pending_root_navigable_id(pending_root_navigable_id)
    , m_network_activity_observers(Web::HTML::surrounding_agent().network_activity_observers)
{
    setup_palette();

    // A hover of the render clock asks for its cursor on the Render thread, as the main thread does on its own: both
    // over the one connection, under the page cursor's lock.
    m_page->cursor().set_send([&client = client(), id = m_id](Gfx::Cursor const& cursor) {
        client.async_did_request_cursor_change(id, cursor);
    });
    auto show_hovered_link = [](void* connection, u64 page_id, void const* raw_url) {
        auto& client = *static_cast<ConnectionFromClient*>(connection);
        if (!raw_url) {
            client.async_did_unhover_link(Web::PageId { page_id });
            return;
        }
        URL::URL url;
        url.set_from_rust(*static_cast<URL::FFI::RustUrl const*>(raw_url));
        client.async_did_hover_link(Web::PageId { page_id }, url);
    };
    m_page->set_hover_link_client(&client(), show_hovered_link, m_id.value());

    m_frame_timer = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(0), [this] {
        if (m_is_closed)
            return;
        frame_timer_fired();
    });
}

PageClient::~PageClient() = default;

// How many pages of this process have a DevTools client.
static size_t s_pages_with_devtools_client = 0;

// Errors keep long stacks while a DevTools client or a WebDriver BiDi session may list their frames.
void PageClient::update_keeps_long_stack_traces()
{
    Web::Bindings::set_keeps_long_stack_traces(s_pages_with_devtools_client > 0 || Web::WebDriver::BiDi::is_active());
}

void PageClient::finalize()
{
    Base::finalize();
    if (m_has_devtools_client) {
        m_network_activity_observers->page_did_lose_devtools_client();
        --s_pages_with_devtools_client;
        update_keeps_long_stack_traces();
    }
}

void PageClient::visit_edges(GC::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_page);
    for (auto& range : m_pending_text_fragment_generation_ranges)
        visitor.visit(range.value);
    m_pending_dom_mutations.for_each([&](auto& pending_mutation) {
        visitor.visit(pending_mutation.target);
    });

    if (m_webdriver)
        m_webdriver->visit_edges(visitor);
    if (m_web_ui)
        m_web_ui->visit_edges(visitor);
}

ConnectionFromClient& PageClient::client() const
{
    return m_owner.client();
}

void PageClient::set_has_focus(bool has_focus)
{
    if (m_has_focus == has_focus)
        return;

    page().invalidate_compositor_keyboard_scroll_state();
    m_has_focus = has_focus;

    // The focus ring, the text caret, and selection highlight colors all depend on the window focus state, so every
    // document the page hosts records again, which records the output that read the focus state again.
    for (auto const& navigable : page().hosted_navigables()) {
        if (!has_focus)
            navigable->release_held_scroll_key();
        auto document = navigable->active_document();
        if (!document)
            continue;
        if (has_focus && navigable->is_local_root())
            document->reset_cursor_blink_cycle();
        // A writing suggestion is for the user typing in the window, so leaving the window drops it.
        if (!has_focus)
            Web::Editing::dismiss_writing_suggestion(*document);
        Web::Painting::request_document_repaint(*document, Web::InvalidateDisplayList::PaintCommands);
    }

    page().system_focus_changed();
}

void PageClient::set_window_handle(Utf16String window_handle)
{
    auto& traversable = as<Web::HTML::LocalTraversableNavigable>(*page().top_level_traversable());
    auto first_window_handle = traversable.window_handle().is_empty();
    traversable.set_window_handle(move(window_handle));

    // NB: The initial page gets its window handle after its first document becomes active. The window-open path
    //     assigns its handle and runs these steps while creating the traversable instead.
    if (first_window_handle && Web::WebDriver::BiDi::is_active()) {
        if (auto document = traversable.active_document(); document && document->is_initial_about_blank())
            Web::WebDriver::BiDi::document_is_ready_for_scripts(*document);
    }
}

void PageClient::setup_palette()
{
    // FIXME: Get the proper palette from our peer somehow
    auto buffer_or_error = Core::AnonymousBuffer::create_with_size(sizeof(Gfx::SystemTheme));
    VERIFY(!buffer_or_error.is_error());
    auto buffer = buffer_or_error.release_value();
    auto* theme = buffer.data<Gfx::SystemTheme>();
    theme->color[to_underlying(Gfx::ColorRole::Window)] = Color(Color::Magenta).value();
    m_palette_impl = Gfx::PaletteImpl::create_with_anonymous_buffer(buffer);
}

bool PageClient::is_connection_open() const
{
    return client().is_open();
}

Web::HTML::CrossProcessId PageClient::allocate_cross_process_id()
{
    return m_owner.allocate_cross_process_id();
}

Optional<URL::Origin::OpaqueData::Nonce> PageClient::derive_sandboxed_origin_nonce(Web::HTML::CrossProcessId document_id) const
{
    return Web::HTML::derive_sandboxed_origin_nonce(m_owner.renderer_seed(), document_id);
}

Optional<Web::HTML::EnvironmentId> PageClient::derive_environment_id(Web::HTML::CrossProcessId document_id) const
{
    return Web::HTML::derive_environment_id(m_owner.renderer_seed(), document_id);
}

Web::HTML::CrossProcessId PageClient::allocate_navigable_id()
{
    if (m_pending_root_navigable_id.has_value()) {
        auto id = *m_pending_root_navigable_id;
        m_pending_root_navigable_id.clear();
        return id;
    }

    return allocate_cross_process_id();
}

void PageClient::request_navigation_start(Web::HTML::LocalNavigable& navigable, URL::URL const& url, Utf16String navigation_id, Optional<Web::HTML::NavigationStartRequest> start_request)
{
    client().async_did_request_navigation_start(m_id, navigable.id(), url, move(navigation_id), move(start_request));
}

void PageClient::request_navigation_of_navigable(Web::HTML::Navigable& navigable, Web::HTML::Navigable& source_navigable, Web::DOM::Document const& source_document, Web::HTML::PreparedNavigationDescriptor navigation)
{
    client().async_did_request_navigation_of_navigable(m_id, navigable.id(), source_navigable.id(), source_document.id(), move(navigation));
}

void PageClient::request_post_message_to_remote_navigable(Web::HTML::RemoteNavigable& navigable, Web::HTML::PostedMessageDescriptor message)
{
    client().async_did_post_message_to_navigable(m_id, navigable.id(), move(message));
}

void PageClient::request_close_of_remote_traversable(Web::HTML::RemoteNavigable& navigable, Web::HTML::LocalNavigable const& source, Web::HTML::NavigationSourceSnapshot source_snapshot_params)
{
    client().async_did_request_close_of_traversable(m_id, navigable.id(), source.id(), move(source_snapshot_params));
}

void PageClient::request_focusing_steps_for_remote_navigable(Web::HTML::RemoteNavigable& navigable, Web::HTML::FocusTrigger focus_trigger)
{
    client().async_did_request_focusing_steps_for_navigable(m_id, navigable.id(), focus_trigger);
}

void PageClient::request_sequential_focus_navigation_in_remote_navigable(Web::HTML::RemoteNavigable& navigable, bool forward)
{
    client().async_did_request_sequential_focus_navigation_into_navigable(m_id, navigable.id(), forward);
}

void PageClient::request_sequential_focus_navigation_in_remote_parent(Web::HTML::LocalNavigable& navigable, bool forward)
{
    client().async_did_request_sequential_focus_navigation_out_of_navigable(m_id, navigable.id(), forward);
}

void PageClient::request_window_focus_of_remote_navigable(Web::HTML::RemoteNavigable& navigable)
{
    client().async_did_request_window_focus_of_navigable(m_id, navigable.id());
}

void PageClient::request_set_opener_of_remote_navigable(Web::HTML::RemoteNavigable& navigable, Web::HTML::Navigable const& opener)
{
    client().async_did_request_set_opener_of_navigable(m_id, navigable.id(), opener.id());
}

void PageClient::deliver_posted_message(Web::HTML::CrossProcessId navigable_id, Web::HTML::MessageDescriptor message)
{
    if (auto* navigable = as_if<Web::HTML::LocalNavigable>(page().navigable_with_id(navigable_id).ptr()))
        navigable->deliver_posted_message_from_another_process(move(message));
}

void PageClient::report_violation_of_environment(Web::HTML::EnvironmentId const& environment_id, u64 policy_index, Web::ContentSecurityPolicy::RemoteViolationDirective directive, URL::URL resource)
{
    auto settings = Web::HTML::environment_settings_object_with_id(environment_id);
    if (!settings)
        return;
    Web::ContentSecurityPolicy::report_a_violation_found_in_another_process(*settings, policy_index, directive, move(resource));
}

bool PageClient::take_text_directive_user_activation(Web::HTML::CrossProcessId navigable_id)
{
    auto* navigable = as_if<Web::HTML::LocalNavigable>(page().navigable_with_id(navigable_id).ptr());
    return navigable && navigable->take_text_directive_user_activation();
}

// AD-HOC: A navigation response's violation has no global, and the realm of navigable's active window reports it.
void PageClient::report_navigation_response_violation(Web::HTML::CrossProcessId navigable_id, Web::ContentSecurityPolicy::SerializedPolicy const& policy, Utf16FlyString const& directive, URL::URL resource)
{
    auto* navigable = as_if<Web::HTML::LocalNavigable>(page().navigable_with_id(navigable_id).ptr());
    if (!navigable || navigable->has_been_destroyed() || !navigable->active_window())
        return;
    Web::ContentSecurityPolicy::report_a_navigation_response_violation(navigable->active_window()->relevant_settings_object(), policy, directive, move(resource));
}

void PageClient::navigation_population_failed(Web::HTML::CrossProcessId navigable_id, Utf16String const& navigation_id, Web::HTML::ResponseBodyAdopted response_body_adopted)
{
    client().async_did_fail_navigation_population(m_id, navigable_id, navigation_id, response_body_adopted);
}

void PageClient::navigation_stopped(Web::HTML::CrossProcessId navigable_id, Utf16String const& navigation_id)
{
    client().async_did_stop_navigation(m_id, navigable_id, navigation_id);
}

void PageClient::populate_navigation(Web::HTML::NavigationPopulation population)
{
    auto* navigable = as_if<Web::HTML::LocalNavigable>(page().navigable_with_id(population.navigable_id).ptr());
    if (!navigable) {
        navigation_population_failed(population.navigable_id, population.navigation_id.value(), Web::HTML::ResponseBodyAdopted::No);
        return;
    }
    navigable->continue_navigation_at_population(move(population));
}

void PageClient::navigation_ended(Web::HTML::CrossProcessId navigable_id, Utf16String const& navigation_id)
{
    if (auto* navigable = as_if<Web::HTML::LocalNavigable>(page().navigable_with_id(navigable_id).ptr()))
        navigable->navigation_ended(navigation_id);
}

void PageClient::navigation_params_creation_started(Web::HTML::CrossProcessId navigable_id, Utf16String const& navigation_id)
{
    if (auto* navigable = as_if<Web::HTML::LocalNavigable>(page().navigable_with_id(navigable_id).ptr()))
        navigable->navigation_params_creation_started(navigation_id);
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#create-navigation-params-by-fetching
// Step 26, for a navigation that the UI process fetched.
void PageClient::clear_pending_resource_timing_start_time_of_container(Web::HTML::CrossProcessId navigable_id, Utf16String const& navigation_id)
{
    auto navigable = page().navigable_with_id(navigable_id);
    if (!navigable)
        return;
    if (auto* iframe = as_if<Web::HTML::HTMLIFrameElement>(navigable->container().ptr()))
        Web::HTML::clear_pending_resource_timing_start_time(*iframe, navigation_id);
}

void PageClient::set_ongoing_navigation(Web::HTML::CrossProcessId navigable_id, Utf16String navigation_id)
{
    if (auto* navigable = as_if<Web::HTML::LocalNavigable>(page().navigable_with_id(navigable_id).ptr()))
        navigable->adopt_navigation_started_in_ui_process(move(navigation_id));
}

void PageClient::adopt_held_navigation(Web::HTML::CrossProcessId navigable_id, Utf16String navigation_id)
{
    if (auto* navigable = as_if<Web::HTML::LocalNavigable>(page().navigable_with_id(navigable_id).ptr()))
        navigable->adopt_navigation_held_in_ui_process(move(navigation_id));
}

void PageClient::navigate_to_a_fragment(Web::HTML::CrossProcessId navigable_id, URL::URL const& url, Web::HTML::HistoryHandlingBehavior history_handling, Web::HTML::UserNavigationInvolvement user_involvement, Utf16String navigation_id)
{
    auto* navigable = as_if<Web::HTML::LocalNavigable>(page().navigable_with_id(navigable_id).ptr());
    if (!navigable || navigable->has_been_destroyed() || !navigable->active_window())
        return;
    navigable->navigate_to_a_fragment(url, history_handling, user_involvement, nullptr, {}, move(navigation_id), nullptr, {});
}

void PageClient::navigate_to_a_javascript_url(Web::HTML::CrossProcessId navigable_id, Web::HTML::JavaScriptURLTarget const& target, URL::URL const& url, Web::HTML::HistoryHandlingBehavior history_handling, URL::Origin const& initiator_origin, Web::HTML::NavigationSourceSnapshot const& source_snapshot_params, Web::HTML::UserNavigationInvolvement user_involvement, Web::ContentSecurityPolicy::Directives::Directive::NavigationType csp_navigation_type, Utf16String navigation_id)
{
    auto* navigable = as_if<Web::HTML::LocalNavigable>(page().navigable_with_id(navigable_id).ptr());
    if (!navigable) {
        navigation_population_failed(navigable_id, navigation_id, Web::HTML::ResponseBodyAdopted::No);
        return;
    }
    navigable->navigate_to_a_javascript_url_from_ui_process(target, url, history_handling, initiator_origin, source_snapshot_params, user_involvement, csp_navigation_type, move(navigation_id));
}

void PageClient::page_did_change_hosted_navigable_state(Web::HTML::CrossProcessId navigable_id, Web::HTML::HostedNavigableState const& state)
{
    client().async_did_change_hosted_navigable_state(m_id, navigable_id, state);
}

void PageClient::page_did_set_opener_browsing_context(Web::HTML::CrossProcessId navigable_id, Optional<Web::HTML::CrossProcessId> opener_navigable_id)
{
    client().async_did_set_opener_browsing_context(m_id, navigable_id, opener_navigable_id);
}

void PageClient::page_did_dispatch_dom_content_loaded(Web::HTML::CrossProcessId navigable_id, Web::DOM::Document const& document)
{
    client().async_did_dispatch_dom_content_loaded(m_id, navigable_id, document.id());
}

void PageClient::page_did_completely_finish_loading(Web::HTML::CrossProcessId navigable_id, Web::DOM::Document const& document)
{
    client().async_did_completely_finish_loading(m_id, navigable_id, document.id());
}

void PageClient::page_did_change_navigable_container_state(Web::HTML::CrossProcessId navigable_id, Web::HTML::ReplicatedContainerState const& state)
{
    client().async_did_change_navigable_container_state(m_id, navigable_id, state);
}

void PageClient::page_did_create_child_frame(Web::HTML::CrossProcessId parent_frame_id, Web::DOM::Document const& container_document, Web::HTML::CrossProcessId frame_id, Web::HTML::ReplicatedContainerState const& container, Web::HTML::HostedNavigableState const& hosted_state, Web::HTML::PendingSessionHistoryEntryDescriptor const& initial_history_entry, Web::HTML::CrossProcessId document_id, Web::HTML::CrossProcessId operation_id)
{
    client().async_did_create_child_frame(m_id, parent_frame_id, container_document.id(), frame_id, container, hosted_state, initial_history_entry, document_id, operation_id);
}

void PageClient::page_did_update_frame_stats_displayed(Web::HTML::CrossProcessId frame_id, bool displayed)
{
    client().async_did_update_frame_stats_displayed(m_id, frame_id, displayed);
}

void PageClient::page_did_update_child_frame_viewport(Web::HTML::CrossProcessId frame_id, Web::DevicePixelRect viewport_rect, Web::DevicePixelRect viewport_intersection)
{
    client().async_did_update_child_frame_viewport(m_id, frame_id, viewport_rect, viewport_intersection, page().client().device_pixel_ratio());
}

void PageClient::page_did_destroy_child_frame(Web::HTML::CrossProcessId frame_id, Optional<Web::HTML::CrossProcessId> parent_document_state_id)
{
    client().async_did_destroy_child_frame(m_id, frame_id, parent_document_state_id);
}

Gfx::Palette PageClient::palette() const
{
    return Gfx::Palette(*m_palette_impl);
}

void PageClient::set_palette_impl(Gfx::PaletteImpl& impl)
{
    m_palette_impl = impl;
    page().invalidate_style_for_preference_change();
    // NB: Painting reads the palette's selection colors, which no style depends on.
    for (auto const& navigable : page().hosted_navigables()) {
        navigable->set_needs_to_record_display_list();
        navigable->set_needs_repaint();
    }
    request_frame();
}

void PageClient::set_preferred_color_scheme(Web::CSS::PreferredColorScheme color_scheme)
{
    m_preferred_color_scheme = color_scheme;
    page().invalidate_style_for_preference_change();
}

void PageClient::set_screen_rects(Vector<Web::DevicePixelRect> const& rects, Vector<Web::DevicePixelRect> const& available_rects, size_t main_screen_index)
{
    auto changed = m_all_screen_rects != rects || m_main_screen_index != main_screen_index;
    m_all_screen_rects = rects;
    m_all_available_screen_rects = available_rects;
    m_main_screen_index = main_screen_index;
    if (changed)
        page().invalidate_style_for_preference_change();
}

void PageClient::set_screen_shows_high_dynamic_range(bool screen_shows_high_dynamic_range)
{
    if (m_screen_shows_high_dynamic_range == screen_shows_high_dynamic_range)
        return;
    m_screen_shows_high_dynamic_range = screen_shows_high_dynamic_range;
    page().invalidate_style_for_preference_change();
}

void PageClient::set_preferred_contrast(Web::CSS::PreferredContrast contrast)
{
    m_preferred_contrast = contrast;
    page().invalidate_style_for_preference_change();
}

void PageClient::set_preferred_motion(Web::CSS::PreferredMotion motion)
{
    m_preferred_motion = motion;
    page().invalidate_style_for_preference_change();
}

void PageClient::set_window_position(Web::DevicePixelPoint position)
{
    page().set_window_position(position);
}

void PageClient::set_window_size(Web::DevicePixelSize size)
{
    page().set_window_size(size);
}

void PageClient::compositor_process_lost()
{
    page().did_lose_compositor();
    page().notify_all_webgl_contexts_lost();
    page().detach_all_media_element_video_sinks_after_compositor_lost();

    m_compositor_rendering_opportunity_outstanding = false;
    m_compositor_watchdog_deadline = 0;
    m_frame_timer->stop();
    m_frame_timer_purpose = FrameTimerPurpose::Inactive;
    request_rendering_opportunity_if_needed();
}

void PageClient::compositor_process_reconnected(bool replaced_another_connection)
{
    // Drop canvas commands recorded for the previous Compositor process: the
    // new process allocates canvas ids from scratch, so flushing stale
    // segments could target the wrong canvas. Without a previous process, every
    // canvas with backing storage has it in this one.
    if (replaced_another_connection) {
        if (auto* compositor_host = m_owner.compositor_host())
            compositor_host->discard_canvas_2d_stream();
    }

    for (auto const& navigable : page().local_roots())
        navigable->repaint_after_compositor_process_reconnect();
    if (replaced_another_connection)
        page().notify_all_canvas_elements_of_lost_backing_storage();
    else
        page().restore_lost_webgl_contexts();
    page().prepare_canvas_contexts_for_compositing();
    page().restore_all_media_element_video_sinks();
    m_compositor_rendering_opportunity_outstanding = false;
    m_compositor_watchdog_deadline = 0;
    m_frame_timer->stop();
    m_frame_timer_purpose = FrameTimerPurpose::Inactive;
    request_frame();
}

Queue<Web::QueuedInputEvent>& PageClient::input_event_queue()
{
    return client().input_event_queue();
}

void PageClient::did_handle_input_event(Web::PageId page_id, Web::InputEvent const& event)
{
    auto should_update_input_method_state = event.visit(
        [](Web::KeyEvent const&) {
            return true;
        },
        [](Web::MouseEvent const& mouse_event) {
            switch (mouse_event.type) {
            case Web::MouseEvent::Type::MouseDown:
            case Web::MouseEvent::Type::MouseUp:
            case Web::MouseEvent::Type::MouseCancel:
                return true;
            case Web::MouseEvent::Type::MouseMove:
                return mouse_event.buttons != Web::UIEvents::MouseButton::None;
            case Web::MouseEvent::Type::MouseLeave:
            case Web::MouseEvent::Type::MouseWheel:
                return false;
            }
            VERIFY_NOT_REACHED();
        },
        [](auto const&) {
            return false;
        });

    if (should_update_input_method_state)
        client().update_input_method_state(page_id);
}

void PageClient::report_finished_handling_input_event(Web::PageId page_id, u64 event_id, Web::EventResult event_was_handled)
{
    Optional<Web::HTML::CrossProcessId> scrolling_navigable_id;
    if (event_id != 0 && event_id == page().middle_button_scroll_input_event_id()) {
        if (auto navigable = page().middle_button_scrolling_navigable())
            scrolling_navigable_id = navigable->id();
    }
    client().async_did_finish_handling_input_event(page_id, event_id, event_was_handled, scrolling_navigable_id);
}

void PageClient::forward_hover_to_remote_navigable(Web::HTML::CrossProcessId frame_id, Optional<Web::CSSPixelPoint> position, Web::CSSPixelPoint screen_position, u32 buttons, u32 modifiers)
{
    client().async_did_forward_hover_to_child_frame(m_id, frame_id, position, screen_position, buttons, modifiers);
}

void PageClient::forward_mouse_event_to_remote_navigable(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Web::MouseEvent event)
{
    client().async_did_forward_mouse_event_to_child_frame(page_id, navigable_id, move(event));
}

void PageClient::forward_pinch_event_to_remote_navigable(Web::PageId page_id, Web::HTML::CrossProcessId navigable_id, Web::PinchEvent event)
{
    client().async_did_forward_pinch_event_to_child_frame(page_id, navigable_id, event);
}

Web::CompositorContextId PageClient::allocate_compositor_context_id(Web::PagePresentationRegistration page_presentation_registration)
{
    return client().allocate_compositor_context_id(m_id, page_presentation_registration);
}

void PageClient::set_viewport(Web::DevicePixelSize const& size, double device_pixel_ratio)
{
    auto invalidate = m_device_pixel_ratio != device_pixel_ratio
        ? Web::InvalidateDisplayList::PaintCommandsAndHitTestList
        : Web::InvalidateDisplayList::No;

    m_viewport_size = size;
    m_device_pixel_ratio = device_pixel_ratio;
    m_last_reported_preferred_size.clear();
    if (m_pending_device_pixel_ratio_for_testing == device_pixel_ratio)
        m_pending_device_pixel_ratio_for_testing.clear();

    // A viewport can arrive after the tab's document moved to another process, which leaves this page's traversable
    // remote. The page takes the viewport again once it displays the tab anew.
    if (page().has_local_traversable()) {
        if (invalidate == Web::InvalidateDisplayList::No)
            page().local_traversable()->set_viewport_size_for_next_frame(page().device_to_css_size(size));
        else
            page().local_traversable()->set_viewport_size(page().device_to_css_size(size), invalidate);
    }
    if (invalidate == Web::InvalidateDisplayList::PaintCommandsAndHitTestList)
        device_pixels_per_css_pixel_did_change();
    hurry_outstanding_rendering_opportunity();
}

// The viewports of the nested navigables the page hosts keep their sizes in CSS pixels as the page's device pixels per
// CSS pixel change, as their containers keep theirs, and take new sizes in device pixels, which their documents paint
// at and their compositor contexts present at. The local roots take theirs from the UI process or the pages around them.
void PageClient::device_pixels_per_css_pixel_did_change()
{
    auto changes = Web::DOM::StyleEnvironmentChange::DevicePixelRatio | Web::DOM::StyleEnvironmentChange::MediaFeatures;
    for (auto const& navigable : page().hosted_navigables()) {
        if (!navigable->is_local_root())
            navigable->set_viewport_size(navigable->viewport_rect().size(), Web::InvalidateDisplayList::PaintCommandsAndHitTestList);
        if (auto document = navigable->active_document())
            document->record_style_environment_change(changes);
    }
    Web::SVG::redraw_svg_images_for_environment_change(page(), changes);
    request_frame();
}

void PageClient::set_hosted_root_viewport(Web::HTML::CrossProcessId navigable_id, Web::DevicePixelSize const& size, Web::DevicePixelRect const& viewport_intersection, double device_pixel_ratio)
{
    auto* navigable = as_if<Web::HTML::LocalNavigable>(page().navigable_with_id(navigable_id).ptr());
    if (!navigable || !navigable->is_local_root())
        return;

    // The tab's device pixel ratio, which a page displaying none of the tab itself learns here.
    auto invalidate = m_device_pixel_ratio != device_pixel_ratio
        ? Web::InvalidateDisplayList::PaintCommandsAndHitTestList
        : Web::InvalidateDisplayList::No;
    m_device_pixel_ratio = device_pixel_ratio;

    navigable->set_viewport_size(page().device_to_css_size(size), invalidate);
    navigable->set_viewport_intersection(page().device_to_css_rect(viewport_intersection));
    if (invalidate == Web::InvalidateDisplayList::PaintCommandsAndHitTestList)
        device_pixels_per_css_pixel_did_change();
    hurry_outstanding_rendering_opportunity();
}

// A new size wants its update now. When an animation's opportunity is already outstanding, that update would
// otherwise wait for the next display tick, and the page would show the old size for one more tick.
void PageClient::hurry_outstanding_rendering_opportunity()
{
    if (!m_compositor_rendering_opportunity_outstanding)
        return;
    if (auto context = rendering_opportunity_context(); context.has_value())
        context->hurry_rendering_opportunity();
}

// The compositor context the page asks rendering opportunities of: any of its local roots'.
Optional<Web::Compositor::CompositorContextHandle&> PageClient::rendering_opportunity_context()
{
    for (auto const& navigable : page().local_roots()) {
        if (navigable->has_compositor_context())
            return navigable->compositor_context();
    }
    return {};
}

bool PageClient::hosted_documents_are_hidden() const
{
    auto local_roots = page().local_roots();
    if (local_roots.is_empty())
        return false;
    for (auto const& navigable : local_roots) {
        auto document = navigable->active_document();
        if (!document || !document->hidden())
            return false;
    }
    return true;
}

void PageClient::set_zoom_level(double zoom_level)
{
    auto previous_device_pixels_per_css_pixel = device_pixels_per_css_pixel();
    auto zoom_level_changed = m_zoom_level != zoom_level;
    m_zoom_level = zoom_level;
    if (m_pending_browser_zoom == zoom_level)
        m_pending_browser_zoom.clear();
    // A local root another page's document embeds is sized by that page again at the new zoom level.
    if (page().has_local_traversable())
        page().local_traversable()->set_viewport_size(page().device_to_css_size(m_viewport_size), Web::InvalidateDisplayList::PaintCommandsAndHitTestList);
    if (zoom_level_changed) {
        for (auto const& navigable : page().hosted_navigables())
            navigable->event_handler().did_change_browser_zoom(previous_device_pixels_per_css_pixel);
        device_pixels_per_css_pixel_did_change();
    }
}

void PageClient::request_frame()
{
    Web::HTML::main_thread_event_loop().note_rendering_update_request(m_rendering_request != RenderingRequest::None);
    if (m_rendering_request == RenderingRequest::None)
        m_rendering_request = RenderingRequest::Pending;
    request_rendering_opportunity_if_needed();
}

void PageClient::request_rendering_opportunity_if_needed()
{
    if (m_rendering_request != RenderingRequest::Pending)
        return;
    if (m_manual_rendering_opportunities)
        return;
    if (m_compositor_rendering_opportunity_outstanding || m_frame_timer->is_active())
        return;
    if (Web::HTML::main_thread_event_loop().rendering_task_queued_or_running())
        return;

    // NB: Headless tests have no display clock to follow. Schedule their frames locally so compositor IPC latency cannot
    //     let document timers overtake a requested frame. Unless the frame rate is capped, there is no frame rate to
    //     wait for: the frame comes as soon as the event loop has handled what is already pending.
    if (is_headless() && Web::HTML::Window::in_test_mode()) {
        if (m_frame_rate_capped) {
            schedule_local_rendering_opportunity();
            return;
        }
        // NB: A frame within the resolution of the time a page reads would repeat the last one's timestamp, and script
        //     would see the document timeline stand still from one frame to the next.
        static constexpr double maximum_time_resolution_in_milliseconds = 0.1;
        auto now = Web::HighResolutionTime::unsafe_shared_current_time();
        auto is_within_time_resolution = now - Web::HTML::main_thread_event_loop().last_render_opportunity_time() < maximum_time_resolution_in_milliseconds;
        m_frame_timer_purpose = FrameTimerPurpose::LocalFallback;
        m_frame_timer->restart(is_within_time_resolution ? AK::Duration::from_milliseconds(1) : AK::Duration::zero());
        return;
    }

    if (auto context = rendering_opportunity_context(); context.has_value() && context->request_rendering_opportunity(m_maximum_frames_per_second)) {
        m_compositor_rendering_opportunity_outstanding = true;
        schedule_compositor_watchdog();
        return;
    }

    schedule_local_rendering_opportunity();
}

void PageClient::schedule_local_rendering_opportunity()
{
    VERIFY(!m_frame_timer->is_active());

    auto delay = 0.0;
    auto now = Web::HighResolutionTime::unsafe_shared_current_time();
    if (m_last_scheduled_frame_dispatch_time.has_value()) {
        auto minimum_frame_interval = 1000.0 / m_maximum_frames_per_second;
        auto next_frame_dispatch_time = *m_last_scheduled_frame_dispatch_time + minimum_frame_interval;
        m_last_scheduled_frame_dispatch_time = max(now, next_frame_dispatch_time);
        delay = *m_last_scheduled_frame_dispatch_time - now;
    } else {
        m_last_scheduled_frame_dispatch_time = now;
    }

    m_frame_timer_purpose = FrameTimerPurpose::LocalFallback;
    m_frame_timer->restart(AK::Duration::from_seconds_f64(delay / 1000));
}

void PageClient::schedule_compositor_watchdog()
{
    VERIFY(!m_frame_timer->is_active());
    auto delay = 4.0 * m_last_rendering_opportunity_frame_interval;
    m_compositor_watchdog_deadline = Web::HighResolutionTime::unsafe_shared_current_time() + delay;
    m_frame_timer_purpose = FrameTimerPurpose::CompositorWatchdog;
    m_frame_timer->restart(AK::Duration::from_seconds_f64(delay / 1000));
}

void PageClient::frame_timer_fired()
{
    auto purpose = m_frame_timer_purpose;
    m_frame_timer_purpose = FrameTimerPurpose::Inactive;

    // NB: The Compositor keeps its pending request while the context is hidden. Forget our copy once its watchdog
    //     fires so becoming visible can arm a new watchdog for the retained request.
    if (hosted_documents_are_hidden()) {
        if (purpose == FrameTimerPurpose::CompositorWatchdog) {
            m_compositor_rendering_opportunity_outstanding = false;
            m_compositor_watchdog_deadline = 0;
        }
        return;
    }

    auto now = Web::HighResolutionTime::unsafe_shared_current_time();
    if (purpose == FrameTimerPurpose::CompositorWatchdog) {
        if (!m_compositor_rendering_opportunity_outstanding)
            return;
        // A timer event that became runnable before stop() may survive a subsequent restart. Do not let an event from
        // an earlier request satisfy the current request before its own watchdog deadline.
        if (now < m_compositor_watchdog_deadline) {
            m_frame_timer_purpose = FrameTimerPurpose::CompositorWatchdog;
            m_frame_timer->restart(AK::Duration::from_seconds_f64((m_compositor_watchdog_deadline - now) / 1000));
            return;
        }
        // An opportunity IPC may already be waiting behind a long main-thread task when this timer becomes runnable.
        // Defer the fallback once so an arrived reply is handled first, while a genuinely lost reply still falls back
        // on the next event-loop dispatch.
        auto watchdog_deadline = m_compositor_watchdog_deadline;
        Web::Platform::EventLoopPlugin::the().deferred_invoke(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *this }, watchdog_deadline), [](auto& page_client, auto& watchdog_deadline) {
            if (!page_client->m_compositor_rendering_opportunity_outstanding)
                return;
            if (page_client->m_compositor_watchdog_deadline != watchdog_deadline)
                return;
            if (page_client->hosted_documents_are_hidden()) {
                page_client->m_compositor_rendering_opportunity_outstanding = false;
                page_client->m_compositor_watchdog_deadline = 0;
                return;
            }
            page_client->m_compositor_rendering_opportunity_outstanding = false;
            page_client->m_compositor_watchdog_deadline = 0;
            page_client->grant_rendering_opportunity(Web::HighResolutionTime::unsafe_shared_current_time(), Web::HTML::EventLoop::RenderingOpportunitySource::Watchdog, {}, false);
        }));
        return;
    }

    if (purpose == FrameTimerPurpose::LocalFallback && m_rendering_request == RenderingRequest::Pending) {
        auto frames_come_at_any_time = is_headless() && Web::HTML::Window::in_test_mode() && !m_frame_rate_capped;
        auto cadence = frames_come_at_any_time ? 0.0 : 1000.0 / m_maximum_frames_per_second;
        grant_rendering_opportunity(now, Web::HTML::EventLoop::RenderingOpportunitySource::LocalTimer, cadence, false);
    }
}

void PageClient::rendering_opportunity(i64 frame_time_nanoseconds, double frame_interval_milliseconds, double display_interval_milliseconds, Compositing::RenderingOpportunityFrameTime frame_time_kind)
{
    if (!m_compositor_rendering_opportunity_outstanding)
        return;

    m_compositor_rendering_opportunity_outstanding = false;
    m_compositor_watchdog_deadline = 0;
    m_frame_timer->stop();
    m_frame_timer_purpose = FrameTimerPurpose::Inactive;
    if (isfinite(frame_interval_milliseconds) && frame_interval_milliseconds > 0)
        m_last_rendering_opportunity_frame_interval = frame_interval_milliseconds;
    auto frame_time = static_cast<double>(frame_time_nanoseconds) / 1'000'000.0;
    Optional<double> cadence;
    auto is_display_tick = false;
    switch (frame_time_kind) {
    case Compositing::RenderingOpportunityFrameTime::DisplayTick:
        if (rendered_display_tick_already(frame_time, display_interval_milliseconds)) {
            request_rendering_opportunity_if_needed();
            return;
        }
        cadence = m_last_rendering_opportunity_frame_interval;
        is_display_tick = true;
        break;
    case Compositing::RenderingOpportunityFrameTime::BetweenDisplayTicks:
        break;
    }
    grant_rendering_opportunity(frame_time, Web::HTML::EventLoop::RenderingOpportunitySource::Compositor, cadence, is_display_tick);
}

bool PageClient::rendered_display_tick_already(double frame_time, double display_interval) const
{
    return m_last_rendered_display_tick.has_value() && frame_time < *m_last_rendered_display_tick + display_interval / 2;
}

void PageClient::grant_rendering_opportunity(double frame_time, Web::HTML::EventLoop::RenderingOpportunitySource source, Optional<double> cadence, bool is_display_tick)
{
    m_rendering_request = RenderingRequest::Granted;
    m_granted_rendering_opportunity_time = frame_time;
    m_granted_rendering_opportunity_source = source;
    m_granted_rendering_opportunity_cadence = cadence;
    m_granted_rendering_opportunity_is_display_tick = is_display_tick;

    if (!Web::HTML::main_thread_event_loop().running_rendering_task())
        deliver_granted_rendering_opportunity();
}

void PageClient::deliver_granted_rendering_opportunity()
{
    VERIFY(m_rendering_request == RenderingRequest::Granted);
    if (!Web::HTML::main_thread_event_loop().rendering_opportunity(m_granted_rendering_opportunity_time, m_granted_rendering_opportunity_source))
        m_rendering_request = RenderingRequest::Pending;
}

void PageClient::will_begin_rendering_update()
{
    // AD-HOC: WebContent learns of one opportunity at a time, so a queued update renders at the latest opportunity on
    //         the cadence of the granted one.
    m_rendering_opportunity_for_current_update = m_rendering_request == RenderingRequest::Granted;
    if (m_rendering_opportunity_for_current_update) {
        m_rendering_request = RenderingRequest::None;
        auto rendered_opportunity = m_granted_rendering_opportunity_time;
        if (m_granted_rendering_opportunity_cadence.has_value()) {
            auto now = Web::HighResolutionTime::unsafe_shared_current_time();
            auto cadence = *m_granted_rendering_opportunity_cadence;
            auto latest_opportunity = cadence > 0 ? rendered_opportunity + floor((now - rendered_opportunity) / cadence) * cadence : now;
            if (latest_opportunity > rendered_opportunity) {
                rendered_opportunity = latest_opportunity;
                Web::HTML::main_thread_event_loop().advance_last_render_opportunity_time(latest_opportunity);
            }
        }
        if (m_granted_rendering_opportunity_is_display_tick)
            m_last_rendered_display_tick = rendered_opportunity;
        else
            m_last_rendered_display_tick.clear();
    }
}

// The popup of an extension is as big as its content, which the browser keeps within its limits: as wide as the
// content's max-content width, and as tall as the content is at the width the popup has. A popup that takes a new width
// thus lays out again, and then asks for the height at that width.
void PageClient::report_preferred_size_if_changed()
{
    if (!page().is_extension_popup() || !page().has_local_traversable())
        return;
    auto document = page().local_traversable()->active_document();
    if (!document)
        return;

    // The browser waits for the size of the popup at the viewport that it gave the page last before it shows the popup.
    // A viewport that arrives during a rendering update takes effect after that update. The popup reports nothing
    // until then. After that it reports its size even if the size is the same as before.
    if (page().local_traversable()->viewport_rect().size() != page().device_to_css_size(m_viewport_size))
        return;

    document->update_layout(Web::DOM::UpdateLayoutReason::ExtensionPopupPreferredSize);
    auto const* arena = document->layout_node_arena_if_created();
    auto size_of_content = arena ? arena->size_of_content() : Optional<Web::CSSPixelSize> {};
    if (!size_of_content.has_value())
        return;

    // NB: The browser sizes the popup in the pixels of its own UI, in which the page's CSS pixels are as big as the
    //     zoom level makes them, so the size is zoomed as well. Otherwise a page as tall as its viewport shrinks it at
    //     every layout. Such a page measures what the zoomed size gives back in CSS pixels, which are rounded to the
    //     smallest CSS length, so a size less than that length, zoomed, over a whole pixel is taken as that pixel, or
    //     the popup grows a pixel at every layout. The browser keeps a popup within 800x600 such pixels, so nothing
    //     larger is worth asking for. Clamping first also keeps rounding up from overflowing on a huge size.
    auto clamped = [&](Web::CSSPixels length, int maximum) {
        auto zoomed = clamp(length.to_double() * m_zoom_level, 0.0, static_cast<double>(maximum));
        auto rounding_error = Web::CSSPixels::smallest_positive_value().to_double() * m_zoom_level;
        if (zoomed - floor(zoomed) < rounding_error)
            return static_cast<int>(floor(zoomed));
        return static_cast<int>(ceil(zoomed));
    };
    Gfx::IntSize size { clamped(size_of_content->width(), 800), clamped(size_of_content->height(), 600) };
    if (m_last_reported_preferred_size == size)
        return;
    m_last_reported_preferred_size = size;
    client().async_did_change_preferred_size(m_id, size, m_viewport_size);
}

// The browser shows the popup of an extension once it has something to show. Many popups stay blank, or transparent,
// until the background page of their extension answers them, which may be long after they loaded.
void PageClient::report_first_paints()
{
    if (m_has_reported_first_contentful_paint || !page().is_extension_popup() || !page().has_local_traversable())
        return;
    auto traversable = page().local_traversable();
    auto document = traversable->active_document();
    if (!document)
        return;
    if (document->has_reported_first_contentful_paint()) {
        m_has_reported_first_contentful_paint = true;
        client().async_did_first_paint(m_id, document->id(), true, traversable->generation_of_current_content());
    } else if (!m_has_reported_first_paint && document->has_reported_first_paint()) {
        m_has_reported_first_paint = true;
        client().async_did_first_paint(m_id, document->id(), false, traversable->generation_of_current_content());
    }
}

bool PageClient::has_rendering_opportunity() const
{
    return m_rendering_request == RenderingRequest::Granted || m_rendering_opportunity_for_current_update;
}

void PageClient::did_finish_rendering_update()
{
    m_rendering_opportunity_for_current_update = false;
    report_preferred_size_if_changed();
    report_first_paints();
    if (m_rendering_request == RenderingRequest::Granted) {
        deliver_granted_rendering_opportunity();
        return;
    }
    request_rendering_opportunity_if_needed();
}

void PageClient::set_manual_rendering_opportunities(bool enabled)
{
    if (m_manual_rendering_opportunities == enabled)
        return;

    m_manual_rendering_opportunities = enabled;
    if (!enabled) {
        request_rendering_opportunity_if_needed();
        return;
    }

    m_frame_timer->stop();
    m_frame_timer_purpose = FrameTimerPurpose::Inactive;
    m_compositor_rendering_opportunity_outstanding = false;
    if (m_rendering_request != RenderingRequest::Granted)
        return;

    m_rendering_request = RenderingRequest::Pending;
    bool another_page_has_grant = false;
    m_owner.for_each_page([&](PageClient& page) {
        if (page.m_rendering_request == RenderingRequest::Granted)
            another_page_has_grant = true;
    });
    if (another_page_has_grant || !Web::HTML::main_thread_event_loop().remove_queued_rendering_task())
        return;

    // Pages that requested a frame while the task was queued rely on its completion to schedule their opportunities.
    m_owner.for_each_page([](PageClient& page) {
        page.request_rendering_opportunity_if_needed();
    });
}

void PageClient::inject_rendering_opportunity(double frame_time, Optional<double> cadence, bool is_display_tick)
{
    VERIFY(m_manual_rendering_opportunities);
    if (m_rendering_request != RenderingRequest::Pending)
        return;

    if (is_display_tick && cadence.has_value() && rendered_display_tick_already(frame_time, *cadence))
        return;

    if (hosted_documents_are_hidden())
        return;

    grant_rendering_opportunity(frame_time, Web::HTML::EventLoop::RenderingOpportunitySource::Manual, cadence, is_display_tick);
}

void PageClient::set_maximum_frames_per_second(double maximum_frames_per_second)
{
    if (!isfinite(maximum_frames_per_second) || maximum_frames_per_second <= 0)
        return;
    m_maximum_frames_per_second = maximum_frames_per_second;
    m_last_rendering_opportunity_frame_interval = 1000.0 / maximum_frames_per_second;
}

void PageClient::page_did_change_title(Utf16String const& title)
{
    client().async_did_change_title(m_id, WebView::truncate_page_title(title));
}

void PageClient::page_did_update_editing_history_state(bool can_undo, bool can_redo)
{
    client().async_did_update_editing_history_state(m_id, can_undo, can_redo);
}

void PageClient::page_did_set_text_fragment_indication_visibility(bool visible)
{
    client().async_did_set_text_fragment_indication_visibility(m_id, visible);
}

void PageClient::page_did_request_certificate_warning(Web::HTML::CrossProcessId document_state_id)
{
    client().async_did_request_certificate_warning(m_id, document_state_id);
}

void PageClient::page_did_request_resize_window(Gfx::IntSize size, Function<void()> on_complete)
{
    client().async_did_request_resize_window(m_id, size, m_requests.track([on_complete = move(on_complete)](IPC::ReplyOr<void>) {
        if (on_complete)
            on_complete();
    }));
}

void PageClient::page_did_request_reposition_window(Gfx::IntPoint position, Function<void()> on_complete)
{
    client().async_did_request_reposition_window(m_id, position, m_requests.track([on_complete = move(on_complete)](IPC::ReplyOr<void>) {
        if (on_complete)
            on_complete();
    }));
}

void PageClient::page_did_request_restore_window()
{
    client().async_did_request_restore_window(m_id);
}

void PageClient::page_did_request_maximize_window(Function<void()> on_complete)
{
    client().async_did_request_maximize_window(m_id, m_requests.track([on_complete = move(on_complete)](IPC::ReplyOr<void>) {
        if (on_complete)
            on_complete();
    }));
}

void PageClient::page_did_request_minimize_window()
{
    client().async_did_request_minimize_window(m_id);
}

void PageClient::page_did_request_fullscreen_window()
{
    client().async_did_request_fullscreen_window(m_id);
}

void PageClient::page_did_request_exit_fullscreen()
{
    client().async_did_request_exit_fullscreen(m_id);
}

void PageClient::page_did_stop_middle_button_scroll(u64 input_event_id)
{
    client().async_did_stop_middle_button_scroll(m_id, input_event_id);
}

void PageClient::page_did_request_pointer_lock(Web::HTML::CrossProcessId document_id, bool has_transient_activation, Function<void(Web::PointerLockResponse)> callback)
{
    client().async_did_request_pointer_lock(m_id, document_id, has_transient_activation, m_requests.track([callback = move(callback)](IPC::ReplyOr<Web::PointerLockResponse> reply) {
        callback(reply.value_or(Web::PointerLockResponse::Denied));
    }));
}

void PageClient::page_did_release_pointer_lock(bool released_by_document)
{
    client().async_did_release_pointer_lock(m_id, released_by_document);
}

void PageClient::page_did_exit_picture_in_picture()
{
    client().async_did_exit_picture_in_picture(m_id);
}

void PageClient::page_did_change_picture_in_picture_video_size(Gfx::IntSize video_size)
{
    client().async_did_change_picture_in_picture_video_size(m_id, video_size);
}

void PageClient::page_did_change_picture_in_picture_player_controls_visibility(bool shown)
{
    client().async_did_change_picture_in_picture_player_controls_visibility(m_id, shown);
}

void PageClient::page_did_enter_tooltip_area(ByteString const& title)
{
    client().async_did_enter_tooltip_area(m_id, title);
}

void PageClient::page_did_leave_tooltip_area()
{
    client().async_did_leave_tooltip_area(m_id);
}

void PageClient::page_did_click_link(Web::HTML::PreparedNavigationDescriptor navigation, ByteString const& target, unsigned modifiers)
{
    client().async_did_click_link(m_id, move(navigation), target, modifiers);
}

void PageClient::page_did_middle_click_link(Web::HTML::PreparedNavigationDescriptor navigation, ByteString const& target, unsigned modifiers)
{
    client().async_did_middle_click_link(m_id, move(navigation), target, modifiers);
}

void PageClient::page_did_change_active_document_in_top_level_browsing_context(Web::DOM::Document& document)
{
    clear_pending_dom_mutations();
    m_has_reported_first_paint = false;
    m_has_reported_first_contentful_paint = false;

    if (m_web_ui && &m_web_ui->document() != &document)
        m_web_ui.clear();

    // The output that DevTools gets once it asks belongs to the document that the tab shows.
    if (m_top_level_console_document.ptr().ptr() != &document)
        m_console_output_buffer = {};

    if (Web::HTML::attach_devtools_console(document))
        m_top_level_console_document = document;
}

void PageClient::page_did_change_active_document_in_child_navigable(Web::DOM::Document& document)
{
    // An iframe's document logs to the tab's console too.
    // NB: Only an active document has its console read, so a document gets one when it becomes active, and the many
    //     documents that never do (such as those DOMParser creates) never incur one.
    (void)Web::HTML::attach_devtools_console(document);
}

void PageClient::page_did_finish_loading(Web::HTML::CrossProcessId navigable_id, Web::HTML::CrossProcessId document_id)
{
    // The UI announces the load from the accessibility tree it holds, so send it the changes still waiting first: They
    // arrive ahead of the load finishing.
    auto update_is_waiting = (m_accessibility_update_timer && m_accessibility_update_timer->is_active()) || m_accessibility_publish_is_queued;
    if (update_is_waiting && page().accessibility_interested()) {
        m_accessibility_update_timer->stop();
        m_accessibility_publish_is_queued = false;
        publish_accessibility_tree(false);
    }
    // The browser may hear that a popup has loaded before the popup renders, and needs its size to show it.
    report_preferred_size_if_changed();
    client().async_did_finish_loading(m_id, navigable_id, document_id);
}

void PageClient::page_did_request_hyperlink_download(Web::HTML::SerializedEnvironmentSettingsObject const& fetch_client, URL::URL const& url, Optional<ByteString> const& proposed_filename, Web::ReferrerPolicy::ReferrerPolicy referrer_policy)
{
    client().async_did_request_hyperlink_download(m_id, fetch_client, url, proposed_filename, referrer_policy);
}

void PageClient::page_did_change_accessibility_focus(Web::UniqueNodeID node_id)
{
    // Report the focus once the current task has run to completion, and only where it ended up: the focus update steps
    // blur the old element — which lands the document's focus on its root — before they focus the new one, and
    // reporting each step in turn would flash the AT to the top of the page on every focus move. Blink defers its
    // focus handling the same way (AXObjectCacheImpl::HandleFocusedUIElementChanged queues a tree update, and the
    // browser reads the focus back once it runs), and WebKit reports a move within a document as one change
    // (Document::setFocusedElement hands AXObjectCache::onFocusChange the old and the new element together).
    m_pending_accessibility_focus = static_cast<i64>(node_id.value());
    if (!m_accessibility_focus_timer) {
        m_accessibility_focus_timer = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(0), [this] {
            if (m_is_closed)
                return;
            if (auto pending = exchange(m_pending_accessibility_focus, {}); pending.has_value())
                client().async_did_accessibility_focus_change(m_id, *pending);
        });
    }
    if (!m_accessibility_focus_timer->is_active())
        m_accessibility_focus_timer->start();
}

void PageClient::page_did_change_accessibility_tree()
{
    schedule_accessibility_tree_update();
}

void PageClient::schedule_accessibility_tree_update(AccessibilityUpdateDelay delay)
{
    if (!page().accessibility_interested())
        return;

    if (!m_accessibility_update_timer) {
        m_accessibility_update_timer = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(200), [this] {
            if (m_is_closed || !page().accessibility_interested() || m_accessibility_publish_is_queued)
                return;

            // The clock lanes only record frames beside a task, so the tree is built in one: the page keeps painting
            // where the compositor scrolls to while a large tree is built.
            m_accessibility_publish_is_queued = true;
            Web::HTML::queue_a_task(Web::HTML::Task::Source::Unspecified, Web::HTML::main_thread_event_loop(), nullptr, GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *this }), [](auto& self) {
                if (!exchange(self->m_accessibility_publish_is_queued, false) || self->m_is_closed || !self->page().accessibility_interested())
                    return;
                self->publish_accessibility_tree(false);
            }));
        });
    }

    // Start the timer only while it isn't running, rather than restarting it: a restart on every mutation would push
    // the update out again each time, and a page that mutates faster than the interval (a clock, a ticker, a progress
    // counter, a live region logging output) would never get its tree rebuilt at all. So a burst of changes reaches
    // the AT 200 ms after the first of them, and a steadily mutating page gets a fresh tree every 200 ms — the way
    // Gecko (NotificationController::ScheduleProcessing), WebKit (AXObjectCache::deferElementAddedOrRemoved starts
    // m_performCacheUpdateTimer only while it's inactive) and Blink (AXObjectCacheImpl::ScheduleAXUpdate) coalesce.
    //
    // OPTIMIZATION: A publish walks the whole tree, so on a huge document it can take longer than the interval, and a
    //               document that keeps changing (one the parser is still streaming in, e.g.) would then spend nearly
    //               all its time publishing. So the wait is at least three times as long as the last publish took,
    //               which keeps publishing to a quarter of the time at most. How long a publish takes depends on its
    //               document, so a newly navigated-to document starts again from the shortest wait.
    static constexpr auto MINIMUM_INTERVAL = AK::Duration::from_milliseconds(200);

    // But the AT waits for what its own action changed, so that update comes after the shortest wait, even if a longer
    // one is already running.
    if (delay == AccessibilityUpdateDelay::Minimum) {
        if (!m_accessibility_update_timer->is_active() || m_accessibility_update_timer->interval() > MINIMUM_INTERVAL)
            m_accessibility_update_timer->restart(MINIMUM_INTERVAL);
        return;
    }

    auto last_publish = AK::Duration::zero();
    if (page().has_local_traversable()) {
        if (auto document = page().local_traversable()->active_document(); document && document->unique_id() == m_last_accessibility_publish_document_id)
            last_publish = m_last_accessibility_publish_duration;
    }
    auto interval = max(MINIMUM_INTERVAL, last_publish + last_publish + last_publish);
    // A wait already running is kept, unless it's longer than the document's own: one a slow document armed before the
    // page navigated away from it.
    if (!m_accessibility_update_timer->is_active() || m_accessibility_update_timer->interval() > interval)
        m_accessibility_update_timer->restart(interval);
}

void PageClient::publish_accessibility_tree(bool whole_tree_requested)
{
    // The tab's document can move to another process, which leaves this page's traversable remote, with no document of
    // its own to report.
    if (!page().has_local_traversable())
        return;
    auto document = page().local_traversable()->active_document();
    if (!document)
        return;
    document->update_layout(Web::DOM::UpdateLayoutReason::InspectAccessibilityTree);

    // Only the tree's own cost sets the wait before the next update, not the layout the page would do anyway.
    auto start_time = MonotonicTime::now();
    ScopeGuard record_duration = [&] {
        m_last_accessibility_publish_duration = MonotonicTime::now() - start_time;
        m_last_accessibility_publish_document_id = document->unique_id();
    };

    // The UI has the tree of the document it was last sent, which is not this one's when the page shows another.
    auto change = document->build_accessibility_tree_change(whole_tree_requested || m_must_publish_whole_accessibility_tree || m_last_accessibility_publish_document_id != document->unique_id());
    if (change.is_whole_tree) {
        auto tree = WebView::EncodedAccessibilityTree::encode(change.nodes);
        change.nodes = {};
        if (tree.is_error()) {
            dbgln("Unable to encode the accessibility tree: {}", tree.error());
            m_must_publish_whole_accessibility_tree = true;
            return;
        }
        m_must_publish_whole_accessibility_tree = false;
        client().async_did_get_accessibility_tree(m_id, ++m_accessibility_tree_sequence, tree.release_value());
        return;
    }
    if (change.nodes.is_empty() && change.removed_ids.is_empty())
        return;
    auto delta = WebView::EncodedAccessibilityTreeDelta::encode({ move(change.nodes), move(change.removed_ids) });
    if (delta.is_error()) {
        // The UI notices the gap in the sequence and asks for the whole tree.
        dbgln("Unable to encode an accessibility tree change: {}", delta.error());
        ++m_accessibility_tree_sequence;
        return;
    }
    auto base_sequence = m_accessibility_tree_sequence++;
    client().async_did_change_accessibility_tree(m_id, base_sequence, m_accessibility_tree_sequence, delta.release_value());
}

void PageClient::page_did_finish_test(Utf16String const& text)
{
    if (auto* test_connection = client().test_connection())
        test_connection->async_did_finish_test(m_id, text.to_utf8());
}

void PageClient::page_did_receive_reference_test_metadata(JsonValue metadata)
{
    if (auto* test_connection = client().test_connection())
        test_connection->async_did_receive_reference_test_metadata(m_id, metadata);
}

Optional<u64> PageClient::prepare_text_fragment_generation(GC::Ptr<Web::DOM::Range> range)
{
    // Only the latest context menu can request a URL; release ranges from earlier requests.
    m_pending_text_fragment_generation_ranges.clear();
    if (!range)
        return {};

    auto generation_id = m_next_text_fragment_generation_id++;
    m_pending_text_fragment_generation_ranges.set(generation_id, *range);
    return generation_id;
}

Optional<URL::URL> PageClient::generate_text_fragment_url(u64 generation_id)
{
    auto range = m_pending_text_fragment_generation_ranges.take(generation_id);
    if (!range.has_value())
        return {};

    auto navigable = page().hosted_focused_navigable();
    GC::Ptr<Web::DOM::Document> document;
    if (navigable)
        document = navigable->active_document();
    if (!document || &(*range)->start_container()->document() != document.ptr() || &(*range)->end_container()->document() != document.ptr())
        return {};

    return document->generate_text_fragment_url(**range, document->url());
}

void PageClient::page_did_request_context_menu(Web::HTML::CrossProcessId local_root_id, Web::HTML::CrossProcessId navigable_id, Web::CSSPixelPoint content_position, Web::ContextMenuForInputEventsTarget for_input_events_target, Optional<Utf16String> misspelled_word, GC::Ptr<Web::DOM::Range> selected_text_range, String extension_options)
{
    auto text_fragment_generation_id = prepare_text_fragment_generation(selected_text_range);
    client().async_did_request_context_menu(m_id, local_root_id, navigable_id, page().css_to_device_point(content_position).to_type<int>(), for_input_events_target, move(misspelled_word), text_fragment_generation_id, move(extension_options));
}

void PageClient::page_did_request_spelling_menu_action_for_testing(Web::SpellingMenuActionForTesting action, u32 guess_index)
{
    client().async_did_request_spelling_menu_action_for_testing(m_id, action, guess_index);
}

void PageClient::page_did_request_link_context_menu(Web::HTML::CrossProcessId local_root_id, Web::HTML::CrossProcessId navigable_id, Web::CSSPixelPoint content_position, Web::HTML::PreparedNavigationDescriptor navigation, String link_text, unsigned modifiers, Utf16String selected_text, GC::Ptr<Web::DOM::Range> selected_text_range, Optional<ByteString> download_filename, String extension_options)
{
    auto text_fragment_generation_id = prepare_text_fragment_generation(selected_text_range);
    client().async_did_request_link_context_menu(m_id, local_root_id, navigable_id, page().css_to_device_point(content_position).to_type<int>(), move(navigation), move(link_text), modifiers, move(selected_text), text_fragment_generation_id, move(download_filename), move(extension_options));
}

void PageClient::page_did_request_image_context_menu(Web::HTML::CrossProcessId local_root_id, Web::HTML::CrossProcessId navigable_id, Web::CSSPixelPoint content_position, Web::HTML::PreparedNavigationDescriptor navigation, String link_text, unsigned modifiers, bool image_can_be_copied, Optional<Web::HTML::PreparedNavigationDescriptor> link_navigation, Optional<ByteString> link_download_filename, Optional<String> image_mime_type, Web::HTML::ResourceRequestSettings const& request_settings, String extension_options)
{
    client().async_did_request_image_context_menu(m_id, local_root_id, navigable_id, page().css_to_device_point(content_position).to_type<int>(), move(navigation), move(link_text), modifiers, image_can_be_copied, move(link_navigation), move(link_download_filename), move(image_mime_type), request_settings, move(extension_options));
}

void PageClient::page_did_request_media_context_menu(Web::HTML::CrossProcessId local_root_id, Web::HTML::CrossProcessId navigable_id, Web::CSSPixelPoint content_position, ByteString const& target, unsigned modifiers, Web::Page::MediaContextMenu const& menu, Optional<Web::HTML::PreparedNavigationDescriptor> navigation, Web::HTML::ResourceRequestSettings const& request_settings, String extension_options)
{
    client().async_did_request_media_context_menu(m_id, local_root_id, navigable_id, page().css_to_device_point(content_position).to_type<int>(), target, modifiers, menu, move(navigation), request_settings, move(extension_options));
}

void PageClient::set_geolocation_emulated_position(WebView::GeolocationPositionData const& position, Optional<u16> error_code)
{
    auto data = geolocation_result_from_ipc(position, error_code);
    page().set_emulated_position_data(data.has_value() ? &data.value() : nullptr);
}

static void receive_geolocation_position(Web::Page& page, u64 request_id, WebView::GeolocationPositionData const& position, Optional<u16> error_code)
{
    page.receive_geolocation_position(request_id, geolocation_result_from_ipc(position, error_code).value_or({ .is_error = true, .error_code = Web::Geolocation::GeolocationPositionErrorCode::PositionUnavailable }));
}

void PageClient::geolocation_position_response(u64 request_id, WebView::GeolocationPositionData const& position, Optional<u16> error_code)
{
    receive_geolocation_position(page(), request_id, position, error_code);
}

void PageClient::page_did_request_geolocation_position(u64 request_id, Web::HTML::CrossProcessId requesting_document_id)
{
    client().async_did_request_geolocation_position(m_id, request_id, requesting_document_id, m_geolocation_request.track([page = GC::Root { page() }, request_id](IPC::ReplyOr<Messages::WebContentClient::DidRequestGeolocationPositionResponse> reply) {
        if (!reply.is_error())
            receive_geolocation_position(*page, request_id, reply.value().position(), reply.value().error_code());
        else if (reply.error() != IPC::ReplyError::Cancelled)
            receive_geolocation_position(*page, request_id, {}, {});
    }));
}

void PageClient::page_did_request_permission(Web::HTML::CrossProcessId requesting_document_id, Utf16String const& name, bool names_device, PermissionPromptCallback callback)
{
    client().async_did_request_permission(m_id, requesting_document_id, name, names_device, m_requests.track([callback = GC::Root { callback }](IPC::ReplyOr<Web::Permissions::EffectiveState> reply) {
        callback->function()(reply.value_or(Web::Permissions::EffectiveState::Denied));
    }));
}

void PageClient::page_did_request_display_capture(Web::HTML::CrossProcessId requesting_document_id, ScreenCapture::SelectionOptions options, bool show_cursor, Web::Page::DisplayCaptureCallback callback)
{
    client().async_did_request_display_capture(m_id, requesting_document_id, options, show_cursor, m_requests.track([callback = GC::Root { callback }](IPC::ReplyOr<Web::Page::DisplayCaptureOutcome> reply) {
        callback->function()(reply.value_or(ScreenCapture::DisplayCaptureDenial::Failed));
    }));
}

void PageClient::page_did_fail_to_start_display_capture(u64 session_id)
{
    client().async_did_fail_to_start_display_capture(m_id, session_id);
}

void PageClient::page_did_request_show_notification(u64 notification_id, Web::HTML::CrossProcessId document_id, Web::NotificationsAPI::NotificationData const& data, RefPtr<Gfx::Bitmap const> icon, GC::Ref<GC::Function<void(bool)>> callback)
{
    Optional<Gfx::ShareableBitmap> shareable_icon;
    if (icon)
        shareable_icon = icon->to_shareable_bitmap();
    client().async_did_request_show_notification(m_id, notification_id, document_id, data, move(shareable_icon), m_requests.track([callback = GC::Root { callback }](IPC::ReplyOr<bool> reply) {
        callback->function()(reply.value_or(false));
    }));
}

void PageClient::page_did_request_close_notification(u64 notification_id)
{
    client().async_did_request_close_notification(m_id, notification_id);
}

void PageClient::page_did_abandon_notification(u64 notification_id)
{
    client().async_did_abandon_notification(m_id, notification_id);
}

void PageClient::page_did_handle_notification_click(u64 notification_id, bool into_focus)
{
    client().async_did_handle_notification_click(m_id, notification_id, into_focus);
}

template<typename Result>
IPC::ReplyCallback<Result> PageClient::track_web_authentication_request(u64 request_id, Web::HTML::CrossProcessId document_id, GC::Ref<GC::Function<void(Result const&)>> callback)
{
    auto request = make<WebAuthenticationRequest>();
    request->id = request_id;
    request->document_id = document_id;
    auto on_reply = request->scope.track([this, request_id, callback = GC::Root { callback }](IPC::ReplyOr<Result> reply) {
        m_web_authentication_requests.remove_first_matching([&](auto const& request) { return request->id == request_id; });
        callback->function()(reply.value_or(Web::WebAuthentication::AuthenticatorError::NotAllowed));
    });
    m_web_authentication_requests.append(move(request));
    return on_reply;
}

u64 PageClient::page_did_request_make_credential(Web::HTML::CrossProcessId document_id, Web::WebAuthentication::MakeCredentialRequest const& request, MakeCredentialCallback callback)
{
    auto request_id = m_next_web_authentication_request_id++;
    client().async_did_request_make_credential(m_id, document_id, request, track_web_authentication_request(request_id, document_id, callback));
    return request_id;
}

u64 PageClient::page_did_request_get_assertion(Web::HTML::CrossProcessId document_id, Web::WebAuthentication::GetAssertionRequest const& request, GetAssertionCallback callback)
{
    auto request_id = m_next_web_authentication_request_id++;
    client().async_did_request_get_assertion(m_id, document_id, request, track_web_authentication_request(request_id, document_id, callback));
    return request_id;
}

void PageClient::page_did_cancel_web_authentication_requests_of_document(Web::HTML::CrossProcessId document_id)
{
    for (;;) {
        auto index = m_web_authentication_requests.find_first_index_if([&](auto const& request) { return request->document_id == document_id; });
        if (!index.has_value())
            return;
        m_web_authentication_requests.take(*index)->scope.cancel_all();
    }
}

void PageClient::page_did_cancel_web_authentication_request(u64 request_id)
{
    auto index = m_web_authentication_requests.find_first_index_if([&](auto const& request) { return request->id == request_id; });
    if (!index.has_value())
        return;
    // NB: The page hears of the end of the request once it has run the abort steps that got us here.
    Core::deferred_invoke([request = m_web_authentication_requests.take(*index)] { request->scope.cancel_all(); });
}

void PageClient::page_did_focus_web_authentication_field(Web::HTML::CrossProcessId document_id)
{
    client().async_did_focus_web_authentication_field(m_id, document_id);
}

bool PageClient::page_did_request_is_user_verifying_platform_authenticator_available()
{
    return client().did_request_is_user_verifying_platform_authenticator_available(m_id);
}

static String answer_for_testing(bool answer)
{
    return answer ? "true"_string : "false"_string;
}

static ScreenCapture::SyntheticSelection synthetic_display_capture_selection_named(StringView name)
{
    if (name == "monitor"sv)
        return ScreenCapture::SyntheticSelection::Monitor;
    if (name == "window"sv)
        return ScreenCapture::SyntheticSelection::Window;
    if (name == "cancelled-by-user"sv)
        return ScreenCapture::SyntheticSelection::CancelledByUser;
    if (name == "failure"sv)
        return ScreenCapture::SyntheticSelection::Failure;
    if (name == "window-whose-streams-fail-to-open"sv)
        return ScreenCapture::SyntheticSelection::WindowWhoseStreamsFailToOpen;
    if (name == "stays-pending"sv)
        return ScreenCapture::SyntheticSelection::StaysPending;
    VERIFY_NOT_REACHED();
}

static ScreenCapture::SourceEnd display_capture_source_end_named(StringView name)
{
    if (name == "gone"sv)
        return ScreenCapture::SourceEnd::Gone;
    if (name == "stopped-by-system"sv)
        return ScreenCapture::SourceEnd::StoppedBySystem;
    if (name == "failed"sv)
        return ScreenCapture::SourceEnd::Failed;
    VERIFY_NOT_REACHED();
}

static ScreenCapture::BrowserPickerAnswerForTesting browser_picker_answer_named(StringView name)
{
    if (name == "monitor"sv)
        return ScreenCapture::BrowserPickerAnswerForTesting::Monitor;
    if (name == "window"sv)
        return ScreenCapture::BrowserPickerAnswerForTesting::Window;
    if (name == "cancel"sv)
        return ScreenCapture::BrowserPickerAnswerForTesting::Cancel;
    if (name == "stays-open"sv)
        return ScreenCapture::BrowserPickerAnswerForTesting::StaysOpen;
    VERIFY_NOT_REACHED();
}

static void exit_after_losing_test_connection(StringView message)
{
    dbgln("WebContent client disconnected during {}. Exiting peacefully.", message);
    Core::Process::terminate_immediately(0);
}

String PageClient::page_did_make_request_for_testing(StringView action, ReadonlySpan<String> arguments)
{
    if (action == "set-browser-zoom"sv) {
        auto factor = arguments[0].to_number<double>().value();
        // NB: The zoom level arrives from the UI process with every page it shows the tab in, and with any viewport it sent
        //     before: wait for the one it sends back at this factor, as the UI process clamps it.
        m_pending_browser_zoom = WebView::clamp_zoom_level(factor);
        client().async_did_set_browser_zoom(m_id, factor);
        auto pause_handle = Web::HTML::main_thread_event_loop().pause(Web::HTML::EventLoop::UpdateTheRendering::No);
        Web::Platform::EventLoopPlugin::the().spin_until(GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self) {
            return !self.m_pending_browser_zoom.has_value() || !self.is_connection_open();
        }));
    } else if (action == "set-device-pixel-ratio"sv) {
        auto ratio = arguments[0].to_number<double>().value();
        set_viewport(m_viewport_size, ratio);
        // NB: The UI process hands its device pixel ratio to each page it shows the tab in, and to this page with a viewport
        //     it sent before the ratio changed here. A page that shows the tab has the UI process take the ratio, and waits
        //     for the viewport it sends back.
        if (!page().local_traversable()->is_top_level_traversable())
            return {};
        m_pending_device_pixel_ratio_for_testing = ratio;
        client().async_did_set_device_pixel_ratio_for_testing(m_id, ratio);
        auto pause_handle = Web::HTML::main_thread_event_loop().pause(Web::HTML::EventLoop::UpdateTheRendering::No);
        Web::Platform::EventLoopPlugin::the().spin_until(GC::create_function(GC::Heap::the(), GC::captures(*this), [](auto& self) {
            return !self.m_pending_device_pixel_ratio_for_testing.has_value() || !self.is_connection_open();
        }));
    } else if (action == "expire-cookies-with-time-offset"sv) {
        if (auto* test_connection = client().test_connection())
            test_connection->did_expire_cookies_with_time_offset(AK::Duration::from_seconds(arguments[0].to_number<i64>().value()));
        // The acknowledged expiration precedes subsequent cookie reads on the main connection.
        for (auto const& navigable : page().hosted_navigables()) {
            if (auto document = navigable->active_document())
                document->reset_cookie_version();
        }
    } else if (action == "reset-gamepad-access"sv) {
        m_did_start_using_gamepads = false;
        if (auto* test_connection = client().test_connection(); test_connection && test_connection->is_open())
            test_connection->async_reset_gamepad_access_for_testing(m_id);
    } else if (action == "copy-selection"sv) {
        client().async_did_request_copy_selection_for_testing(m_id);
    } else if (action == "cut-selection"sv) {
        client().async_did_request_cut_selection_for_testing(m_id);
    } else if (action == "paste-from-clipboard"sv) {
        client().async_did_request_paste_from_clipboard_for_testing(m_id);
    } else if (action == "set-disk-cache-enabled-for-navigations"sv) {
        client().async_did_set_disk_cache_enabled_for_navigations_for_testing(m_id, arguments[0] == "true"sv);
    } else if (action == "set-system-focus"sv) {
        // Synchronous, so that the UI process has the new focus before input the test sends next over the test connection.
        client().did_request_set_system_focus(m_id, arguments[0] == "true"sv);
    } else if (action == "set-system-visibility-state"sv) {
        client().async_did_request_set_system_visibility_state(m_id, arguments[0] == "hidden"sv ? Web::HTML::VisibilityState::Hidden : Web::HTML::VisibilityState::Visible);
    } else if (action == "virtual-authenticator-command"sv) {
        return client().did_request_virtual_authenticator_command_for_testing(m_id, arguments[0], arguments[1]);
    } else if (action == "notifications-state"sv) {
        return client().did_request_notifications_state_for_testing(m_id);
    } else if (action == "click-notification"sv) {
        client().async_did_request_click_notification_for_testing(m_id, arguments[0].to_number<u64>().value());
    } else if (action == "click-notification-by-id"sv) {
        client().async_did_request_click_notification_by_id_for_testing(m_id, arguments[0].to_number<u64>().value());
    } else if (action == "dismiss-notification"sv) {
        client().async_did_request_dismiss_notification_for_testing(m_id, arguments[0].to_number<u64>().value());
    } else if (action == "hold-next-notification-show"sv) {
        client().async_did_request_hold_next_notification_show_for_testing(m_id);
    } else if (action == "fail-held-notification-show"sv) {
        client().async_did_request_fail_held_notification_show_for_testing(m_id);
    } else if (action == "extension-popup-state"sv) {
        return client().did_request_extension_popup_state_for_testing(m_id);
    } else if (auto* test_connection = client().test_connection(); !test_connection) {
        return "{}"_string;
    } else if (action == "set-test-timeout"sv) {
        test_connection->async_did_set_test_timeout(m_id, arguments[0].to_number<double>().value());
    } else if (action == "simulate-worker-request-server-connection-loss"sv) {
        if (!test_connection->send_sync_but_allow_failure<Messages::WebContentTestClient::DidSimulateWorkerRequestServerConnectionLoss>(m_id))
            exit_after_losing_test_connection("DidSimulateWorkerRequestServerConnectionLoss"sv);
    } else if (action == "reload-stored-service-worker-registrations"sv) {
        if (!test_connection->send_sync_but_allow_failure<Messages::WebContentTestClient::DidRequestReloadOfStoredServiceWorkerRegistrationsForTesting>(m_id))
            exit_after_losing_test_connection("DidRequestReloadOfStoredServiceWorkerRegistrationsForTesting"sv);
    } else if (action == "terminate-service-worker"sv) {
        if (!test_connection->send_sync_but_allow_failure<Messages::WebContentTestClient::DidRequestServiceWorkerTerminationForTesting>(m_id, arguments[0].to_number<u64>().value(), arguments[1] == "true"sv))
            exit_after_losing_test_connection("DidRequestServiceWorkerTerminationForTesting"sv);
    } else if (action == "crash-remote-frame-processes"sv) {
        test_connection->async_did_request_crash_of_remote_frame_processes_for_testing(m_id);
    } else if (action == "close-tab"sv) {
        test_connection->async_did_request_close_tab_for_testing(m_id);
    } else if (action == "stop-loading"sv) {
        test_connection->async_did_request_stop_loading_for_testing(m_id);
    } else if (action == "reload"sv) {
        test_connection->async_did_request_reload_for_testing(m_id, arguments[0] == "true"sv);
    } else if (action == "traverse-history-by-delta"sv) {
        test_connection->async_did_request_traverse_history_by_delta_for_testing(m_id, arguments[0].to_number<i32>().value());
    } else if (action == "echo-server-hostname"sv) {
        return test_connection->did_request_echo_server_hostname(m_id);
    } else if (action == "site-isolation-process-tree"sv) {
        return test_connection->did_request_site_isolation_process_tree_for_testing(m_id);
    } else if (action == "ui-process-session-history"sv) {
        return test_connection->did_request_ui_process_session_history_for_testing(m_id);
    } else if (action == "capture-session-history-snapshot"sv) {
        return answer_for_testing(test_connection->did_request_capture_session_history_snapshot_for_testing(m_id));
    } else if (action == "restore-session-history-snapshot"sv) {
        return answer_for_testing(test_connection->did_request_restore_session_history_snapshot_for_testing(m_id));
    } else if (action == "record-reported-session-history"sv) {
        return answer_for_testing(test_connection->did_request_record_reported_session_history_for_testing(m_id));
    } else if (action == "reported-session-history"sv) {
        return test_connection->did_request_reported_session_history_for_testing(m_id);
    } else if (action == "tab-is-playing-audio"sv) {
        return answer_for_testing(test_connection->did_request_tab_is_playing_audio_for_testing(m_id));
    } else if (action == "tab-is-heard-playing-audio"sv) {
        return answer_for_testing(test_connection->did_request_tab_is_heard_playing_audio_for_testing(m_id));
    } else if (action == "tab-is-using-microphone"sv) {
        return answer_for_testing(test_connection->did_request_tab_is_using_microphone_for_testing(m_id));
    } else if (action == "tab-is-capturing-audio"sv) {
        return answer_for_testing(test_connection->did_request_tab_is_capturing_audio_for_testing(m_id));
    } else if (action == "tab-is-capturing-video"sv) {
        return answer_for_testing(test_connection->did_request_tab_is_capturing_video_for_testing(m_id));
    } else if (action == "report-audio-capture"sv) {
        (void)test_connection->send_sync_but_allow_failure<Messages::WebContentTestClient::ReportAudioCaptureForTesting>(m_id, Web::PageId { arguments[0].to_number<u64>().value() }, arguments[1] == "true"sv);
    } else if (action == "retire-picture-in-picture-window"sv) {
        (void)test_connection->send_sync_but_allow_failure<Messages::WebContentTestClient::RetirePictureInPictureWindowForTesting>(m_id);
    } else if (action == "set-next-permission-prompt-outcome"sv) {
        (void)test_connection->send_sync_but_allow_failure<Messages::WebContentTestClient::SetNextPermissionPromptOutcomeForTesting>(m_id, arguments[0], arguments[1], arguments[2] == "true"sv);
    } else if (action == "set-paste-confirmation-answer"sv) {
        (void)test_connection->send_sync_but_allow_failure<Messages::WebContentTestClient::SetPasteConfirmationAnswerForTesting>(m_id, arguments[0], arguments[1].to_number<u32>().value());
    } else if (action == "set-system-microphone-authorization"sv) {
        (void)test_connection->send_sync_but_allow_failure<Messages::WebContentTestClient::SetSystemMicrophoneAuthorizationForTesting>(m_id, arguments[0], arguments[1], arguments[2] == "true"sv);
    } else if (action == "release-system-microphone-answer"sv) {
        (void)test_connection->send_sync_but_allow_failure<Messages::WebContentTestClient::ReleaseSystemMicrophoneAnswerForTesting>(m_id);
    } else if (action == "microphone-state"sv) {
        return test_connection->did_request_microphone_state_for_testing(m_id);
    } else if (action == "set-system-camera-authorization"sv) {
        (void)test_connection->send_sync_but_allow_failure<Messages::WebContentTestClient::SetSystemCameraAuthorizationForTesting>(m_id, arguments[0], arguments[1], arguments[2] == "true"sv);
    } else if (action == "release-system-camera-answer"sv) {
        (void)test_connection->send_sync_but_allow_failure<Messages::WebContentTestClient::ReleaseSystemCameraAnswerForTesting>(m_id);
    } else if (action == "camera-state"sv) {
        return test_connection->did_request_camera_state_for_testing(m_id);
    } else if (action == "release-held-permission-prompt"sv) {
        (void)test_connection->send_sync_but_allow_failure<Messages::WebContentTestClient::ReleaseHeldPermissionPromptForTesting>(m_id, arguments[0].to_number<u32>().value());
    } else if (action == "set-next-display-capture-selection"sv) {
        (void)test_connection->send_sync_but_allow_failure<Messages::WebContentTestClient::SetNextSyntheticDisplayCaptureSelectionForTesting>(m_id, synthetic_display_capture_selection_named(arguments[0]));
    } else if (action == "end-display-capture-sources"sv) {
        (void)test_connection->send_sync_but_allow_failure<Messages::WebContentTestClient::EndDisplayCaptureSourcesForTesting>(m_id, display_capture_source_end_named(arguments[0]));
    } else if (action == "set-display-capture-sources-muted"sv) {
        (void)test_connection->send_sync_but_allow_failure<Messages::WebContentTestClient::SetDisplayCaptureSourcesMutedForTesting>(m_id, arguments[0] == "true"sv);
    } else if (action == "resize-display-capture-sources"sv) {
        (void)test_connection->send_sync_but_allow_failure<Messages::WebContentTestClient::ResizeDisplayCaptureSourcesForTesting>(m_id, arguments[0].to_number<u32>().value(), arguments[1].to_number<u32>().value());
    } else if (action == "stop-display-capture"sv) {
        (void)test_connection->send_sync_but_allow_failure<Messages::WebContentTestClient::StopDisplayCaptureForTesting>(m_id);
    } else if (action == "display-capture-session-count"sv) {
        auto response = test_connection->send_sync_but_allow_failure<Messages::WebContentTestClient::DidRequestDisplayCaptureSessionCountForTesting>(m_id);
        return String::number(response ? response->count() : 0u);
    } else if (action == "display-sharing-state"sv) {
        auto response = test_connection->send_sync_but_allow_failure<Messages::WebContentTestClient::DidRequestDisplaySharingStateForTesting>(m_id);
        return response ? response->take_state() : "{}"_string;
    } else if (action == "set-next-display-capture-choice"sv) {
        (void)test_connection->send_sync_but_allow_failure<Messages::WebContentTestClient::SetNextDisplayCaptureChoiceForTesting>(m_id, browser_picker_answer_named(arguments[0]));
    } else if (action == "display-capture-choice-is-open"sv) {
        auto response = test_connection->send_sync_but_allow_failure<Messages::WebContentTestClient::DidRequestDisplayCaptureChoiceIsOpenForTesting>(m_id);
        return answer_for_testing(response && response->is_open());
    }
    return {};
}

void PageClient::page_did_request_extension_change_for_testing(String const& action, String const& argument, GC::Ref<GC::Function<void(String)>> on_answer)
{
    auto callback = m_requests.track([on_answer = GC::Root { on_answer }](IPC::ReplyOr<String> reply) {
        on_answer->function()(reply.is_error() ? "The page is gone"_string : reply.release_value());
    });
    if (action == "open-popup"sv)
        client().async_did_request_open_extension_popup_for_testing(m_id, argument, move(callback));
    else if (action == "popup-state-change"sv)
        client().async_did_request_extension_popup_state_change_for_testing(m_id, argument, move(callback));
    else
        client().async_did_request_extension_change_for_testing(m_id, action, argument, move(callback));
}

Optional<Web::Permissions::PermissionSnapshot> PageClient::page_did_request_permission_snapshot(Web::HTML::EnvironmentId const& requesting_environment_id)
{
    auto response = client().send_sync_but_allow_failure<Messages::WebContentClient::DidRequestPermissionSnapshot>(m_id, requesting_environment_id);
    if (!response)
        return {};
    return response->take_snapshot();
}

Optional<Web::Permissions::PermissionSnapshot> PageClient::page_did_set_permission_for_testing(Web::HTML::CrossProcessId document_id, String const& name, String const& state)
{
    auto* test_connection = client().test_connection();
    if (!test_connection)
        return {};
    auto response = test_connection->send_sync_but_allow_failure<Messages::WebContentTestClient::SetPermissionForTesting>(m_id, document_id, name, state);
    if (!response)
        return {};
    return response->take_snapshot();
}

Optional<Web::Permissions::PermissionSnapshot> PageClient::page_did_advance_permission_clock_for_testing(u64 milliseconds)
{
    auto* test_connection = client().test_connection();
    if (!test_connection)
        return {};
    auto response = test_connection->send_sync_but_allow_failure<Messages::WebContentTestClient::AdvancePermissionClockForTesting>(m_id, milliseconds);
    if (!response)
        return {};
    return response->take_snapshot();
}

void PageClient::page_did_cancel_geolocation_position_request()
{
    m_geolocation_request.cancel_all();
}

void PageClient::page_did_start_geolocation_position_watch(u64 request_id, Web::HTML::CrossProcessId requesting_document_id)
{
    client().async_did_start_geolocation_position_watch(m_id, request_id, requesting_document_id);
}

void PageClient::page_did_stop_geolocation_position_watch(u64 request_id)
{
    client().async_did_stop_geolocation_position_watch(m_id, request_id);
}

void PageClient::page_did_request_alert(Web::HTML::CrossProcessId document_id, Utf16String const& message, GC::Ref<GC::Function<void()>> callback)
{
    client().async_did_request_alert(m_id, document_id, message, m_requests.track([callback = GC::Root { callback }](IPC::ReplyOr<void>) {
        callback->function()();
    }));

    if (m_webdriver)
        m_webdriver->page_did_open_dialog({});
}

void PageClient::page_did_request_before_unload(Web::HTML::CrossProcessId check_id, String const& source, GC::Ref<GC::Function<void(bool)>> callback)
{
    client().async_did_request_before_unload(m_id, check_id, source, m_requests.track([callback = GC::Root { callback }](IPC::ReplyOr<bool> reply) {
        callback->function()(reply.value_or(true));
    }));

    if (m_webdriver)
        m_webdriver->page_did_open_dialog({});
}

void PageClient::page_did_request_confirm(Web::HTML::CrossProcessId document_id, Utf16String const& message, GC::Ref<GC::Function<void(bool)>> callback)
{
    client().async_did_request_confirm(m_id, document_id, message, m_requests.track([callback = GC::Root { callback }](IPC::ReplyOr<bool> reply) {
        callback->function()(reply.value_or(false));
    }));

    if (m_webdriver)
        m_webdriver->page_did_open_dialog({});
}

void PageClient::page_did_request_prompt(Web::HTML::CrossProcessId document_id, Utf16String const& message, Utf16String const& default_, GC::Ref<GC::Function<void(Optional<Utf16String>)>> callback)
{
    client().async_did_request_prompt(m_id, document_id, message, default_, m_requests.track([callback = GC::Root { callback }](IPC::ReplyOr<Optional<Utf16String>> reply) {
        callback->function()(reply.value_or({}));
    }));

    if (m_webdriver)
        m_webdriver->page_did_open_dialog({});
}

void PageClient::page_did_request_set_prompt_text(Utf16String const& text)
{
    client().async_did_request_set_prompt_text(m_id, text);
}

void PageClient::color_picker_update(u64 request_id, Optional<Color> picked_color, Web::HTML::ColorPickerUpdateState state)
{
    page().color_picker_update(request_id, picked_color, state);
}

void PageClient::toggle_media_play_state()
{
    page().toggle_media_play_state();
}

void PageClient::toggle_media_mute_state()
{
    page().toggle_media_mute_state();
}

void PageClient::toggle_media_loop_state()
{
    page().toggle_media_loop_state();
}

void PageClient::toggle_media_controls_state()
{
    page().toggle_media_controls_state();
}

void PageClient::page_did_request_accept_dialog()
{
    client().async_did_request_accept_dialog(m_id);
}

void PageClient::page_did_request_dismiss_dialog()
{
    client().async_did_request_dismiss_dialog(m_id);
}

void PageClient::page_did_change_favicon(Web::HTML::CrossProcessId document_id, Optional<URL::URL> const& icon_url, Optional<Gfx::Bitmap const&> favicon, Web::HTML::FaviconChangeCause cause)
{
    client().async_did_change_favicon(m_id, document_id, icon_url, favicon.map([](auto const& bitmap) { return bitmap.to_shareable_bitmap(); }), cause);
}

Optional<Core::SharedVersion> PageClient::page_did_request_document_cookie_version(Core::SharedVersionIndex document_index)
{
    return Core::get_shared_version(m_document_cookie_version_buffer, document_index);
}

void PageClient::page_did_receive_document_cookie_version_buffer(Core::AnonymousBuffer document_cookie_version_buffer)
{
    m_document_cookie_version_buffer = move(document_cookie_version_buffer);
}

void PageClient::page_did_request_document_cookie_version_index(Web::HTML::EnvironmentSettingsObject const& environment, Web::UniqueNodeID document_id, String const& domain)
{
    // FIXME: Support transferring DistinctNumeric over IPC.
    client().async_did_request_document_cookie_version_index(m_id, environment.id(), document_id.value(), domain);
}

void PageClient::page_did_receive_document_cookie_version_index(Web::UniqueNodeID document_id, Core::SharedVersionIndex document_index)
{
    if (auto* document = as_if<Web::DOM::Document>(Web::DOM::Node::from_unique_id(document_id)))
        document->set_cookie_version_index(document_index);
}

Vector<HTTP::Cookie::Cookie> PageClient::page_did_request_all_cookies_webdriver(URL::URL const& url, Optional<HTTP::Cookie::PartitionContext> const& partition_context)
{
    return client().did_request_all_cookies_webdriver(url, partition_context);
}

Vector<HTTP::Cookie::Cookie> PageClient::page_did_request_all_cookies_cookiestore(Web::HTML::EnvironmentId const& environment_id, URL::URL const& url)
{
    return client().did_request_all_cookies_cookiestore(m_id, environment_id, url);
}

Optional<HTTP::Cookie::Cookie> PageClient::page_did_request_named_cookie(URL::URL const& url, String const& name)
{
    return client().did_request_named_cookie(url, name);
}

HTTP::Cookie::VersionedCookie PageClient::page_did_request_cookie(Optional<Web::HTML::EnvironmentId> const& environment_id, URL::URL const& url, HTTP::Cookie::Source source)
{
    auto response = client().send_sync_but_allow_failure<Messages::WebContentClient::DidRequestCookie>(m_id, environment_id, url, source);
    if (!response) {
        dbgln("WebContent client disconnected during DidRequestCookie. Exiting peacefully.");
        Core::Process::terminate_immediately(0);
    }
    return response->take_cookie();
}

void PageClient::page_did_set_cookie(Optional<Web::HTML::EnvironmentId> const& environment_id, URL::URL const& url, HTTP::Cookie::ParsedCookie const& cookie, HTTP::Cookie::Source source)
{
    auto response = client().send_sync_but_allow_failure<Messages::WebContentClient::DidSetCookie>(m_id, environment_id, url, cookie, source);
    if (!response) {
        dbgln("WebContent client disconnected during DidSetCookie. Exiting peacefully.");
        Core::Process::terminate_immediately(0);
    }
}

void PageClient::page_did_update_cookie(HTTP::Cookie::Cookie const& cookie)
{
    client().async_did_update_cookie(cookie);

    // Since the above (test-only) IPC is async, we reset the document cookie version now to avoid a stale cache.
    for (auto const& navigable : page().hosted_navigables()) {
        if (auto document = navigable->active_document())
            document->reset_cookie_version();
    }
}

void PageClient::page_did_delete_all_cookies(URL::URL const& url, GC::Ref<GC::Function<void(bool)>> callback)
{
    client().async_did_request_delete_all_cookies(m_id, url, m_requests.track([callback = GC::Root { callback }](IPC::ReplyOr<void> reply) {
        callback->function()(!reply.is_error());
    }));

    for (auto const& navigable : page().hosted_navigables()) {
        if (auto document = navigable->active_document())
            document->reset_cookie_version();
    }
}

void PageClient::page_did_lose_request_server_connection(Optional<Utf16String> const& top_level_site)
{
    auto response = client().send_sync_but_allow_failure<Messages::WebContentClient::DidLoseRequestServerConnection>(top_level_site);
    if (!response)
        return;

    auto end = response->take_end();
    if (end.has_value() && client().on_request_server_connection)
        client().on_request_server_connection(*end, response->client_id(), top_level_site);
}

void PageClient::page_did_store_hsts_policy_for_testing(String const& domain, HTTP::HSTS::ParsedHSTSPolicy const& policy)
{
    if (auto* test_connection = client().test_connection())
        test_connection->did_store_hsts_policy_for_testing(domain, policy);
}

void PageClient::page_did_request_clear_storage_for_testing(Web::StorageAPI::StorageEndpointType storage_endpoint, Web::HTML::EnvironmentSettingsObject const& environment)
{
    // Synchronous, so the browser has relayed the change before the page reads again; the mirror applies it once this
    // task yields, like any other change made elsewhere.
    if (auto* test_connection = client().test_connection())
        test_connection->did_request_clear_storage_for_testing(m_id, storage_endpoint, environment.id());
}

ByteString PageClient::page_did_request_media_device_salt(Web::HTML::EnvironmentId const& environment_id)
{
    auto response = client().send_sync_but_allow_failure<Messages::WebContentClient::DidRequestMediaDeviceSalt>(m_id, environment_id);
    return response ? response->salt() : ByteString {};
}

u64 PageClient::page_did_request_storage_usage(Web::HTML::EnvironmentId const& environment_id)
{
    auto response = client().send_sync_but_allow_failure<Messages::WebContentClient::DidRequestStorageUsage>(m_id, environment_id);
    if (!response) {
        dbgln("WebContent client disconnected during DidRequestStorageUsage. Exiting peacefully.");
        Core::Process::terminate_immediately(0);
    }
    return response->usage();
}

void PageClient::page_did_update_indexed_database(String const& url, Web::IndexedDB::TransactionChanges const& changes)
{
    if (!has_devtools_client())
        return;

    auto update = DevTools::IndexedDB::serialize_update(url, changes);
    if (update.is_empty())
        return;

    client().async_did_update_indexed_database(m_id, update.serialized());
}

void PageClient::page_did_post_broadcast_channel_message(Web::HTML::PostedBroadcastChannelMessage const& message)
{
    client().async_did_post_broadcast_channel_message(m_id, message);
}

void PageClient::page_did_schedule_service_worker_job(Web::ServiceWorker::ServiceWorkerJobRequest const& request, Function<void(IPC::ReplyOr<Web::ServiceWorker::ServiceWorkerJobResult>)> on_reply)
{
    client().async_did_schedule_service_worker_job(m_id, request, move(on_reply));
}

void PageClient::page_did_request_service_worker_registration(Web::HTML::EnvironmentId const& environment_id, URL::URL const& client_url, Function<void(IPC::ReplyOr<Vector<Web::ServiceWorker::ServiceWorkerRegistrationSnapshot>>)> on_reply)
{
    client().async_did_request_service_worker_registration(m_id, environment_id, client_url, move(on_reply));
}

void PageClient::page_did_request_service_worker_registrations(Web::HTML::EnvironmentId const& environment_id, Function<void(IPC::ReplyOr<Vector<Web::ServiceWorker::ServiceWorkerRegistrationSnapshot>>)> on_reply)
{
    client().async_did_request_service_worker_registrations(m_id, environment_id, move(on_reply));
}

void PageClient::page_did_set_execution_ready_flag(Web::HTML::EnvironmentId const& environment_id)
{
    client().async_did_set_execution_ready_flag(m_id, environment_id);
}

void PageClient::page_did_dispatch_dom_content_loaded_for_service_worker_jobs(Web::HTML::EnvironmentId const& environment_id)
{
    client().async_did_dispatch_dom_content_loaded_for_service_worker_jobs(m_id, environment_id);
}

void PageClient::page_did_request_service_worker_ready(Web::HTML::EnvironmentId const& environment_id, URL::URL const& creation_url, Function<void(IPC::ReplyOr<Web::ServiceWorker::ServiceWorkerRegistrationSnapshot>)> on_reply)
{
    client().async_did_request_service_worker_ready(m_id, environment_id, creation_url, move(on_reply));
}

void PageClient::page_did_release_cache_objects(Web::HTML::EnvironmentId const& environment_id, Vector<u64> const& cache_ids)
{
    client().async_did_release_cache_objects(m_id, environment_id, cache_ids);
}

Web::HubWillReply PageClient::page_did_request_cache_storage_operation(Web::HTML::EnvironmentId const& environment_id, Web::ServiceWorker::CacheStorageRequest const& request, Function<void(IPC::ReplyOr<Web::ServiceWorker::CacheStorageResult>)> on_reply)
{
    client().async_did_request_cache_storage_operation(m_id, environment_id, request, move(on_reply));
    return Web::HubWillReply::Yes;
}

void PageClient::page_did_request_navigation_preload(Web::HTML::EnvironmentId const& environment_id, Web::ServiceWorker::ServiceWorkerRegistrationId registration_id, Web::ServiceWorker::ServiceWorkerNavigationPreloadOperation operation, ByteString header_value, Function<void(IPC::ReplyOr<Optional<Web::ServiceWorker::ServiceWorkerNavigationPreloadState>>)> on_reply)
{
    client().async_did_request_navigation_preload(m_id, environment_id, registration_id, operation, header_value, move(on_reply));
}

void PageClient::page_did_request_service_worker_fetch_channel(Web::HTML::EnvironmentId const& client_id, Web::ServiceWorker::ServiceWorkerId service_worker_id, Function<void(bool, Optional<IPC::ChannelEnd<ServiceWorkerFetchClientEndpoint>>)> on_channel)
{
    client().async_did_request_service_worker_fetch_channel(m_id, client_id, service_worker_id, [on_channel = move(on_channel)](auto reply) {
        if (reply.is_error())
            return on_channel(false, {});
        on_channel(reply.value().should_skip_fetch_events(), reply.value().take_handle());
    });
}

void PageClient::page_did_fetch_subresource_with_service_worker(Web::HTML::EnvironmentId const& client_id, Web::ServiceWorker::ServiceWorkerId service_worker_id)
{
    client().async_did_fetch_subresource_with_service_worker(m_id, client_id, service_worker_id);
}

void PageClient::page_did_post_message_to_service_worker(Web::ServiceWorker::ServiceWorkerClientSnapshot source, Web::ServiceWorker::ServiceWorkerId service_worker_id, Web::HTML::SerializedTransferRecord message)
{
    client().async_did_post_message_to_service_worker(m_id, source, service_worker_id, move(message));
}

PageClient::NewWebViewResult PageClient::page_did_request_new_web_view(Web::HTML::ActivateTab activate_tab, Web::HTML::WebViewHints hints, Web::HTML::CrossProcessId current_navigable_id, Utf16String const& name, Web::HTML::TokenizedFeature::NoOpener no_opener, Optional<URL::URL> current_document_base_url)
{
    // FIXME: Create an abstraction to let this WebContent process know about a new process we create?
    // FIXME: For now, just create a new page in the same process anyway
    // FIXME: Proper agent-cluster separation must also cover same-process
    // COOP/noopener popups before they receive distinct main-world cells.
    auto response = client().send_sync_but_allow_failure<Messages::WebContentClient::DidRequestNewWebView>(m_id, activate_tab, hints, current_navigable_id, name, no_opener == Web::HTML::TokenizedFeature::NoOpener::Yes, move(current_document_base_url));
    if (!response) {
        dbgln("WebContent client disconnected during DidRequestNewWebView. Exiting peacefully.");
        Core::Process::terminate_immediately(0);
    }

    if (!response->new_page_id().has_value())
        return {};
    VERIFY(response->root_navigable_id().has_value());
    VERIFY(response->initial_history_entry().has_value());
    VERIFY(response->initial_environment_id().has_value());
    VERIFY(response->initial_document_id().has_value());

    auto& new_client = m_owner.create_page(*response->new_page_id(), *response->root_navigable_id());
    new_client.page().set_system_visibility_state(response->system_visibility_state());
    return { &new_client.page(), response->take_handle(), response->take_initial_history_entry(), response->take_initial_environment_id(), response->initial_document_id(), response->browsing_context_group_id(), response->window_type() };
}

void PageClient::page_did_close()
{
    // NB: The pointer lock state of a closed page would keep its pointer-lock target alive for as long as the process.
    Web::PointerLock::release_pointer_lock(page());

    if (page().has_local_traversable() && page().local_traversable()->has_compositor_context())
        page().local_traversable()->compositor_context().stop_presenting_to_client();

    // FIXME: Rename this IPC call
    client().async_did_close_browsing_context(m_id);
    m_requests.cancel_all();
    m_geolocation_request.cancel_all();
    m_picker_request.cancel_all();
    m_select_dropdown_request.cancel_all();

    page().drop_retired_page_compositor_context();

    // The heap sweeps a closed page in slices, so its timers can still fire once the cells they would use are gone.
    m_is_closed = true;

    // A closed page has no DevTools client.
    if (exchange(m_has_devtools_client, false)) {
        m_network_activity_observers->page_did_lose_devtools_client();
        --s_pages_with_devtools_client;
        update_keeps_long_stack_traces();
    }

    // NOTE: This only removes the strong reference the PageHost has for this PageClient.
    //       It will be GC'd 'later'.
    m_owner.remove_page({}, m_id);
}

void PageClient::page_did_change_needs_beforeunload_check(bool needs_beforeunload_check)
{
    client().async_did_change_needs_beforeunload_check(m_id, needs_beforeunload_check);
}

void PageClient::page_did_change_had_user_edits(bool had_user_edits)
{
    client().async_did_change_had_user_edits(m_id, had_user_edits);
}

void PageClient::page_did_consume_user_activation(Web::HTML::UserActivationConsumption consumption)
{
    client().async_did_consume_user_activation(m_id, consumption);
}

void PageClient::page_did_notify_about_user_activation(Web::HTML::CrossProcessId document_id)
{
    client().async_did_notify_about_user_activation(m_id, document_id);
}

void PageClient::send_current_needs_beforeunload_check()
{
    client().async_did_change_needs_beforeunload_check(m_id, page().needs_beforeunload_check());
}

void PageClient::page_did_update_session_history_entry_navigation_api_state(Web::HTML::CrossProcessId navigable_id, Web::HTML::SessionHistoryEntryIdentity const& entry_identity, Web::HTML::StorageSerializationRecord const& navigation_api_state)
{
    client().async_did_update_session_history_entry_navigation_api_state(m_id, navigable_id, entry_identity, navigation_api_state);
}

void PageClient::page_did_update_session_history_entry_scroll_restoration_mode(Web::HTML::CrossProcessId navigable_id, Web::HTML::SessionHistoryEntryIdentity const& entry_identity, Web::HTML::ScrollRestorationMode scroll_restoration_mode)
{
    client().async_did_update_session_history_entry_scroll_restoration_mode(m_id, navigable_id, entry_identity, scroll_restoration_mode);
}

void PageClient::page_did_set_navigable_target_name(Web::HTML::CrossProcessId navigable_id, Web::HTML::CrossProcessId document_id, Utf16String const& navigable_target_name)
{
    client().async_did_set_navigable_target_name(m_id, navigable_id, document_id, navigable_target_name);
}

void PageClient::page_did_change_focused_navigable(Web::HTML::CrossProcessId navigable_id)
{
    client().async_did_change_focused_navigable(m_id, navigable_id);
}

void PageClient::page_did_request_key_event_for_testing(Web::KeyEvent event)
{
    client().async_did_request_key_event_for_testing(m_id, move(event));
}

void PageClient::page_did_request_webdriver_mouse_event(Web::HTML::CrossProcessId local_root_id, Web::MouseEvent event, GC::Ref<GC::Function<void()>> on_handled)
{
    client().async_did_request_webdriver_mouse_event(m_id, local_root_id, move(event), m_requests.track([on_handled = GC::Root { on_handled }](IPC::ReplyOr<void>) {
        on_handled->function()();
    }));
}

void PageClient::page_did_request_pinch_event_for_testing(Web::HTML::CrossProcessId local_root_id, Web::PinchEvent const& event)
{
    client().async_did_request_pinch_event_for_testing(m_id, local_root_id, event);
}

void PageClient::page_did_request_history_operation(Web::HTML::CrossProcessId operation_id, Web::HistoryOperationParameters parameters)
{
    client().async_request_history_operation(m_id, operation_id, move(parameters));
}

void PageClient::page_did_revoke_history_operation(Web::HTML::CrossProcessId operation_id)
{
    client().async_revoke_history_operation(m_id, operation_id);
}

void PageClient::page_did_request_child_navigable_unload(Web::HTML::CrossProcessId navigable_id)
{
    client().async_request_child_navigable_unload(m_id, navigable_id);
}

void PageClient::page_did_request_remote_document_abort(Web::HTML::CrossProcessId navigable_id)
{
    client().async_request_navigable_document_abort(m_id, navigable_id);
}

void PageClient::page_did_request_remote_document_unfullscreen(Web::HTML::CrossProcessId navigable_id)
{
    client().async_request_navigable_document_unfullscreen(m_id, navigable_id);
}

void PageClient::page_did_request_container_fullscreen(Web::HTML::CrossProcessId navigable_id, Web::HTML::CrossProcessId requesting_navigable_id, Web::Fullscreen::RequestType request_type)
{
    client().async_request_navigable_container_fullscreen(m_id, navigable_id, requesting_navigable_id, request_type);
}

void PageClient::page_did_request_container_unfullscreen(Web::HTML::CrossProcessId navigable_id)
{
    client().async_request_navigable_container_unfullscreen(m_id, navigable_id);
}

void PageClient::page_did_complete_container_unfullscreen(Web::HTML::CrossProcessId requesting_navigable_id)
{
    client().async_navigable_container_unfullscreen_complete(m_id, requesting_navigable_id);
}

void PageClient::page_did_request_fully_exit_fullscreen()
{
    client().async_request_fully_exit_fullscreen(m_id);
}

void PageClient::page_did_request_traversable_close(bool prompt_to_unload)
{
    client().async_request_traversable_close(m_id, prompt_to_unload);
}

bool PageClient::page_did_request_has_populated_document_for_testing(Web::HTML::CrossProcessId navigable_id)
{
    if (auto* test_connection = client().test_connection())
        return test_connection->did_request_has_populated_document_for_testing(m_id, navigable_id);
    return false;
}

Optional<Web::MediaSession::MediaSessionState> PageClient::page_did_request_now_playing_state_for_testing()
{
    if (auto* test_connection = client().test_connection())
        return test_connection->did_request_now_playing_state_for_testing(m_id);
    return {};
}

void PageClient::page_did_trigger_now_playing_action_for_testing(Web::Bindings::MediaSessionAction action, Optional<double> seek_offset, Optional<double> seek_time, Optional<bool> fast_seek)
{
    if (auto* test_connection = client().test_connection())
        test_connection->async_trigger_now_playing_action_for_testing(m_id, action, seek_offset, seek_time, fast_seek);
}

Vector<bool> PageClient::page_did_request_tab_audibility_transitions_for_testing()
{
    if (auto* test_connection = client().test_connection())
        return test_connection->did_request_tab_audibility_transitions_for_testing(m_id);
    return {};
}

void PageClient::page_did_spoof_document_origin_for_testing(Web::HTML::EnvironmentSettingsObject const& environment, URL::Origin const& origin)
{
    if (auto* test_connection = client().test_connection())
        test_connection->did_spoof_document_origin_for_testing(m_id, environment.id(), origin);
}

void PageClient::send_bad_ipc_message_for_testing(StringView kind, URL::URL const& active_document_url)
{
    if (kind == "cookie-request-unknown-page-id"sv)
        (void)client().send_sync_but_allow_failure<Messages::WebContentClient::DidRequestCookie>(0, OptionalNone {}, active_document_url, HTTP::Cookie::Source::NonHttp);
}

void PageClient::run_webdriver_user_prompt_handling(IPC::Reply<Web::WebDriver::Response> reply)
{
    Web::WebDriver::handle_any_user_prompts(page(),
        GC::create_function(heap(), GC::captures(move(reply)), [](auto& reply, Optional<Web::WebDriver::Error> error) {
            if (error.has_value())
                reply(error.release_value());
            else
                reply(JsonValue {});
        }));
}

void PageClient::request_file(Web::FileRequest file_request)
{
    client().async_did_request_file(m_id, file_request.path(), m_requests.track([finish = move(file_request.on_file_request_finish)](IPC::ReplyOr<Messages::WebContentClient::DidRequestFileResponse> reply) {
        if (reply.is_error()) {
            if (reply.error() != IPC::ReplyError::Cancelled)
                finish(Error::from_errno(EIO));
            return;
        }
        auto& result = reply.value();
        if (result.error() || !result.file().has_value())
            finish(Error::from_errno(result.error() ? result.error() : EIO));
        else
            finish(result.file()->take_handle());
    }));
}

void PageClient::request_extension_resource(URL::URL const& url, StringView method, Optional<Web::HTML::CrossProcessId> client_document_id, bool has_origin_of_url_unlike_client, Optional<URL::URL> const& document_url, Optional<URL::URL> const& url_that_redirected, StringView web_request_type, ExtensionResourceCallback on_complete)
{
    client().async_did_request_extension_resource(m_id, url, method, client_document_id, has_origin_of_url_unlike_client, document_url, url_that_redirected, web_request_type, m_requests.track([on_complete = move(on_complete)](IPC::ReplyOr<Messages::WebContentClient::DidRequestExtensionResourceResponse> reply) {
        if (!reply.is_error())
            on_complete(reply.value().take_data(), reply.value().take_response_headers());
        else if (reply.error() != IPC::ReplyError::Cancelled)
            on_complete({}, {});
    }));
}

Optional<Web::PageClient::ExtensionFrameInfo> PageClient::page_did_request_extension_frame_info(Web::HTML::CrossProcessId navigable_id)
{
    auto response = client().send_sync_but_allow_failure<Messages::WebContentClient::DidRequestExtensionFrameInfo>(m_id, navigable_id);
    if (!response || !response->frame_id().has_value())
        return {};
    return ExtensionFrameInfo { *response->frame_id(), response->document_id() };
}

void PageClient::page_did_send_extension_api_request(Web::HTML::CrossProcessId document_id, Optional<String> content_script_extension_uuid, String namespace_name, String function_name, String arguments_json, IPC::ReplyScope& scope, Function<void(Optional<String> error, Optional<String> result_json)> on_reply)
{
    client().async_did_send_extension_api_request(m_id, document_id, move(content_script_extension_uuid), move(namespace_name), move(function_name), move(arguments_json), scope.track([on_reply = move(on_reply)](IPC::ReplyOr<Messages::WebContentClient::DidSendExtensionApiRequestResponse> response) {
        if (response.is_error())
            on_reply("The API of these scripts stopped working"_string, {});
        else
            on_reply(response.value().take_error(), response.value().take_result_json());
    }));
}

void PageClient::page_did_control_extension_response_filter(Web::HTML::CrossProcessId document_id, u64 filter_id, u8 command, u64 argument, ReadonlyBytes data)
{
    client().async_did_control_extension_response_filter(m_id, document_id, filter_id, command, argument, data);
}

void PageClient::page_did_reply_to_extension_event(Web::HTML::CrossProcessId document_id, Optional<String> content_script_extension_uuid, u64 token, bool has_listeners, bool has_response, Optional<String> response_json, Optional<String> error)
{
    client().async_did_reply_to_extension_event(m_id, document_id, move(content_script_extension_uuid), token, has_listeners, has_response, move(response_json), move(error));
}

void PageClient::request_file_for_webdriver(u64 command_id, Web::FileRequest file_request)
{
    client().async_did_request_file_for_webdriver(m_id, command_id, file_request.path(), m_requests.track([finish = move(file_request.on_file_request_finish)](IPC::ReplyOr<Messages::WebContentClient::DidRequestFileForWebdriverResponse> reply) {
        if (reply.is_error()) {
            if (reply.error() != IPC::ReplyError::Cancelled)
                finish(Error::from_errno(EIO));
            return;
        }
        auto& result = reply.value();
        if (result.error() || !result.file().has_value())
            finish(Error::from_errno(result.error() ? result.error() : EIO));
        else
            finish(result.file()->take_handle());
    }));
}

Web::FileSystem::Response PageClient::page_did_request_file_system_operation(Web::HTML::EnvironmentSettingsObject const& environment, Web::FileSystem::Request const& request)
{
    auto response = client().send_sync_but_allow_failure<Messages::WebContentClient::DidRequestFileSystemOperation>(m_id, environment.id(), request);
    if (!response)
        return Web::FileSystem::Response::failure(Web::FileSystem::Error::Failed);
    return response->take_response();
}

Optional<Web::FileAPI::AddedBlobURLEntry> PageClient::page_did_add_blob_url_entry(Web::HTML::EnvironmentSettingsObject const& environment, Web::FileAPI::SerializedBlobURLEntry const& entry)
{
    auto response = client().send_sync_but_allow_failure<Messages::WebContentClient::DidAddBlobUrlEntry>(m_id, environment.id(), entry);
    if (!response) {
        dbgln("WebContent client disconnected during DidAddBlobUrlEntry");
        return {};
    }
    if (!response->url().has_value())
        return {};
    return Web::FileAPI::AddedBlobURLEntry { .url = response->take_url().release_value(), .token = response->token() };
}

void PageClient::page_did_remove_blob_url_entries(Web::HTML::EnvironmentSettingsObject const& environment, Vector<Utf16String> const& urls)
{
    if (!client().send_sync_but_allow_failure<Messages::WebContentClient::DidRemoveBlobUrlEntries>(m_id, environment.id(), urls))
        dbgln("WebContent client disconnected during DidRemoveBlobUrlEntries");
}

void PageClient::page_did_retain_blob_url_token(Web::HTML::CrossProcessId navigable_id, URL::BlobURLEntry::Token token)
{
    client().async_did_retain_blob_url_token(navigable_id, token);
}

Optional<Web::FileAPI::SerializedBlobURLEntry> PageClient::page_did_request_blob_url_entry(Utf16String const& url, Optional<URL::BlobURLEntry::Token> token)
{
    auto response = client().send_sync_but_allow_failure<Messages::WebContentClient::DidRequestBlobUrlEntry>(url, token);
    if (!response) {
        dbgln("WebContent client disconnected during DidRequestBlobUrlEntry");
        return {};
    }
    return response->take_entry();
}

Optional<URL::Origin> PageClient::page_did_request_blob_url_entry_origin(Utf16String const& url)
{
    auto response = client().send_sync_but_allow_failure<Messages::WebContentClient::DidRequestBlobUrlEntryOrigin>(url);
    if (!response) {
        dbgln("WebContent client disconnected during DidRequestBlobUrlEntryOrigin");
        return {};
    }
    return response->take_origin();
}

void PageClient::page_did_request_color_picker(u64 request_id, Color current_color)
{
    client().async_did_request_color_picker(m_id, request_id, current_color);
}

void PageClient::page_did_request_date_picker(Utf16String input_type, Utf16String value, Utf16String minimum, Utf16String maximum, GC::Ref<GC::Function<void(Optional<Utf16String>)>> callback)
{
    client().async_did_request_date_picker(m_id, move(input_type), move(value), move(minimum), move(maximum), m_picker_request.track([callback = GC::Root { callback }](IPC::ReplyOr<Optional<Utf16String>> reply) {
        callback->function()(reply.is_error() ? Optional<Utf16String> {} : reply.release_value());
    }));
}

void PageClient::page_did_request_file_picker(Web::HTML::FileFilter const& accepted_file_types, Web::HTML::AllowMultipleFiles allow_multiple_files, GC::Ref<GC::Function<void(Vector<Web::HTML::SelectedFile>)>> callback)
{
    client().async_did_request_file_picker(m_id, accepted_file_types, allow_multiple_files, m_picker_request.track([callback = GC::Root { callback }](IPC::ReplyOr<Vector<Web::HTML::SelectedFile>> reply) {
        callback->function()(reply.is_error() ? Vector<Web::HTML::SelectedFile> {} : reply.release_value());
    }));
}

void PageClient::page_did_withdraw_picker()
{
    client().async_did_withdraw_color_picker(m_id);
    m_picker_request.cancel_all();
}

void PageClient::page_did_show_validation_message(Web::HTML::CrossProcessId local_root_id, Web::CSSPixelPoint position, Utf16String message)
{
    client().async_did_show_validation_message(m_id, local_root_id, page().css_to_device_point(position).to_type<int>(), move(message));
}

void PageClient::page_did_close_select_dropdown()
{
    m_select_dropdown_request.cancel_all();
}

void PageClient::page_did_request_select_dropdown(Web::HTML::CrossProcessId local_root_id, Web::DevicePixelRect select_rect, Web::CSSPixels item_font_size, Vector<Web::HTML::SelectItem> items, GC::Ptr<GC::Function<void(Optional<u32>)>> callback)
{
    auto font_size = static_cast<float>(item_font_size * device_pixels_per_css_pixel());
    if (!callback) {
        client().async_did_update_select_dropdown(m_id, local_root_id, select_rect.to_type<int>(), font_size, items);
        return;
    }
    m_select_dropdown_request.cancel_all();
    client().async_did_request_select_dropdown(m_id, local_root_id, select_rect.to_type<int>(), font_size, items, m_select_dropdown_request.track([callback = GC::Root { callback }](IPC::ReplyOr<Optional<u32>> reply) {
        callback->function()(reply.value_or({}));
    }));
}

void PageClient::page_did_change_theme_color(Gfx::Color color)
{
    client().async_did_change_theme_color(m_id, color);
}

void PageClient::page_did_change_background_color(Gfx::Color color)
{
    client().async_did_change_background_color(m_id, color);
}

void PageClient::page_did_insert_clipboard_item(Web::Clipboard::SystemClipboardItem const& item, StringView presentation_style, Optional<Web::HTML::CrossProcessId> writing_document_id)
{
    client().async_did_insert_clipboard_item(m_id, item, presentation_style, writing_document_id);
}

void PageClient::page_did_request_clipboard_entries_for_paste(ClipboardRequest callback)
{
    client().async_did_request_clipboard_entries_for_paste(m_id, m_requests.track([callback = GC::Root { callback }](IPC::ReplyOr<Optional<Vector<Web::Clipboard::SystemClipboardItem>>> reply) {
        callback->function()(reply.is_error() ? Optional<Vector<Web::Clipboard::SystemClipboardItem>> {} : reply.release_value());
    }));
}

void PageClient::page_did_request_clipboard_entries(Web::HTML::CrossProcessId reading_document_id, ClipboardRequest callback)
{
    client().async_did_request_clipboard_entries(m_id, reading_document_id, m_requests.track([callback = GC::Root { callback }](IPC::ReplyOr<Optional<Vector<Web::Clipboard::SystemClipboardItem>>> reply) {
        callback->function()(reply.is_error() ? Optional<Vector<Web::Clipboard::SystemClipboardItem>> {} : reply.release_value());
    }));
}

void PageClient::page_did_set_site_compatibility_data_for_testing(JsonValue const& data)
{
    client().async_did_set_site_compatibility_data_for_testing(m_id, data);
}

void PageClient::page_did_request_spell_check(Utf16String const& text, Web::Page::SpellCheckRequest callback)
{
    client().async_did_request_spell_check(m_id, text, m_requests.track([callback = GC::Root { callback }](IPC::ReplyOr<Vector<Web::SpellingError>> reply) {
        callback->function()(reply.is_error() ? Vector<Web::SpellingError> {} : reply.release_value());
    }));
}

void PageClient::page_did_request_translation(Web::TranslationUnit const& unit, Web::Page::TranslationCallback callback)
{
    client().async_did_request_translation(m_id, unit, m_requests.track([callback = GC::Root { callback }](IPC::ReplyOr<Optional<Vector<Web::TranslationRun>>> reply) {
        callback->function()(reply.is_error() ? Optional<Vector<Web::TranslationRun>> {} : reply.release_value());
    }));
}

void PageClient::page_did_request_page_translation_for_testing(String const& target_language)
{
    client().async_did_request_page_translation_for_testing(m_id, target_language);
}

void PageClient::page_did_request_writing_suggestion(Utf16String const& text, u32 caret_offset, Web::Page::WritingSuggestionRequest callback)
{
    client().async_did_request_writing_suggestion(m_id, text, caret_offset, m_requests.track([callback = GC::Root { callback }](IPC::ReplyOr<Optional<Web::WritingSuggestion>> reply) {
        callback->function()(reply.is_error() ? Optional<Web::WritingSuggestion> {} : reply.release_value());
    }));
}

void PageClient::page_did_request_text_replacement(Utf16String const& text, Web::Page::TextReplacementRequest callback)
{
    client().async_did_request_text_replacement(m_id, text, m_requests.track([callback = GC::Root { callback }](IPC::ReplyOr<Optional<Web::TextReplacement>> reply) {
        callback->function()(reply.is_error() ? Optional<Web::TextReplacement> {} : reply.release_value());
    }));
}

void PageClient::page_did_request_primary_paste()
{
    client().async_did_request_primary_paste(m_id);
}

void PageClient::page_did_complete_paste_action()
{
    client().update_input_method_state(m_id);
}

void PageClient::page_did_change_input_method_context()
{
    // NB: This runs during focus changes and DOM mutation, where computing the caret rect could force a layout. Push the
    //     state from a coalesced deferred task instead.
    if (m_has_pending_input_method_state_update)
        return;
    m_has_pending_input_method_state_update = true;
    Web::Platform::EventLoopPlugin::the().deferred_invoke(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *this }), [](auto& page_client) {
        page_client->m_has_pending_input_method_state_update = false;
        page_client->client().update_input_method_state(page_client->m_id);
    }));
}

void PageClient::page_did_update_primary_selection(Utf16String const& text)
{
    client().async_did_update_primary_selection(m_id, text.to_utf8());
}

// The UI process derives the group from the page's ID too, and has the AudioServer play it while the page hosts
// documents.
static Audio::PlaybackGroupId audio_playback_group(Web::PageId page_id)
{
    return Audio::PlaybackGroupId { page_id.value() };
}

Audio::PlaybackGroupId PageClient::audio_context_playback_group()
{
    return audio_playback_group(m_id);
}

MediaClient::OwnedRemotePlaybackManager PageClient::create_media_playback_manager(MediaClient::PlaybackMode mode)
{
    return MediaClient::OwnedRemotePlaybackManager::create(audio_playback_group(m_id), mode);
}

void PageClient::rebind_media_playback_manager(MediaClient::RemotePlaybackManager const& playback_manager)
{
    playback_manager.set_audio_group(audio_playback_group(m_id));
}

// The UI process takes the label of a camera stream for the ID of the page it captures for.
NonnullRefPtr<Camera::CaptureStream::CreatePromise> PageClient::create_camera_capture_stream(StringView device_id, Camera::StreamRequest request)
{
    return Camera::CaptureStream::create(device_id, m_id.value(), request);
}

NonnullRefPtr<Audio::RecordStream::CreatePromise> PageClient::create_audio_record_stream(StringView device_id, Audio::RecordStream::RecordCallback callback)
{
    return Audio::RecordStream::create(device_id, audio_playback_group(m_id), move(callback));
}

void PageClient::page_did_change_media_session_state(Optional<Web::MediaSession::MediaSessionState> const& state)
{
    client().async_did_change_media_session_state(m_id, state);
}

void PageClient::page_did_change_screen_wake_lock_state(Web::ScreenWakeLockState wake_lock_state)
{
    client().async_did_change_screen_wake_lock_state(m_id, wake_lock_state);
}

void PageClient::page_did_start_using_gamepads()
{
    if (m_did_start_using_gamepads)
        return;
    m_did_start_using_gamepads = true;
    client().async_did_start_using_gamepads(m_id);
}

void PageClient::page_did_play_gamepad_effect(Web::Gamepad::GamepadHandle handle, Web::Gamepad::GamepadEffect const& effect)
{
    client().async_gamepad_play_effect(handle, effect);
}

void PageClient::page_did_request_stop_gamepad_effects(Web::Gamepad::GamepadHandle handle)
{
    client().async_gamepad_stop_effects(handle);
}

Optional<Web::Gamepad::VirtualGamepad> PageClient::create_virtual_gamepad()
{
    auto* test_connection = client().test_connection();
    if (!test_connection)
        return {};

    auto response = test_connection->send_sync_but_allow_failure<Messages::WebContentTestClient::CreateVirtualGamepad>();
    if (!response)
        return {};
    return response->take_virtual_gamepad();
}

void PageClient::set_virtual_gamepad_button(Web::Gamepad::GamepadHandle handle, i32 button, bool down)
{
    if (auto* test_connection = client().test_connection())
        test_connection->async_set_virtual_gamepad_button(handle, button, down);
}

void PageClient::set_virtual_gamepad_axis(Web::Gamepad::GamepadHandle handle, i32 axis, i16 value)
{
    if (auto* test_connection = client().test_connection())
        test_connection->async_set_virtual_gamepad_axis(handle, axis, value);
}

void PageClient::disconnect_virtual_gamepad(Web::Gamepad::GamepadHandle handle)
{
    if (!client().is_open())
        return;
    if (auto* test_connection = client().test_connection(); test_connection && test_connection->is_open())
        test_connection->async_disconnect_virtual_gamepad(handle);
}

Web::Gamepad::ReceivedRumbleEffects PageClient::virtual_gamepad_received_rumble_effects(Web::Gamepad::GamepadHandle handle)
{
    auto* test_connection = client().test_connection();
    if (!test_connection)
        return {};

    auto response = test_connection->send_sync_but_allow_failure<Messages::WebContentTestClient::GetVirtualGamepadReceivedRumbleEffects>(handle);
    if (!response)
        return {};
    return { response->take_dual_rumble_effects(), response->take_trigger_rumble_effects() };
}

void PageClient::pump_gamepad_events()
{
    client().pump_and_dispatch_gamepad_events();
}

Web::PageClient::StartedWorkerAgent PageClient::start_worker_agent(Web::HTML::WorkerAgentStartRequest&& request)
{
    auto agent_type = request.agent_type;
    auto response = client().send_sync_but_allow_failure<Messages::WebContentClient::StartWorkerAgent>(m_id, move(request));
    if (!response) {
        dbgln("WebContent client disconnected during StartWorkerAgent. Exiting peacefully.");
        Core::Process::terminate_immediately(0);
    }

    // NB: The UI process notices a transport that nobody takes up, and tells the owners that their worker is gone.
    if (auto worker_end = response->take_worker_end(); worker_end.has_value()) {
        if (auto result = WebWorker::start_worker_thread(worker_end.release_value(), agent_type); result.is_error())
            dbgln("Unable to start a thread for a worker: {}", result.error());
    }

    return { response->agent_id(), response->is_hosted_in_caller_process() };
}

RefPtr<Web::HTML::DedicatedWorkerThreadLink> PageClient::start_dedicated_worker(Web::HTML::WorkerAgentStartRequest&& request, Optional<Web::CompositorContextId> display_tick_context_id)
{
    auto started_thread = WebWorker::start_dedicated_worker_thread(request.owner_token, display_tick_context_id);
    if (started_thread.is_error()) {
        dbgln("Unable to start a dedicated worker: {}", started_thread.error());
        return {};
    }
    client().async_register_dedicated_worker(m_id, move(request), move(started_thread.value().browser_end));
    return move(started_thread.value().link);
}

void PageClient::close_worker_agent(Web::HTML::WorkerAgentId agent_id, Web::HTML::WorkerAgentOwnerToken owner_token)
{
    client().async_close_worker_agent(m_id, agent_id, owner_token);
}

void PageClient::page_did_mutate_dom(Utf16FlyString const& type, Web::DOM::Node const& target, Web::DOM::NodeList& added_nodes, Web::DOM::NodeList& removed_nodes, GC::Ptr<Web::DOM::Node>, GC::Ptr<Web::DOM::Node>, Optional<Utf16FlyString> const& attribute_name)
{
    Optional<WebView::Mutation::Type> mutation;

    if (type == Web::DOM::MutationType::attributes) {
        VERIFY(attribute_name.has_value());

        auto const& element = as<Web::DOM::Element>(target);
        mutation = WebView::AttributeMutation {
            *attribute_name,
            element.attribute(*attribute_name)
        };
    } else if (type == Web::DOM::MutationType::characterData) {
        auto const& character_data = as<Web::DOM::CharacterData>(target);
        mutation = WebView::CharacterDataMutation { Web::DOM::data_of(character_data).to_utf8_but_should_be_ported_to_utf16() };
    } else if (type == Web::DOM::MutationType::childList) {
        Vector<Web::UniqueNodeID> added;
        added.ensure_capacity(added_nodes.length());

        Vector<Web::UniqueNodeID> removed;
        removed.ensure_capacity(removed_nodes.length());

        for (auto i = 0u; i < added_nodes.length(); ++i)
            added.unchecked_append(added_nodes.item(i)->unique_id());
        for (auto i = 0u; i < removed_nodes.length(); ++i)
            removed.unchecked_append(removed_nodes.item(i)->unique_id());

        mutation = WebView::ChildListMutation { move(added), move(removed), target.child_count() };
    } else {
        VERIFY_NOT_REACHED();
    }

    auto mutation_message = WebView::Mutation { type.to_utf16_string().to_utf8(), target.unique_id(), {}, mutation.release_value() };
    if (m_pending_dom_mutations.is_empty() && layout_read_by_serialization_is_up_to_date(target)) {
        send_dom_mutation(target, move(mutation_message));
        return;
    }

    m_pending_dom_mutations.enqueue({ const_cast<Web::DOM::Node&>(target), move(mutation_message) });
}

void PageClient::flush_pending_dom_mutations()
{
    if (!page().listen_for_dom_mutations()) {
        clear_pending_dom_mutations();
        return;
    }

    while (!m_pending_dom_mutations.is_empty()) {
        if (!layout_read_by_serialization_is_up_to_date(*m_pending_dom_mutations.head().target))
            break;

        auto pending_mutation = m_pending_dom_mutations.dequeue();
        send_dom_mutation(*pending_mutation.target, move(pending_mutation.mutation));
    }
}

void PageClient::clear_pending_dom_mutations()
{
    m_pending_dom_mutations.clear();
}

void PageClient::send_dom_mutation(Web::DOM::Node const& target, WebView::Mutation mutation)
{
    mutation.serialized_target = serialize_dom_mutation_target(target);
    client().async_did_mutate_dom(m_id, move(mutation));

    schedule_accessibility_tree_update();
}

WebDriverConnection& PageClient::ensure_webdriver_session()
{
    if (!m_webdriver)
        m_webdriver = WebDriverConnection::create(*this);
    return *m_webdriver;
}

void PageClient::webdriver_did_set_current_browsing_context(u64 command_id, Web::HTML::CrossProcessId navigable_id)
{
    client().async_webdriver_did_set_current_browsing_context(m_id, command_id, navigable_id);
}

GC::Ptr<GC::Function<void(Web::WebDriver::Response)>> PageClient::prepare_webdriver_command(StringView name, Optional<Web::HTML::CrossProcessId> navigable_id, JsonValue& payload, IPC::Reply<Web::WebDriver::Response> reply)
{
    if (!Web::WebDriver::is_input_state_command(name)) {
        return GC::create_function(heap(), GC::captures(move(reply)), [](auto& reply, Web::WebDriver::Response response) {
            reply(response);
        });
    }

    auto navigable = navigable_id.has_value() ? page().navigable_with_id(*navigable_id) : GC::Ptr { page().top_level_traversable() };
    if (!navigable) {
        reply(Web::WebDriver::Error::from_code(Web::WebDriver::ErrorCode::NoSuchFrame, "Browsing context not found"sv));
        return nullptr;
    }
    auto envelope = move(payload).as_object();
    auto result = Web::WebDriver::restore_input_state(page(), *envelope.get("__webdriver_input_state"sv));
    if (result.is_error()) {
        reply(result.release_error());
        return nullptr;
    }
    payload = *envelope.get("__webdriver_input_payload"sv);
    return GC::create_function(heap(), GC::captures(move(reply), GC::Ref { *this }), [](auto& reply, auto& page_client, Web::WebDriver::Response response) {
        JsonObject envelope;
        envelope.set("__webdriver_input_state"sv, Web::WebDriver::serialize_input_state(page_client->page()));
        if (response.is_error()) {
            auto error = response.release_error();
            JsonObject serialized_error;
            serialized_error.set("httpStatus"sv, error.http_status);
            serialized_error.set("error"sv, error.error);
            serialized_error.set("message"sv, error.message);
            if (error.data.has_value())
                serialized_error.set("data"sv, error.data.release_value());
            envelope.set("error"sv, move(serialized_error));
        } else {
            envelope.set("value"sv, response.release_value());
        }
        reply(JsonValue { move(envelope) });
    });
}

void PageClient::webdriver_bidi_event(Web::HTML::CrossProcessId navigable_id, String const& name, JsonValue params)
{
    client().async_webdriver_bidi_event(m_id, navigable_id, name, move(params));
}

void PageClient::webdriver_bidi_navigation_event(Web::HTML::CrossProcessId navigable_id, StringView name, Optional<Utf16String> const& navigation_id, URL::URL const& url)
{
    client().async_webdriver_bidi_navigation_event(m_id, navigable_id, MUST(String::from_utf8(name)), navigation_id, url);
}

void PageClient::set_webdriver_session_config(Web::WebDriver::UserPromptHandler user_prompt_handler, Web::WebDriver::PageLoadStrategy page_load_strategy, bool strict_file_interactability, JsonValue const& timeouts)
{
    Web::WebDriver::set_user_prompt_handler(move(user_prompt_handler));
    ensure_webdriver_session().set_session_config(page_load_strategy, strict_file_interactability, timeouts);
}

ErrorOr<void> PageClient::connect_to_web_ui(IPC::ChannelEnd<WebUIServerEndpoint> const& end)
{
    auto active_document = page().local_top_level_document();
    if (!active_document || !active_document->window())
        return {};

    VERIFY(!m_web_ui);
    m_web_ui = TRY(end.connect<WebUIConnection>(*active_document));

    return {};
}

void PageClient::received_message_from_web_ui(Utf16String const& name, JsonValue data)
{
    if (m_web_ui)
        m_web_ui->received_message_from_web_ui(name, move(data));
}

void PageClient::page_did_block_resource(URL::URL const& url, StringView kind)
{
    client().async_did_block_resource(id(), url, MUST(String::from_utf8(kind)));
}

void PageClient::page_did_start_network_request(u64 request_id, URL::URL const& url, ByteString const& method, Vector<HTTP::Header> const& request_headers, ReadonlyBytes request_body, Optional<String> initiator_type, String const& referrer_policy, bool is_navigation_request, Web::Fetch::Infrastructure::Request::Priority priority)
{
    client().async_did_start_network_request(m_id, request_id, url, method, request_headers, request_body, move(initiator_type), referrer_policy, is_navigation_request, priority);
}

void PageClient::page_did_receive_network_response_headers(u64 request_id, u32 status_code, Optional<String> reason_phrase, Vector<HTTP::Header> const& response_headers, Requests::CacheState cache_state)
{
    client().async_did_receive_network_response_headers(m_id, request_id, status_code, move(reason_phrase), response_headers, cache_state);
}

void PageClient::page_did_receive_network_response_body(u64 request_id, ReadonlyBytes data)
{
    // NB: The rest of the body of a navigation response that the UI process fetched goes to the tab whose DevTools show
    //     the navigation, which another page can display.
    if (!has_devtools_client() && request_id < Web::HTML::first_ui_process_network_request_id)
        return;
    client().async_did_receive_network_response_body(m_id, request_id, data);
}

void PageClient::set_has_devtools_client(bool has_devtools_client)
{
    if (m_has_devtools_client == has_devtools_client)
        return;
    m_has_devtools_client = has_devtools_client;
    if (has_devtools_client) {
        m_network_activity_observers->page_did_gain_devtools_client();
        ++s_pages_with_devtools_client;
    } else {
        m_network_activity_observers->page_did_lose_devtools_client();
        --s_pages_with_devtools_client;
    }
    update_keeps_long_stack_traces();

    for (auto& navigable : Web::HTML::all_local_navigables()) {
        if (&navigable.page() != &page())
            continue;
        auto active_document = navigable.active_document();
        if (!active_document)
            continue;
        if (has_devtools_client)
            active_document->update_layout(Web::DOM::UpdateLayoutReason::InspectDevToolsLayoutData);
        else
            active_document->clear_devtools_layout_inspection_data();
    }

    // No client is left to take messages, or to expand the objects of those logged for the last one.
    if (!has_devtools_client) {
        m_devtools_takes_console_messages = false;
        m_devtools_takes_console_errors = false;
        for_each_document_with_devtools_console([](Web::DOM::Document& document) { Web::HTML::forget_devtools_console_logged_objects(document); });
    }
}

// A DevTools client takes the console's messages, and its errors, each from the moment it asks for them: first those
// the console output before, and then each new one as it comes.
void PageClient::start_sending_console_output(bool messages, bool errors)
{
    auto new_messages = messages && !m_devtools_takes_console_messages;
    auto new_errors = errors && !m_devtools_takes_console_errors;
    m_devtools_takes_console_messages |= messages;
    m_devtools_takes_console_errors |= errors;

    if (!new_messages && !new_errors)
        return;
    m_console_output_buffer.for_each([&](WebView::ConsoleOutput const& console_output) {
        auto is_error = console_output.output.has<WebView::ConsoleError>();
        if (is_error ? new_errors : new_messages)
            did_output_js_console_message(console_output);
    });
}

void PageClient::buffer_console_output(WebView::ConsoleOutput const& console_output)
{
    m_console_output_buffer.append(console_output);
}

// The active documents with a DevTools console that the page shows: the top-level one and its iframes'.
void PageClient::for_each_document_with_devtools_console(Function<void(Web::DOM::Document&)> const& callback)
{
    for (auto& navigable : Web::HTML::all_local_navigables()) {
        if (&navigable.page() != &page())
            continue;
        auto active_document = navigable.active_document();
        if (!active_document)
            continue;
        if (active_document->devtools_console())
            callback(*active_document);
    }
}

void PageClient::page_did_finish_network_request(u64 request_id, u64 body_size, Requests::RequestTimingInfo const& timing_info, Optional<Requests::NetworkError> const& network_error)
{
    client().async_did_finish_network_request(m_id, request_id, body_size, timing_info, network_error);
}

// An object of a console result is in the top-level document's console, but a logged one is in the console of whichever
// document logged it.
ErrorOr<WebView::DebuggerObjectProperties> PageClient::console_object_properties(u64 object_id)
{
    GC::Ptr<Web::DOM::Document> console_document;
    for_each_document_with_devtools_console([&](Web::DOM::Document& document) {
        if (!console_document && Web::HTML::devtools_console_has_object(document, object_id))
            console_document = document;
    });
    if (!console_document)
        return Error::from_string_literal("Unable to locate console object");
    return Web::HTML::devtools_console_object_properties(*console_document, object_id);
}

Optional<WebView::DebuggerValue> PageClient::js_console_input(StringView js_source)
{
    if (auto document = m_top_level_console_document.ptr())
        return Web::HTML::run_devtools_console_input(*document, js_source);
    return {};
}

Optional<Web::HTML::ConsoleInputCompletion> PageClient::complete_js_console_input(StringView input)
{
    auto document = m_top_level_console_document.ptr();
    if (!document)
        return {};
    return Web::HTML::complete_console_input(document->relevant_settings_object(), input);
}

void PageClient::run_javascript(StringView js_source)
{
    auto active_document = page().local_top_level_document();

    if (!active_document)
        return;

    // This is partially based on "execute a javascript: URL request" https://html.spec.whatwg.org/multipage/browsing-the-web.html#javascript-protocol

    // Let settings be browsingContext's active document's relevant settings object.
    auto& settings = active_document->relevant_settings_object();

    // Let baseURL be settings's API base URL.
    auto base_url = settings.api_base_url();

    // Let script be the result of creating a classic script given scriptSource, settings, baseURL, and the default classic script fetch options.
    // FIXME: This doesn't pass in "default classic script fetch options"
    // FIXME: What should the filename be here?
    auto script_source = Utf16String::from_utf8(js_source);
    auto script = Web::HTML::ClassicScript::create("(client connection run_javascript)", script_source, settings, move(base_url));

    // Let evaluationStatus be the result of running the classic script script.
    auto completed_normally = script->run();

    if (!completed_normally)
        dbgln("Exception :(");
}

void PageClient::did_output_js_console_message(WebView::ConsoleOutput const& console_output)
{
    client().async_did_output_js_console_message(m_id, console_output);
}

Vector<Web::CSS::StyleSheetIdentifier> PageClient::list_style_sheets() const
{
    Vector<Web::CSS::StyleSheetIdentifier> results;

    auto document = page().local_top_level_document();
    if (document)
        results = Web::CSS::style_sheet_identifiers_of(*document);

    // User style
    if (page().user_style().has_value()) {
        results.append({
            .type = Web::CSS::StyleSheetIdentifier::Type::UserStyle,
        });
    }

    Web::CSS::StyleScope::for_each_user_agent_stylesheet(document && document->in_quirks_mode(), Web::CSS::NamespaceStyleSheets::All, [&](auto&, auto const& identifier) {
        results.append(identifier);
    });

    return results;
}

static Web::HTML::ScriptRegistry::Description exported_devtools_source_description(Web::DOM::Document const& document, Web::HTML::ScriptRegistry::Description description)
{
    description.id.document_id = document.unique_id();
    return description;
}

// The sources of the documents this page hosts. The tab's other pages list their own.
Vector<Web::HTML::ScriptRegistry::Description> PageClient::list_devtools_sources() const
{
    Vector<Web::HTML::ScriptRegistry::Description> results;
    for (auto const& navigable : page().hosted_navigables()) {
        auto document = navigable->active_document();
        if (!document)
            continue;
        for (auto const& source : document->script_registry().scripts())
            results.append(exported_devtools_source_description(*document, source.value));
    }
    return results;
}

Optional<Web::HTML::ScriptRegistry::Description> PageClient::devtools_source_description_of_paused_frame(size_t frame) const
{
    for (auto const& navigable : page().hosted_navigables()) {
        auto document = navigable->active_document();
        if (!document)
            continue;
        if (auto script = document->script_registry().script_for_paused_frame(frame); script.has_value())
            return exported_devtools_source_description(*document, *script);
    }
    return {};
}

static Web::DOM::Document const* document_for_devtools_source(PageClient const& page_client, Web::HTML::ScriptRegistry::Identifier const& source_id)
{
    auto* node = Web::DOM::Node::from_unique_id(source_id.document_id);
    auto* document = as_if<Web::DOM::Document>(node);
    if (!document)
        return nullptr;

    auto navigable = document->navigable();
    if (!navigable || &navigable->page() != &page_client.page())
        return nullptr;

    return document;
}

Web::HTML::ScriptRegistry const* PageClient::devtools_script_registry(Web::HTML::ScriptRegistry::Identifier const& source_id) const
{
    auto* document = document_for_devtools_source(*this, source_id);
    if (!document)
        return nullptr;

    return &document->script_registry();
}

Optional<Web::HTML::ScriptRegistry::Content> PageClient::devtools_source_content(Web::HTML::ScriptRegistry::Identifier const& source_id) const
{
    auto* document = document_for_devtools_source(*this, source_id);
    if (!document)
        return {};

    auto document_source = document->source();
    return document->script_registry().script_content(source_id.script_id, document_source.utf16_view());
}

Vector<WebView::DebuggerSourcePosition> PageClient::devtools_source_breakpoint_positions(Web::HTML::ScriptRegistry::Identifier const& source_id) const
{
    auto* document = document_for_devtools_source(*this, source_id);
    if (!document)
        return {};

    Vector<WebView::DebuggerSourcePosition> positions;
    for (auto const& position : document->script_registry().breakpoint_positions(source_id.script_id)) {
        positions.append({
            .line = position.line,
            .column = position.column > 0 ? position.column - 1 : 0,
        });
    }
    return positions;
}

void PageClient::page_did_register_javascript_source(Web::DOM::Document& document, Web::HTML::ScriptRegistry::Description const& source)
{
    if (!has_devtools_client())
        return;

    client().async_did_add_devtools_source(m_id, exported_devtools_source_description(document, source));
}

void PageClient::ensure_compositor_host()
{
    m_owner.ensure_compositor_host();
}

Web::Compositor::CompositorHost* PageClient::compositor_host()
{
    return m_owner.compositor_host();
}

Web::Compositor::CompositorHost const* PageClient::compositor_host() const
{
    return m_owner.compositor_host();
}

void PageClient::queue_screenshot_task(Compositing::ScreenshotRequestId request_id, Optional<Web::UniqueNodeID> node_id, Web::ScreenshotOrigin origin)
{
    page().queue_screenshot_task(request_id, node_id, origin);
}

void PageClient::page_did_cancel_screenshot(Compositing::ScreenshotRequestId request_id)
{
    client().async_did_cancel_screenshot(request_id);
}

}
