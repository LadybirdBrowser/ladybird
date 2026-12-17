/*
 * Copyright (c) 2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Find.h>
#include <AK/HashTable.h>
#include <AK/JsonObject.h>
#include <AK/JsonParser.h>
#include <AK/NumericLimits.h>
#include <AK/Utf16String.h>
#include <AK/Utf16StringBuilder.h>
#include <LibAudio/ClientConnection.h>
#include <LibCamera/ClientConnection.h>
#include <LibCompositing/DisplayList/DisplayListResources.h>
#include <LibCore/EventLoop.h>
#include <LibCore/System.h>
#include <LibCore/ThreadEventQueue.h>
#include <LibCore/TimeZone.h>
#include <LibCore/Timer.h>
#include <LibFetch/Fetch/Fetching/NetworkBodyPump.h>
#include <LibFetch/Fetch/Infrastructure/NetworkPartitionKey.h>
#include <LibFetch/Loader/ContentBlocker.h>
#include <LibFetch/Loader/LoaderConfig.h>
#include <LibGC/Heap.h>
#include <LibGC/RootVector.h>
#include <LibGfx/Cursor.h>
#include <LibHTTP/Cache/Utilities.h>
#include <LibHTTP/HSTS/ParsedHSTSPolicy.h>
#include <LibURL/Parser.h>
#include <LibWeb/Animations/RecordHandles.h>
#include <LibWeb/Bindings/Internals.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/Bindings/Node.h>
#include <LibWeb/Bindings/PlatformObject.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/CSS/CSSGroupingRule.h>
#include <LibWeb/CSS/CSSImportRule.h>
#include <LibWeb/CSS/CSSNestedDeclarations.h>
#include <LibWeb/CSS/CSSStyleRule.h>
#include <LibWeb/CSS/ComputedValues.h>
#include <LibWeb/CSS/CustomPropertyData.h>
#include <LibWeb/CSS/FontFace.h>
#include <LibWeb/CSS/FontFaceState.h>
#include <LibWeb/CSS/InstalledStyle.h>
#include <LibWeb/CSS/PropertyID.h>
#include <LibWeb/CSS/PseudoElement.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleSheetState.h>
#include <LibWeb/Compositor/CompositorHost.h>
#include <LibWeb/Compositor/RenderClock.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/EventTarget.h>
#include <LibWeb/DOM/HTMLCollection.h>
#include <LibWeb/DOM/NodeList.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/DOMURL/DOMURL.h>
#include <LibWeb/Dump.h>
#include <LibWeb/Fetch/Fetching/ClientContextSnapshots.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/Geolocation/Geolocation.h>
#include <LibWeb/Geometry/DOMPointReadOnly.h>
#include <LibWeb/Geometry/DOMRect.h>
#include <LibWeb/HTML/AutoplaySettings.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/DecodedImageData.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/EventLoop/TaskQueue.h>
#include <LibWeb/HTML/FormAssociatedElement.h>
#include <LibWeb/HTML/HTMLCanvasElement.h>
#include <LibWeb/HTML/HTMLElement.h>
#include <LibWeb/HTML/HTMLIFrameElement.h>
#include <LibWeb/HTML/HTMLImageElement.h>
#include <LibWeb/HTML/HTMLInputElement.h>
#include <LibWeb/HTML/HTMLMediaElement.h>
#include <LibWeb/HTML/HistoryExecutor.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/HTML/MessagePort.h>
#include <LibWeb/HTML/Navigable.h>
#include <LibWeb/HTML/Parser/HTMLParser.h>
#include <LibWeb/HTML/Scripting/Agent.h>
#include <LibWeb/HTML/Scripting/ClassicScript.h>
#include <LibWeb/HTML/Scripting/ConsoleInputCompletion.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/ScriptCompilation.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/SessionHistoryEntry.h>
#include <LibWeb/HTML/SharedResourceRequest.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Infra/SerializedURL.h>
#include <LibWeb/Internals/InternalGamepad.h>
#include <LibWeb/Internals/Internals.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Layout/NodeArena.h>
#include <LibWeb/Layout/TreeBuilderRustFFI.h>
#include <LibWeb/Loader/ResourceLoader.h>
#include <LibWeb/MediaCapture/EncodedVideoSource.h>
#include <LibWeb/MediaCapture/MediaStreamTrack.h>
#include <LibWeb/MediaClient/Client.h>
#include <LibWeb/MediaSession/ActiveMediaSessionTracker.h>
#include <LibWeb/MediaSession/MediaSession.h>
#include <LibWeb/NotificationsAPI/Notification.h>
#include <LibWeb/Page/EventHandler.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/Painting/HitTestResult.h>
#include <LibWeb/Painting/PaintingRustBridge.h>
#include <LibWeb/Painting/Scrolling.h>
#include <LibWeb/PermissionsAPI/PermissionStore.h>
#include <LibWeb/PermissionsAPI/Permissions.h>
#include <LibWeb/PictureInPicture/PictureInPictureController.h>
#include <LibWeb/ServiceWorker/ServiceWorker.h>
#include <LibWeb/ServiceWorker/ServiceWorkerContainer.h>
#include <LibWeb/Streams/ReadableStream.h>
#include <LibWeb/StyleValueRustFFI.h>
#include <LibWeb/WebAudio/AudioServerConnection.h>
#include <LibWeb/WebDriver/Actions.h>
#include <LibWeb/WebDriver/ElementReference.h>
#include <LibWeb/WebDriver/InputState.h>
#include <LibWeb/WebDriver/JSON.h>
#include <LibWeb/WebIDL/AbstractOperations.h>
#include <LibWeb/WebIDL/ExceptionOr.h>
#include <LibWeb/WebIDL/Promise.h>
#include <LibWeb/XHR/XMLHttpRequest.h>
#include <LibWebCommon/CSS/PreferredColorScheme.h>
#include <LibWebCommon/Clipboard/SystemClipboard.h>
#include <LibWebCommon/Page/DragEvent.h>
#include <LibWebCommon/Page/InputEvent.h>
#include <LibWebCommon/StorageAPI/StorageEndpoint.h>
#include <LibWebCommon/WebDriver/Response.h>
#include <LibWebCommon/WebView/AccessibilityNodeData.h>
#include <LibWebCommon/WebView/Debugger.h>

namespace Web::Internals {

extern "C" bool web_rust_decoded_image_data_animated_facts_for_testing(HTML::DecodedImageData const*, DOM::RustFFI::AnimatedImageFactsForTesting*);

static u16 s_echo_server_port { 0 };
static u16 s_https_echo_server_port { 0 };

static Web::WheelDeltaPrecision wheel_delta_precision_from(bool precise)
{
    return precise ? Web::WheelDeltaPrecision::Precise : Web::WheelDeltaPrecision::Discrete;
}

static Web::ScrollGesturePhase scroll_gesture_phase_from(Bindings::ScrollGesturePhase scroll_gesture_phase)
{
    switch (scroll_gesture_phase) {
    case Bindings::ScrollGesturePhase::None:
        return Web::ScrollGesturePhase::None;
    case Bindings::ScrollGesturePhase::Ongoing:
        return Web::ScrollGesturePhase::Ongoing;
    case Bindings::ScrollGesturePhase::Momentum:
        return Web::ScrollGesturePhase::Momentum;
    case Bindings::ScrollGesturePhase::Ended:
        return Web::ScrollGesturePhase::Ended;
    }
    VERIFY_NOT_REACHED();
}

static double wheel_tick_120ths_from(Optional<double> wheel_ticks, double pixel_delta, Web::WheelDeltaPrecision wheel_delta_precision)
{
    static constexpr double wheel_tick_120ths_per_tick = 120;
    if (wheel_ticks.has_value())
        return *wheel_ticks * wheel_tick_120ths_per_tick;
    return Web::wheel_tick_120ths_from_pixel_delta(pixel_delta, wheel_delta_precision);
}

GC_DEFINE_ALLOCATOR(Internals);

static GC::Ptr<HTML::LocalNavigable> local_root_of(HTML::Window const& window)
{
    if (auto navigable = window.navigable())
        return navigable->local_root();
    return {};
}

Internals::Internals(HTML::Window& window)
    : InternalsBase(window)
{
}

Internals::~Internals() = default;

void Internals::visit_edges(GC::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_gamepads);
    visitor.visit(m_devtools_objects);
}

GC::Ref<GC::Cell> Internals::world_realm_execution_context(Utf16String const& world_name)
{
    auto& wrapper_world = HTML::relevant_agent(window()).extension_world(world_name);
    return Bindings::realm_execution_context_of_wrapper_world_for_window(window(), wrapper_world);
}

void Internals::signal_test_is_done(Utf16String const& text)
{
    // NB: A listener may finish a test while the UI still owns input from its action sequence.
    if (m_actions_running) {
        m_pending_action_test_result = text;
        return;
    }
    perform_per_test_cleanup();
    page().client().page_did_finish_test(text);
}

void Internals::set_test_timeout(double milliseconds)
{
    page().client().page_did_set_test_timeout(milliseconds);
}

void Internals::force_incompatible_visual_context_tree_rebuild()
{
    auto& document = window().associated_document();
    if (!document.has_committed_viewport_box())
        return;
    document.schedule_full_accumulated_visual_context_rebuild(Layout::RustFFI::VisualContextUpdateScope::FreshTree);
}

Utf16String Internals::dump_compositor_animations()
{
    auto& document = window().associated_document();
    Layout::ForcedReadScope read { document };
    struct Context {
        GC::Ref<CSS::StyleComputer> style_computer;
        Vector<Utf16String> animations;
    } context { document.style_computer(), {} };
    u8 flags = 3;
    if (document.has_committed_viewport_box()) {
        flags = Layout::RustFFI::render_state_dump_compositor_animations(document.layout_node_arena().host(), read, Painting::viewport_row_slot(read, document), &context,
            [](void* raw_context, u8 kind, u32 element) {
                auto& context = *static_cast<Context*>(raw_context);
                static constexpr Array kind_names { "opacity"sv, "background-color"sv, "filter"sv, "transform"sv };
                GC::Ptr<DOM::Element> dom_element;
                if (element)
                    dom_element = context.style_computer->element_for_style_node(CSS::StyleNodeID { element });
                if (dom_element)
                    context.animations.append(Utf16String::formatted("{} {}", kind_names[kind], dom_element->debug_description()));
                else
                    context.animations.append(Utf16String::formatted("{} (no element)", kind_names[kind]));
            });
    }
    quick_sort(context.animations);
    Utf16StringBuilder builder;
    for (auto const& animation : context.animations) {
        builder.append(animation);
        builder.append_ascii('\n');
    }
    if (!context.animations.is_empty() && !(flags & 1))
        builder.append_ascii("timing anchors differ\n"sv);
    if (!(flags & 2))
        builder.append_ascii("an animation drives no live node\n"sv);
    if (document.compositor_animation_wakeup_timer_is_active())
        builder.append_ascii("wakeup timer armed\n"sv);
    if (document.compositor_animation_observation_timer_is_active())
        builder.append_ascii("observation timer armed\n"sv);
    return builder.to_string();
}

Utf16String Internals::dump_visual_context_nodes(DOM::Element& element)
{
    auto& document = window().associated_document();
    Layout::ForcedReadScope read { document };
    document.update_layout(DOM::UpdateLayoutReason::Debugging);
    auto const* layout_node = element.layout_node(read);
    if (!layout_node || !Painting::has_committed_box(*layout_node))
        return "(no box)"_utf16;
    struct Context {
        Layout::BegunRead const& read;
        GC::Ref<DOM::Document> document;
        StringBuilder builder;
    } context { read, document, {} };
    Layout::RustFFI::render_state_dump_box_visual_context_nodes(layout_node->document_host(), Painting::committed_row_slot(*layout_node), &context,
        [](void* raw_context, u8 kind, u32 index, u8 const* text, size_t length) {
            auto& context = *static_cast<Context*>(raw_context);
            context.builder.appendff("[{}{}] {}", kind == 0 ? 's' : kind == 1 ? 'c'
                                                                              : 'e',
                index, StringView { text, length });
            if (kind == 2) {
                Vector<Gfx::Color> keyframe_colors;
                Layout::RustFFI::render_state_background_color_animation_keyframe_colors(context.document->layout_node_arena().host(), &context.read, index, &keyframe_colors, [](void* colors, Gfx::Color color) {
                    static_cast<Vector<Gfx::Color>*>(colors)->append(color);
                });
                if (!keyframe_colors.is_empty()) {
                    context.builder.append(" keyframes=["sv);
                    for (size_t i = 0; i < keyframe_colors.size(); ++i)
                        context.builder.appendff("{}{}", i ? ", "sv : ""sv, keyframe_colors[i].to_string());
                    context.builder.append(']');
                }
            }
            context.builder.append('\n');
        });
    if (layout_node->needs_compositor_effects_layer())
        context.builder.append("compositor effects layer\n"sv);
    if (layout_node->needs_compositor_background_color_frame())
        context.builder.append("compositor background-color frame\n"sv);
    return Utf16String::from_utf8_without_validation(context.builder.string_view());
}

void Internals::set_force_dark_enabled(bool enabled)
{
    auto& document = window().associated_document();
    if (auto navigable = document.navigable())
        navigable->set_force_dark_enabled(enabled);
}

void Internals::set_show_line_box_borders(bool enabled)
{
    auto& document = window().associated_document();
    if (auto navigable = document.navigable())
        navigable->set_should_show_line_box_borders(enabled);
}

void Internals::set_force_dark_thresholds(i32 foreground, i32 background)
{
    auto& document = window().associated_document();
    if (auto navigable = document.navigable())
        navigable->set_force_dark_thresholds(foreground, background);
}

void Internals::send_mismatched_visual_context_tree_update_to_compositor()
{
    // A script reads the render state, which waits for a frame in flight.
    Layout::ForcedReadScope read { window().associated_document() };
    auto& document = window().associated_document();
    auto navigable = document.navigable();
    if (!navigable || !navigable->has_compositor_context())
        return;
    if (!document.has_committed_viewport_box() || !Layout::RustFFI::render_state_has_visual_context_tree(document.layout_node_arena().host(), read))
        return;

    // Force a fresh, incompatible rebuild — so the tree is minted with a new structural epoch that the Compositor's installed
    // display list was never recorded against.
    document.schedule_full_accumulated_visual_context_rebuild(Layout::RustFFI::VisualContextUpdateScope::FreshTree);

    // Send a visual-context-tree update carrying that new structural epoch *without* re-recording the display list —
    // deliberately reproducing the peer inconsistency behind issue #10368.
    navigable->commit_mismatched_visual_context_tree_for_testing();
}

// https://web-platform-tests.org/writing-tests/reftests.html#components-of-a-reftest
WebIDL::ExceptionOr<void> Internals::load_reference_test_metadata()
{
    auto& page = this->page();

    auto local_root = local_root_of(window());
    auto document = local_root ? local_root->active_document() : nullptr;
    if (!document)
        return WebIDL::OperationError::create("No active document available"_utf16);

    JsonObject metadata;

    // Collect all <link rel="match"> and <link rel="mismatch"> references.
    auto collect_references = [&document](StringView type) -> WebIDL::ExceptionOr<JsonArray> {
        JsonArray references;
        auto reference_nodes = TRY(document->query_selector_all(Utf16String::formatted("link[rel={}]", type)));
        for (size_t i = 0; i < reference_nodes->length(); ++i) {
            auto const* reference_node = reference_nodes->item(i);
            auto href = as<DOM::Element>(reference_node)->get_attribute_value(HTML::AttributeNames::href);
            auto url = document->encoding_parse_url(href);
            if (!url.has_value())
                return WebIDL::OperationError::create(Utf16String::formatted("Failed to construct URL for '{}'", href));
            references.must_append(url->to_string());
        }
        return references;
    };
    metadata.set("match_references"sv, TRY(collect_references("match"sv)));
    metadata.set("mismatch_references"sv, TRY(collect_references("mismatch"sv)));

    // Collect all <meta name="fuzzy" content=".."> values.
    JsonArray fuzzy_configurations;
    auto fuzzy_nodes = TRY(document->query_selector_all("meta[name=fuzzy]"_utf16));
    for (size_t i = 0; i < fuzzy_nodes->length(); ++i) {
        auto const* fuzzy_node = fuzzy_nodes->item(i);
        auto content = as<DOM::Element>(fuzzy_node)->get_attribute_value(HTML::AttributeNames::content);

        JsonObject fuzzy_configuration;
        if (auto colon_offset = content.find_code_unit_offset(':'); colon_offset.has_value()) {
            auto reference_url = document->encoding_parse_url(content.substring_view(0, *colon_offset));
            fuzzy_configuration.set("reference"sv, reference_url->to_string());
            content = Utf16String::from_utf16(content.substring_view(*colon_offset + 1));
        }
        fuzzy_configuration.set("content"sv, content.to_utf8());

        fuzzy_configurations.must_append(fuzzy_configuration);
    }
    metadata.set("fuzzy"sv, fuzzy_configurations);

    page.client().page_did_receive_reference_test_metadata(metadata);
    return {};
}

void Internals::gc()
{
    heap().collect_garbage();
}

u32 Internals::worker_agent_count() const
{
    return Bindings::worker_agent_count();
}

u32 Internals::network_body_pump_count() const
{
    return Fetch::Fetching::NetworkBodyPump::live_count();
}

enum class MoveCells {
    No,
    Yes,
};

static void collect_garbage_from_the_outermost_event_loop_turn(MoveCells, GC::Root<WebIDL::Promise>);

void Internals::gc_async(bool move_cells, GC::Ref<WebIDL::Promise> promise)
{
    collect_garbage_from_the_outermost_event_loop_turn(move_cells ? MoveCells::Yes : MoveCells::No, GC::make_root(promise));
}

static void collect_garbage_from_the_outermost_event_loop_turn(MoveCells move_cells, GC::Root<WebIDL::Promise> promise)
{
    // Queue a LibCore event to run the collection, so that it runs outside the JS execution context. Nothing on the stack
    // of the outermost event loop turn refers to a cell that is not rooted some other way, so the collection leaves the
    // stack out. A word there that only looks like a cell pointer would otherwise keep that cell alive, and one in a
    // frame of the event loop itself would keep it alive for every later collection too.
    Core::deferred_invoke([move_cells, promise = move(promise)]() mutable {
        // A nested event loop has script waiting further up the stack, so wait for it to finish.
        if (Core::ThreadEventQueue::current().is_processing_nested()) {
            collect_garbage_from_the_outermost_event_loop_turn(move_cells, move(promise));
            return;
        }
        auto& settings_object = WebIDL::promise_relevant_settings_object(*promise);
        HTML::TemporaryExecutionContext execution_context { settings_object };
        auto& heap = settings_object.heap();
        if (move_cells == MoveCells::Yes)
            heap.set_moves_everything_for_testing(true);
        heap.collect_garbage_without_scanning_the_stack();
        if (move_cells == MoveCells::Yes)
            heap.set_moves_everything_for_testing(GC::Heap::moves_everything());
        WebIDL::resolve_promise(*promise);
    });
}

void Internals::set_delay_before_decoding_images_smaller(WebIDL::UnsignedLong milliseconds)
{
    DOM::RustFFI::rust_bitmap_images_set_delay_before_decoding_smaller_for_testing(true, milliseconds);
}

String Internals::decoded_image_frame_size(DOM::Element& element)
{
    auto* image = as_if<HTML::HTMLImageElement>(element);
    if (!image)
        return {};
    auto frame = HTML::shown_image_of(*image)->current_frame();
    if (!frame.has_value())
        return {};
    return MUST(String::formatted("{}x{}", frame->width(), frame->height()));
}

bool Internals::has_completed_initial_paint() const
{
    return window().associated_document().font_computer().has_completed_initial_paint();
}

bool Internals::initial_paint_had_pending_fonts() const
{
    return window().associated_document().font_computer().initial_paint_had_pending_fonts();
}

bool Internals::had_user_edits() const
{
    return window().associated_document().had_user_edits();
}

bool Internals::has_pending_image_loads() const
{
    // A shared resource request stays in its fetching state until its image has decoded.
    for (auto const& it : window().associated_document().shared_resource_requests()) {
        if (it.value && it.value->is_fetching())
            return true;
    }
    // An image that its draws have decoded again at another size is shown at that size once the decode lands.
    return DOM::RustFFI::rust_bitmap_images_have_decodes_at_other_sizes_in_flight();
}

void Internals::set_font_display_time(CSS::FontFace& font_face, u32 milliseconds)
{
    font_face.state().set_font_display_time_for_testing(milliseconds);
}

WebIDL::ExceptionOr<Utf16String> Internals::set_time_zone(Utf16String const& time_zone)
{
    auto current_time_zone = Core::TimeZone::current_time_zone();

    if (auto result = Core::TimeZone::set_current_time_zone(time_zone); result.is_error())
        return WebIDL::OperationError::create(Utf16String::formatted("Could not set time zone: {}", result.error()));

    Bindings::clear_javascript_system_time_zone_cache();
    return current_time_zone;
}

WebIDL::UnsignedLongLong Internals::message_port_pending_outgoing_message_count(HTML::MessagePort& port)
{
    return port.pending_outgoing_message_count();
}

bool Internals::html_collection_has_valid_cache(DOM::HTMLCollection& collection)
{
    return DOM::RustFFI::rust_dom_collection_has_valid_cache(&collection);
}

void Internals::fail_next_message_port_transfer(HTML::MessagePort& port)
{
    port.fail_next_transfer_for_testing();
}

String Internals::message_port_entanglement_kind(HTML::MessagePort& port)
{
    return MUST(String::from_utf8(port.entanglement_kind_for_testing()));
}

bool Internals::message_port_transport_is_closed(HTML::MessagePort& port)
{
    return port.transport_is_closed_for_testing();
}

bool Internals::message_ports_are_directly_entangled(HTML::MessagePort& first, HTML::MessagePort& second)
{
    return first.entangled_port().ptr() == &second && second.entangled_port().ptr() == &first;
}

GC::Ref<XHR::XMLHttpRequest> Internals::create_xml_http_request_for_document(DOM::Document& document)
{
    VERIFY(document.window());
    return XHR::XMLHttpRequest::create(document.window()->relevant_settings_object());
}

Optional<Painting::HitTestResult> Internals::hit_test(double x, double y)
{
    auto& active_document = window().associated_document();
    // NOTE: Force a layout update just before hit testing. This is because the current layout tree, which is required
    //       for stacking context traversal, might not exist if this call occurs between the tear_down_layout_tree()
    //       and update_layout() calls
    Layout::ForcedReadScope read { active_document };
    active_document.update_layout(DOM::UpdateLayoutReason::InternalsHitTest);
    return active_document.hit_test(read, { x, y });
}

struct WebDriverKeyData {
    UIEvents::KeyCode key_code;
    u32 additional_modifiers;
    u32 code_point_to_send;
};

// Maps WebDriver-style key codes (0xE000-0xE05D) to KeyCode and modifiers.
// https://w3c.github.io/webdriver/#keyboard-actions
static constexpr Optional<WebDriverKeyData> webdriver_key_to_key_code(u32 code_point)
{
    switch (code_point) {
    case 0xE003: // Backspace
        return WebDriverKeyData { UIEvents::Key_Backspace, 0, '\b' };
    case 0xE004: // Tab
        return WebDriverKeyData { UIEvents::Key_Tab, 0, '\t' };
    case 0xE006: // Return (main keyboard)
        return WebDriverKeyData { UIEvents::Key_Return, 0, '\n' };
    case 0xE007: // Enter (numpad)
        return WebDriverKeyData { UIEvents::Key_Return, UIEvents::Mod_Keypad, '\n' };
    case 0xE008: // Shift
        return WebDriverKeyData { UIEvents::Key_LeftShift, UIEvents::Mod_Shift, 0 };
    case 0xE009: // Control
        return WebDriverKeyData { UIEvents::Key_LeftControl, UIEvents::Mod_Ctrl, 0 };
    case 0xE00A: // Alt
        return WebDriverKeyData { UIEvents::Key_LeftAlt, UIEvents::Mod_Alt, 0 };
    case 0xE00C: // Escape
        return WebDriverKeyData { UIEvents::Key_Escape, 0, 0 };
    case 0xE00D: // Space
        return WebDriverKeyData { UIEvents::Key_Space, 0, ' ' };
    case 0xE010: // End
        return WebDriverKeyData { UIEvents::Key_End, 0, 0 };
    case 0xE011: // Home
        return WebDriverKeyData { UIEvents::Key_Home, 0, 0 };
    case 0xE012: // Left Arrow
        return WebDriverKeyData { UIEvents::Key_Left, 0, 0 };
    case 0xE013: // Up Arrow
        return WebDriverKeyData { UIEvents::Key_Up, 0, 0 };
    case 0xE014: // Right Arrow
        return WebDriverKeyData { UIEvents::Key_Right, 0, 0 };
    case 0xE015: // Down Arrow
        return WebDriverKeyData { UIEvents::Key_Down, 0, 0 };
    case 0xE017: // Delete
        return WebDriverKeyData { UIEvents::Key_Delete, 0, 0 };
    case 0xE03D: // Meta
        return WebDriverKeyData { UIEvents::Key_LeftSuper, UIEvents::Mod_Super, 0 };
    }
    return {};
}

WebIDL::ExceptionOr<void> Internals::send_text_editing_command(HTML::HTMLElement& target, Utf16String const& command_name, bool extend_selection)
{
    using Type = Web::TextEditingCommand::Type;
    struct NamedCommand {
        Utf16View name;
        Type type;
    };
    static constexpr NamedCommand commands[] = {
        { u"MoveBackward"sv, Type::MoveBackward },
        { u"MoveForward"sv, Type::MoveForward },
        { u"MoveWordBackward"sv, Type::MoveWordBackward },
        { u"MoveWordForward"sv, Type::MoveWordForward },
        { u"MoveUp"sv, Type::MoveUp },
        { u"MoveDown"sv, Type::MoveDown },
        { u"MoveToBeginningOfParagraph"sv, Type::MoveToBeginningOfParagraph },
        { u"MoveToEndOfParagraph"sv, Type::MoveToEndOfParagraph },
        { u"MoveToBeginningOfLine"sv, Type::MoveToBeginningOfLine },
        { u"MoveToEndOfLine"sv, Type::MoveToEndOfLine },
        { u"MoveToLeftEndOfLine"sv, Type::MoveToLeftEndOfLine },
        { u"MoveToRightEndOfLine"sv, Type::MoveToRightEndOfLine },
        { u"PageUp"sv, Type::PageUp },
        { u"PageDown"sv, Type::PageDown },
        { u"DeleteBackward"sv, Type::DeleteBackward },
        { u"DeleteForward"sv, Type::DeleteForward },
        { u"DeleteWordBackward"sv, Type::DeleteWordBackward },
        { u"DeleteWordForward"sv, Type::DeleteWordForward },
        { u"DeleteToEndOfParagraph"sv, Type::DeleteToEndOfParagraph },
    };
    for (auto const& command : commands) {
        if (command_name.utf16_view() != command.name)
            continue;
        target.focus();
        Array<TextEditingCommand, 1> editing_commands { TextEditingCommand { command.type, extend_selection } };
        page().handle_keydown(UIEvents::KeyCode::Key_A, UIEvents::Mod_Ctrl, 'a', false, false, false, editing_commands, true);
        return {};
    }
    return WebIDL::SimpleException { WebIDL::SimpleExceptionType::TypeError, "Unknown text editing command"_utf16 };
}

void Internals::send_text(HTML::HTMLElement& target, Utf16String const& text, WebIDL::UnsignedShort modifiers)
{
    auto& page = this->page();
    target.focus();

    for (auto code_point : text) {
        if (auto data = webdriver_key_to_key_code(code_point); data.has_value()) {
            page.handle_keydown(data->key_code, modifiers | data->additional_modifiers, data->code_point_to_send, false, data->code_point_to_send != 0);
            page.handle_keyup(data->key_code, modifiers | data->additional_modifiers, data->code_point_to_send, false);
        } else {
            page.handle_keydown(UIEvents::code_point_to_key_code(code_point), modifiers, code_point, false, true);
            page.handle_keyup(UIEvents::code_point_to_key_code(code_point), modifiers, code_point, false);
        }
    }
}

// The compositor context that the UI routes this page's input through.
static Compositor::CompositorContextHandle* compositor_context_routing_input_for(HTML::Window& window)
{
    auto local_root = local_root_of(window);
    if (!local_root || !local_root->has_compositor_context())
        return nullptr;
    return &local_root->compositor_context();
}

// Frames reach the compositor from WebContent, and input from the UI. Input that a test sends through the UI once the
// compositor has every frame rendered so far meets the content the test has rendered, as the user's input would.
static void let_compositor_take_in_every_rendered_frame(HTML::Window& window)
{
    auto& page = window.page();
    for (auto& navigable : HTML::all_local_navigables()) {
        if (&navigable.page() == &page && !navigable.has_been_destroyed())
            (void)navigable.take_recording_in_flight_in(HTML::LocalNavigable::TakeIn::Wait);
    }
    if (auto* compositor_context = compositor_context_routing_input_for(window))
        compositor_context->synchronize_for_testing();
}

void Internals::synchronize_compositor()
{
    let_compositor_take_in_every_rendered_frame(window());
}

void Internals::send_text_through_ui_process(Utf16String const& text)
{
    let_compositor_take_in_every_rendered_frame(window());
    for (auto code_point : text) {
        for (auto type : { Web::KeyEvent::Type::KeyDown, Web::KeyEvent::Type::KeyUp }) {
            Web::KeyEvent event;
            event.type = type;
            event.key = UIEvents::code_point_to_key_code(code_point);
            event.code_point = code_point;
            event.should_insert_text = type == Web::KeyEvent::Type::KeyDown;
            page().client().page_did_request_key_event_for_testing(move(event));
        }
    }
}

void Internals::send_key_through_ui_process(Utf16String const& key_name, WebIDL::UnsignedShort modifiers)
{
    let_compositor_take_in_every_rendered_frame(window());
    for (auto type : { Web::KeyEvent::Type::KeyDown, Web::KeyEvent::Type::KeyUp }) {
        Web::KeyEvent event;
        event.type = type;
        event.key = UIEvents::key_code_from_string(key_name.utf16_view());
        event.modifiers = static_cast<UIEvents::KeyModifier>(modifiers);
        page().client().page_did_request_key_event_for_testing(move(event));
    }
}

void Internals::grant_transient_activation()
{
    window().notify_about_user_activation();
}

void Internals::set_blocks_pop_ups(bool blocks)
{
    page().set_should_block_pop_ups(blocks);
}

namespace {

struct MouseEventsTheUIProcessHasNotHandledYet : public RefCounted<MouseEventsTheUIProcessHasNotHandledYet> {
    GC_HOLDS_NO_CELL_EDGES;

    size_t count { 0 };
};

}

// A mouse event at a position in this document's viewport, as the UI process sends it to the page hosting the document.
Web::MouseEvent Internals::mouse_event_through_ui_process_at(Web::MouseEvent::Type type, double x, double y)
{
    auto position = page().css_to_device_point(window().navigable()->to_page_position({ x, y }));
    Web::MouseEvent event;
    event.type = type;
    event.position = position;
    event.screen_position = position;
    return event;
}

// Sends mouse events through the UI process as it sends the user's, and resolves the promise once the UI has handled
// every one of them.
void Internals::send_mouse_events_through_ui_process(Vector<Web::MouseEvent> events, GC::Ref<WebIDL::Promise> promise)
{
    let_compositor_take_in_every_rendered_frame(window());

    auto& page = this->page();
    auto local_root_id = window().navigable()->local_root()->id();
    auto& settings_object = window().relevant_settings_object();
    auto unhandled_events = make_ref_counted<MouseEventsTheUIProcessHasNotHandledYet>();
    unhandled_events->count = events.size();
    for (auto& event : events) {
        page.client().page_did_request_webdriver_mouse_event(local_root_id, move(event), GC::create_function(heap(), GC::captures(settings_object, promise, unhandled_events), [](auto& settings_object, auto& promise, auto& unhandled_events) {
            if (--unhandled_events->count != 0)
                return;
            HTML::TemporaryExecutionContext execution_context { settings_object };
            WebIDL::resolve_promise(promise);
        }));
    }
}

void Internals::click_through_ui_process(double x, double y, GC::Ref<WebIDL::Promise> promise)
{
    Vector<Web::MouseEvent> events;
    for (auto type : { Web::MouseEvent::Type::MouseDown, Web::MouseEvent::Type::MouseUp }) {
        auto event = mouse_event_through_ui_process_at(type, x, y);
        event.button = UIEvents::MouseButton::Primary;
        event.buttons = type == Web::MouseEvent::Type::MouseDown ? UIEvents::MouseButton::Primary : UIEvents::MouseButton::None;
        event.click_count = 1;
        events.append(move(event));
    }
    send_mouse_events_through_ui_process(move(events), promise);
}

static Web::MouseEvent::Type mouse_event_type_from(Bindings::MouseEventThroughUIProcessType type)
{
    switch (type) {
    case Bindings::MouseEventThroughUIProcessType::Mousedown:
        return Web::MouseEvent::Type::MouseDown;
    case Bindings::MouseEventThroughUIProcessType::Mouseup:
        return Web::MouseEvent::Type::MouseUp;
    case Bindings::MouseEventThroughUIProcessType::Mousemove:
        return Web::MouseEvent::Type::MouseMove;
    case Bindings::MouseEventThroughUIProcessType::Mouseleave:
        return Web::MouseEvent::Type::MouseLeave;
    }
    VERIFY_NOT_REACHED();
}

void Internals::perform_actions(Utf16String const& json, GC::Ref<WebIDL::Promise> promise)
{
    auto& settings_object = window().relevant_settings_object();
    auto reject = [&](String const& message) {
        WebIDL::reject_promise(promise, Utf16String::from_utf8(message));
    };
    if (m_actions_running) {
        reject("An action sequence is already running"_string);
        return;
    }
    auto value = JsonValue::from_string(json.to_utf8());
    if (value.is_error()) {
        reject("Invalid action JSON"_string);
        return;
    }
    auto& input_state = WebDriver::get_input_state(*window().navigable()->top_level_traversable());
    WebDriver::ActionsOptions options {
        .is_element_origin = &WebDriver::represents_a_web_element,
        .get_element_origin = &WebDriver::get_web_element_origin,
    };
    auto actions = WebDriver::extract_an_action_sequence(input_state, value.release_value(), options);
    if (actions.is_error()) {
        reject(actions.error().message);
        return;
    }
    let_compositor_take_in_every_rendered_frame(window());
    m_actions_running = true;
    auto executor = WebDriver::dispatch_actions(input_state, actions.release_value(), *window().associated_document().browsing_context(), options,
        GC::create_function(heap(), GC::captures(*this, promise, settings_object), [](auto& self, auto& promise, auto& settings_object, WebDriver::Response response) {
            HTML::TemporaryExecutionContext context { settings_object };
            self.m_actions_running = false;
            self.m_actions_executor = {};
            if (response.is_error())
                WebIDL::reject_promise(promise, Utf16String::from_utf8(response.error().message));
            else
                WebIDL::resolve_promise(promise);
            if (self.m_pending_action_test_result.has_value()) {
                auto text = self.m_pending_action_test_result.release_value();
                self.signal_test_is_done(text);
            }
        }));
    if (m_actions_running)
        m_actions_executor = GC::make_root(executor);
}

String Internals::web_element_reference(DOM::Element& element)
{
    return WebDriver::get_or_create_a_web_element_reference(*window().associated_document().browsing_context(), element);
}

// https://w3c.github.io/webdriver/#release-actions
void Internals::release_actions(GC::Ref<WebIDL::Promise> promise)
{
    auto& settings_object = window().relevant_settings_object();
    if (m_actions_running) {
        WebIDL::reject_promise(promise, "An action sequence is already running"_utf16);
        return;
    }
    GC::Ref top_level_traversable = *window().navigable()->top_level_traversable();
    auto& input_state = WebDriver::get_input_state(top_level_traversable);

    // 6. Let undo actions be input state's input cancel list in reverse order.
    auto undo_actions = input_state.input_cancel_list;
    undo_actions.reverse();

    // 7. Try to dispatch actions with input state, undo actions, current browsing context, and actions options.
    WebDriver::ActionsOptions options;
    options.is_element_origin = [](JsonValue const&) { return false; };
    m_actions_running = true;
    auto executor = WebDriver::dispatch_actions(input_state, { move(undo_actions) }, *window().associated_document().browsing_context(), options,
        GC::create_function(heap(), GC::captures(*this, promise, settings_object, top_level_traversable), [](auto& self, auto& promise, auto& settings_object, auto& top_level_traversable, WebDriver::Response response) {
            HTML::TemporaryExecutionContext context { settings_object };
            self.m_actions_running = false;
            self.m_actions_executor = {};

            // 8. Reset the input state with session and session's current top-level browsing context.
            WebDriver::reset_input_state(top_level_traversable);

            if (response.is_error())
                WebIDL::reject_promise(promise, Utf16String::from_utf8(response.error().message));
            else
                WebIDL::resolve_promise(promise);
            if (self.m_pending_action_test_result.has_value()) {
                auto text = self.m_pending_action_test_result.release_value();
                self.signal_test_is_done(text);
            }
        }));
    if (m_actions_running)
        m_actions_executor = GC::make_root(executor);
}

void Internals::mouse_event_through_ui_process(Bindings::MouseEventThroughUIProcessType type, double x, double y, Bindings::MouseEventThroughUIProcessOptions const& options, GC::Ref<WebIDL::Promise> promise)
{
    auto event = mouse_event_through_ui_process_at(mouse_event_type_from(type), x, y);
    event.button = button_from_unsigned_short(options.button);
    if (options.buttons.has_value())
        event.buttons = static_cast<UIEvents::MouseButton>(*options.buttons);
    else if (event.type == Web::MouseEvent::Type::MouseDown)
        event.buttons = event.button;
    event.modifiers = static_cast<UIEvents::KeyModifier>(options.modifiers);
    event.click_count = options.click_count;
    if (auto const& movement = options.locked_pointer_movement; movement.has_value()) {
        auto device_pixels_per_css_pixel = page().client().device_pixels_per_css_pixel();
        event.locked_pointer_movement = Gfx::FloatPoint { movement->x * device_pixels_per_css_pixel, movement->y * device_pixels_per_css_pixel };
    }
    if (options.pointer.has_value() && (options.pointer->pointer_type == u"pen"sv || options.pointer->pointer_type == u"touch"sv)) {
        auto const& init = *options.pointer;
        PointerProperties properties;
        properties.pointer_id = init.pointer_id;
        properties.pointer_type = init.pointer_type == u"touch"sv ? PointerType::Touch : PointerType::Pen;
        properties.width = init.width;
        properties.height = init.height;
        properties.pressure = init.pressure;
        properties.tangential_pressure = init.tangential_pressure;
        properties.tilt_x = init.tilt_x.value_or(0);
        properties.tilt_y = init.tilt_y.value_or(0);
        properties.twist = init.twist;
        properties.altitude_angle = init.altitude_angle.value_or(AK::Pi<double> / 2);
        properties.azimuth_angle = init.azimuth_angle.value_or(0);
        event.pointer_data = PointerInputData { properties };
    }
    Vector<Web::MouseEvent> events;
    events.append(move(event));
    send_mouse_events_through_ui_process(move(events), promise);
}

void Internals::wheel_through_ui_process(double x, double y, double delta_x, double delta_y, bool precise, Bindings::ScrollGesturePhase phase, Bindings::WheelTicks const& ticks, WebIDL::UnsignedShort modifiers, GC::Ref<WebIDL::Promise> promise)
{
    auto event = mouse_event_through_ui_process_at(Web::MouseEvent::Type::MouseWheel, x, y);
    event.modifiers = static_cast<Web::UIEvents::KeyModifier>(modifiers);
    event.wheel_delta_x = delta_x;
    event.wheel_delta_y = delta_y;
    event.wheel_delta_precision = wheel_delta_precision_from(precise);
    event.wheel_tick_120ths_x = wheel_tick_120ths_from(ticks.x, delta_x, event.wheel_delta_precision);
    event.wheel_tick_120ths_y = wheel_tick_120ths_from(ticks.y, delta_y, event.wheel_delta_precision);
    event.scroll_gesture_phase = scroll_gesture_phase_from(phase);
    Vector<Web::MouseEvent> events;
    events.append(move(event));
    send_mouse_events_through_ui_process(move(events), promise);
}

void Internals::send_key(HTML::HTMLElement& target, Utf16String const& key_name, WebIDL::UnsignedShort modifiers, WebIDL::UnsignedLong repeat_count)
{
    if (repeat_count == 0)
        return;

    auto key_code = UIEvents::key_code_from_string(key_name.utf16_view());
    target.focus();

    for (u32 press = 0; press < repeat_count; ++press)
        page().handle_keydown(key_code, modifiers, 0, press > 0, false);
    page().handle_keyup(key_code, modifiers, 0, false);
}

static void for_each_select_picker_option(Vector<HTML::SelectItem> const& items, auto callback)
{
    for (auto const& item : items) {
        item.visit(
            [&](HTML::SelectItemOption const& option) { callback(option); },
            [&](HTML::SelectItemOptionGroup const& group) {
                for (auto const& option : group.items)
                    callback(option);
            },
            [](HTML::DataListSuggestion const&) { },
            [](HTML::SelectItemSeparator const&) { });
    }
}

String Internals::data_list_suggestions()
{
    StringBuilder builder;
    for (auto const& item : page().select_dropdown_items()) {
        if (!item.has<HTML::DataListSuggestion>())
            continue;
        auto const& suggestion = item.get<HTML::DataListSuggestion>();
        if (!builder.is_empty())
            builder.append(", "sv);
        if (suggestion.highlighted)
            builder.append('*');
        builder.append(suggestion.value);
        if (!suggestion.label.is_empty())
            builder.appendff(" ({})", suggestion.label);
    }
    return builder.to_string_without_validation();
}

void Internals::choose_data_list_suggestion(WebIDL::UnsignedLong index)
{
    auto const& items = page().select_dropdown_items();
    if (index < items.size() && items[index].has<HTML::DataListSuggestion>())
        page().select_dropdown_closed(page().select_dropdown_request_id(), items[index].get<HTML::DataListSuggestion>().id);
}

String Internals::select_picker_items()
{
    StringBuilder builder;
    bool first = true;
    for_each_select_picker_option(page().select_dropdown_items(), [&](HTML::SelectItemOption const& option) {
        if (!exchange(first, false))
            builder.append(" | "sv);
        if (option.selected)
            builder.append('*');
        builder.append(option.label);
    });
    return builder.to_string_without_validation();
}

GC::Ref<Geometry::DOMRect> Internals::last_select_picker_anchor()
{
    auto rect = page().last_select_dropdown_rect();
    return Geometry::DOMRect::create(rect.x().to_double(), rect.y().to_double(), rect.width().to_double(), rect.height().to_double());
}

void Internals::choose_select_picker_item(Utf16String const& label)
{
    Optional<u32> chosen_item_id;
    for_each_select_picker_option(page().select_dropdown_items(), [&](HTML::SelectItemOption const& option) {
        if (!chosen_item_id.has_value() && !option.disabled && option.label == label)
            chosen_item_id = option.id;
    });
    page().select_dropdown_closed(page().select_dropdown_request_id(), chosen_item_id);
}

WebIDL::UnsignedLong Internals::select_picker_item_id(Utf16String const& label)
{
    WebIDL::UnsignedLong item_id = 0;
    for_each_select_picker_option(page().select_dropdown_items(), [&](HTML::SelectItemOption const& option) {
        if (!item_id && option.label == label)
            item_id = option.id;
    });
    return item_id;
}

WebIDL::UnsignedLongLong Internals::speculative_request_count()
{
    return ResourceLoader::speculative_requests_for_testing();
}

WebIDL::UnsignedLongLong Internals::select_picker_request_id()
{
    return page().select_dropdown_request_id();
}

void Internals::complete_select_picker(WebIDL::UnsignedLongLong request_id, WebIDL::UnsignedLong item_id)
{
    page().select_dropdown_closed(request_id, item_id);
}

void Internals::send_key_at_position(HTML::HTMLElement& target, Utf16String const& position_key_name, Utf16String const& character, WebIDL::UnsignedShort modifiers, Utf16String const& unmodified_character)
{
    auto physical_key = UIEvents::key_code_from_string(position_key_name.utf16_view());
    u32 code_point = 0;
    for (auto c : character) {
        code_point = c;
        break;
    }
    auto key_code = UIEvents::code_point_to_key_code(code_point);
    auto unmodified_key = unmodified_character.is_empty() ? UIEvents::KeyCode::Key_Invalid : UIEvents::code_point_to_key_code(unmodified_character.code_unit_at(0));
    // With Ctrl, a letter key types the control character for that letter, as the UI reports it.
    if ((modifiers & UIEvents::Mod_Ctrl) && is_ascii_alpha(code_point))
        code_point = to_ascii_uppercase(code_point) - '@';
    target.focus();

    page().handle_keydown(key_code, modifiers, code_point, false, false, false, {}, false, {}, physical_key, unmodified_key);
    page().handle_keyup(key_code, modifiers, code_point, false, physical_key, unmodified_key);
}

void Internals::paste(HTML::HTMLElement& target, Utf16String const& text)
{
    auto& page = this->page();
    target.focus();

    if (auto navigable = page.hosted_focused_navigable())
        navigable->paste(text);
}

void Internals::copy_selection()
{
    page().client().page_did_request_copy_selection_for_testing();
}

void Internals::cut_selection()
{
    page().client().page_did_request_cut_selection_for_testing();
}

void Internals::paste_from_clipboard()
{
    page().client().page_did_request_paste_from_clipboard_for_testing();
}

void Internals::commit_text()
{
    page().handle_keydown(UIEvents::Key_Return, 0, 0x0d, false, true);
}

UIEvents::MouseButton Internals::button_from_unsigned_short(WebIDL::UnsignedShort button)
{
    switch (button) {
    case BUTTON_MIDDLE:
        return UIEvents::MouseButton::Middle;
    case BUTTON_RIGHT:
        return UIEvents::MouseButton::Secondary;
    default:
        return UIEvents::MouseButton::Primary;
    }
}

void Internals::mouse_down(double x, double y, WebIDL::UnsignedShort click_count, WebIDL::UnsignedShort button, WebIDL::UnsignedShort modifiers, Optional<WebIDL::UnsignedShort> buttons)
{
    auto& page = this->page();
    auto position = page.css_to_device_point({ x, y });
    auto pressed_button = button_from_unsigned_short(button);
    page.handle_mousedown(position, position, pressed_button, buttons.value_or(pressed_button), modifiers, click_count);
}

void Internals::mouse_up(double x, double y, WebIDL::UnsignedShort button, WebIDL::UnsignedShort modifiers, WebIDL::UnsignedShort buttons)
{
    auto& page = this->page();
    auto position = page.css_to_device_point({ x, y });
    page.handle_mouseup(position, position, button_from_unsigned_short(button), buttons, modifiers);
}

void Internals::mouse_move(double x, double y, WebIDL::UnsignedShort modifiers, WebIDL::UnsignedShort buttons)
{
    auto& page = this->page();
    auto position = page.css_to_device_point({ x, y });
    page.handle_mousemove(position, position, buttons, modifiers);
}

void Internals::mouse_leave()
{
    this->page().handle_mouseleave();
}

void Internals::mouse_cancel()
{
    this->page().handle_mousecancel();
}

void Internals::click(double x, double y, WebIDL::UnsignedShort click_count, WebIDL::UnsignedShort button, WebIDL::UnsignedShort modifiers)
{
    click_and_hold(x, y, click_count, button, modifiers);
    mouse_up(x, y, button, modifiers);
}

void Internals::click_and_hold(double x, double y, WebIDL::UnsignedShort click_count, WebIDL::UnsignedShort button, WebIDL::UnsignedShort modifiers)
{
    auto& page = this->page();
    auto position = page.css_to_device_point({ x, y });
    auto mouse_button = button_from_unsigned_short(button);
    page.handle_mousedown(position, position, mouse_button, mouse_button, modifiers, click_count);
}

void Internals::wheel(GC::Ref<WebIDL::Promise> promise, double x, double y, double delta_x, double delta_y, bool precise, Bindings::ScrollGesturePhase phase, Bindings::WheelTicks const& ticks)
{
    auto& page = this->page();
    // The compositor scrolls by the event from the frames it has. Like a user's, the event comes once the page has
    // presented what changed in it.
    for (auto& navigable : page.local_traversable()->hosted_inclusive_descendant_navigables())
        navigable->paint_next_frame_if_needed(DOM::UpdateLayoutReason::EventHandlerHandleMouseWheel);
    let_compositor_take_in_every_rendered_frame(window());

    auto wheel_delta_precision = wheel_delta_precision_from(precise);
    auto scroll_gesture_phase = scroll_gesture_phase_from(phase);
    auto position = page.css_to_device_point({ x, y });
    Optional<AsyncScrollOperation> async_scroll_operation;
    auto wheel_tick_120ths_x = wheel_tick_120ths_from(ticks.x, delta_x, wheel_delta_precision);
    auto wheel_tick_120ths_y = wheel_tick_120ths_from(ticks.y, delta_y, wheel_delta_precision);
    page.handle_mousewheel(position, position, 0, 0, 0, delta_x, delta_y, wheel_tick_120ths_x, wheel_tick_120ths_y, wheel_delta_precision, scroll_gesture_phase, false, &async_scroll_operation);

    if (async_scroll_operation.has_value() && async_scroll_operation->navigable) {
        auto& navigable = *async_scroll_operation->navigable;
        auto navigable_is_gone = navigable.has_been_destroyed() || !HTML::all_local_navigables().contains(navigable);
        HTML::web_navigable_scrolling_wait_for_async_scroll_operation(navigable.scrolling(), async_scroll_operation->operation_id, promise.ptr(), navigable_is_gone);
        return;
    }

    GC::RootVector<GC::Ref<WebIDL::Promise>> scroll_promises;
    for (auto& navigable : HTML::all_local_navigables()) {
        if (&navigable.page() == &page && !navigable.has_been_destroyed())
            HTML::web_navigable_scrolling_wait_for_wheel_scrolls(navigable.scrolling(), &scroll_promises, [](void* receiver, WebIDL::Promise* promise) {
                static_cast<GC::RootVector<GC::Ref<WebIDL::Promise>>*>(receiver)->append(*promise);
            });
    }
    auto& settings_object = window().relevant_settings_object();
    auto resolve = GC::create_function(GC::Heap::the(), GC::captures(settings_object, promise), [](auto& settings_object, auto& promise) {
        HTML::TemporaryExecutionContext execution_context { settings_object };
        WebIDL::resolve_promise(promise);
    });
    WebIDL::wait_for_all(settings_object, scroll_promises, resolve, resolve);
}

void Internals::wheel(double x, double y, double delta_x, double delta_y, bool precise, Bindings::ScrollGesturePhase phase, Bindings::WheelTicks const& ticks, GC::Ref<WebIDL::Promise> promise)
{
    wheel(promise, x, y, delta_x, delta_y, precise, phase, ticks);
}

JsonObject Internals::compositor_scroll_state(GC::Ptr<DOM::Element> scroller)
{
    let_compositor_take_in_every_rendered_frame(window());

    auto& document = window().associated_document();
    Web::AsyncScrollNodeStableID stretched_scroller { .node_id = document.unique_id(), .kind = Web::AsyncScrollNodeKind::Viewport };
    if (scroller) {
        Layout::ForcedReadScope read { document };
        document.update_layout(DOM::UpdateLayoutReason::InternalsHitTest);
        if (auto const* scrolling_box = scroller->layout_node(read)) {
            if (auto scroller_stable_node_id = Painting::async_scroll_node_stable_id(*scrolling_box); scroller_stable_node_id.has_value())
                stretched_scroller = *scroller_stable_node_id;
        }
    }

    String scroll_state;
    if (auto navigable = document.navigable(); navigable && navigable->has_compositor_context())
        scroll_state = navigable->compositor_context().scroll_state_for_testing(stretched_scroller);
    auto report = JsonValue::from_string(scroll_state);
    if (report.is_error() || !report.value().is_object()) {
        String empty_scroll_state;
        Layout::RustFFI::render_state_empty_async_scrolling_state_json(&empty_scroll_state, [](void* receiver, u8 const* bytes, size_t byte_count) {
            *static_cast<String*>(receiver) = MUST(String::from_utf8(StringView { bytes, byte_count }));
        });
        report = JsonValue::from_string(empty_scroll_state);
    }
    return report.release_value().as_object();
}

void Internals::pinch(double x, double y, double scale_delta, WebIDL::UnsignedShort modifiers)
{
    auto& page = this->page();
    auto position = page.css_to_device_point({ x, y });
    page.handle_pinch_event(position, modifiers, scale_delta);
}

void Internals::pinch_through_ui_process(double x, double y, double scale_delta, bool continues_gesture)
{
    let_compositor_take_in_every_rendered_frame(window());

    Web::PinchEvent event;
    event.position = page().css_to_device_point(window().navigable()->to_page_position({ x, y }));
    event.scale_delta = scale_delta;
    event.continues_gesture = continues_gesture;
    page().client().page_did_request_pinch_event_for_testing(window().navigable()->local_root()->id(), event);
}

void Internals::reset_zoom()
{
    if (auto local_root = local_root_of(window()))
        local_root->reset_zoom();
}

Optional<Utf16String> Internals::hovered_link()
{
    auto url = page().hover_link().current();
    if (!url.has_value())
        return {};
    return utf16_string_from_url_ascii(url->serialize());
}

Utf16String Internals::current_cursor()
{
    auto& page = this->page();

    return page.current_cursor().visit(
        [](Gfx::StandardCursor cursor) {
            return Utf16String::from_utf8_without_validation(Gfx::standard_cursor_to_string(cursor));
        },
        [](Gfx::ImageCursor const&) {
            return "Image"_utf16;
        });
}

Optional<Utf16String> Internals::current_cursor_pixel(i32 x, i32 y)
{
    auto cursor = page().current_cursor();
    auto const* image_cursor = cursor.get_pointer<Gfx::ImageCursor>();
    if (!image_cursor || !image_cursor->bitmap.is_valid())
        return {};
    return Utf16String::from_utf8(image_cursor->bitmap.bitmap()->get_pixel(x, y).to_string());
}

// The rect of the drag image over the outermost document of the page, in its CSS pixels, and the color of a pixel of the
// image.
static Optional<CSSPixelRect> drag_image_for_testing(HTML::Window& window, Gfx::IntPoint pixel, Optional<Gfx::Color>& pixel_color)
{
    auto& document = window.associated_document();
    auto navigable = document.navigable();
    if (!navigable || !navigable->has_compositor_context() || !document.page().has_compositor_host())
        return {};
    auto rect = document.page().compositor_host().drag_image_for_testing(navigable->compositor_context().id(), pixel, pixel_color);
    if (!rect.has_value())
        return {};
    auto device_pixels_per_css_pixel = document.page().client().device_pixels_per_css_pixel();
    auto to_css_pixels = [&](float value) { return CSSPixels::nearest_value_for(value / device_pixels_per_css_pixel); };
    return CSSPixelRect { to_css_pixels(rect->x()), to_css_pixels(rect->y()), to_css_pixels(rect->width()), to_css_pixels(rect->height()) };
}

Optional<Utf16String> Internals::drag_image_rect()
{
    Optional<Gfx::Color> pixel_color;
    auto rect = drag_image_for_testing(window(), {}, pixel_color);
    if (!rect.has_value())
        return {};
    return Utf16String::formatted("{}", *rect);
}

Optional<Utf16String> Internals::drag_image_pixel(i32 x, i32 y)
{
    Optional<Gfx::Color> pixel_color;
    if (!drag_image_for_testing(window(), { x, y }, pixel_color).has_value() || !pixel_color.has_value())
        return {};
    return Utf16String::from_utf8(pixel_color->to_string());
}

Utf16String Internals::theme_color()
{
    auto& document = window().associated_document();
    Layout::ForcedReadScope read { document };
    return Utf16String::from_utf8(document.theme_color(read).to_string());
}

Utf16String Internals::selected_text_for_clipboard()
{
    if (auto navigable = page().hosted_focused_navigable())
        return navigable->selected_text();
    return {};
}

void Internals::find_in_page(Utf16String const& query, bool highlight_all, bool case_sensitive, bool dim_page)
{
    page().find_in_page({
        .string = query,
        .case_sensitivity = case_sensitive ? CaseSensitivity::CaseSensitive : CaseSensitivity::CaseInsensitive,
        .highlight_all_matches = highlight_all,
        .dim_page = dim_page,
    });
}

void Internals::find_in_page_next_match()
{
    page().find_in_page_next_match();
}

void Internals::find_in_page_end()
{
    page().find_in_page_end();
}

bool Internals::is_dimmed_for_find_in_page()
{
    return page().is_dimmed_for_find_in_page(window().associated_document());
}

WebIDL::ExceptionOr<void> Internals::set_clipboard_file(Utf16String const& name, Utf16String const& mime_type, Utf16String const& data)
{
    auto mime_type_utf8 = mime_type.to_utf8_but_should_be_ported_to_utf16();
    auto data_utf8 = data.to_utf8_but_should_be_ported_to_utf16();

    HTML::SelectedFile file { name, MUST(ByteBuffer::copy(data_utf8.bytes())) };
    Clipboard::SystemClipboardRepresentation item { move(mime_type_utf8), move(file) };

    // NB: This stands in for another application writing to the clipboard, so no origin wrote it.
    page().client().page_did_insert_clipboard_item({ { move(item) } }, "unspecified"sv, {});
    return {};
}

void Internals::set_clipboard_text(Utf16String const& text)
{
    Clipboard::SystemClipboardRepresentation item { "text/plain"_string, MUST(text.utf16_view().to_byte_string()) };
    page().client().page_did_insert_clipboard_item({ { move(item) } }, "unspecified"sv, {});
}

Optional<Utf16String> Internals::generate_text_fragment_url(DOM::Range& range, Utf16String const& current_url)
{
    auto url = DOMURL::parse(current_url.utf16_view());
    if (!url.has_value())
        return {};
    auto generated_url = window().associated_document().generate_text_fragment_url(range, *url);
    if (!generated_url.has_value())
        return {};
    return Utf16String::from_utf8(generated_url->serialize());
}

Optional<Vector<String>> Internals::complete_console_input(Utf16String const& input)
{
    auto completion = HTML::complete_console_input(HTML::relevant_settings_object(window()), input.to_utf8_but_should_be_ported_to_utf16());
    if (!completion.has_value())
        return {};
    return move(completion->matches);
}

void Internals::set_marked_text_from_input_method(Utf16String const& text)
{
    if (auto navigable = page().hosted_focused_navigable())
        navigable->set_marked_text_from_input_method(text);
}

void Internals::commit_text_from_input_method(Utf16String const& text, WebIDL::Long replacement_start, WebIDL::Long replacement_length)
{
    if (auto navigable = page().hosted_focused_navigable())
        navigable->commit_text_from_input_method(text, replacement_start, replacement_length);
}

void Internals::unmark_text_from_input_method()
{
    if (auto navigable = page().hosted_focused_navigable())
        navigable->unmark_text_from_input_method();
}

GC::Ptr<Geometry::DOMRect> Internals::current_caret_rect()
{
    auto& active_document = window().associated_document();
    auto rect = active_document.current_caret_rect();
    if (!rect.has_value())
        return nullptr;
    return Geometry::DOMRect::create(static_cast<double>(rect->x()), static_cast<double>(rect->y()), static_cast<double>(rect->width()), static_cast<double>(rect->height()));
}

WebIDL::ExceptionOr<bool> Internals::dispatch_user_activated_event(DOM::EventTarget& target, DOM::Event& event)
{
    event.set_is_trusted(true);
    return target.dispatch_event(event);
}

void Internals::set_navigator_compatibility_mode(Bindings::InternalsNavigatorCompatibilityMode mode)
{
    switch (mode) {
    case Bindings::InternalsNavigatorCompatibilityMode::Chrome:
        ResourceLoader::the().set_navigator_compatibility_mode(NavigatorCompatibilityMode::Chrome);
        break;
    case Bindings::InternalsNavigatorCompatibilityMode::Gecko:
        ResourceLoader::the().set_navigator_compatibility_mode(NavigatorCompatibilityMode::Gecko);
        break;
    case Bindings::InternalsNavigatorCompatibilityMode::Webkit:
        ResourceLoader::the().set_navigator_compatibility_mode(NavigatorCompatibilityMode::WebKit);
        break;
    }
}

void Internals::spoof_current_url(Utf16String const& url_string)
{
    auto url = DOMURL::parse(url_string.utf16_view());

    VERIFY(url.has_value());

    auto origin = url->origin();

    auto& window = this->window();
    window.associated_document().set_url(url.value());
    window.associated_document().set_origin(origin);
    HTML::relevant_settings_object(window.associated_document()).creation_url = url.release_value();
    page().client().page_did_spoof_document_origin_for_testing(window.associated_document().relevant_settings_object(), origin);
}

void Internals::spoof_current_origin_in_this_process(Utf16String const& url_string)
{
    auto url = DOMURL::parse(url_string.utf16_view());
    VERIFY(url.has_value());
    window().associated_document().set_origin(url->origin());
}

void Internals::spoof_current_url_in_this_process(Utf16String const& url_string)
{
    auto url = DOMURL::parse(url_string.utf16_view());
    VERIFY(url.has_value());
    window().associated_document().set_url(url.release_value());
}

void Internals::load_url(Utf16String const& url_string)
{
    auto url = DOMURL::parse(url_string.utf16_view());

    VERIFY(url.has_value());

    auto local_root = local_root_of(window());
    if (!local_root)
        return;

    Core::deferred_invoke([local_root = GC::make_root(*local_root), url = url.release_value()] {
        (void)local_root->navigate({ .url = url,
            .history_handling = Web::Bindings::NavigationHistoryBehavior::Auto,
            .user_involvement = HTML::UserNavigationInvolvement::BrowserUI });
    });
}

// Defined in Bindings/Rust/src/internals/internal_animation_timeline.rs.
extern "C" void* web_internal_animation_timeline_create(DOM::Document*);

GC::Ref<InternalAnimationTimeline> Internals::create_internal_animation_timeline()
{
    auto* cell = web_internal_animation_timeline_create(&window().associated_document());
    return static_cast<InternalAnimationTimeline&>(*static_cast<Bindings::RustInterfaceCell*>(cell));
}

WebIDL::ExceptionOr<void> Internals::simulate_drag_start(double x, double y, Utf16String const& name, Utf16String const& contents)
{
    auto contents_utf8 = MUST(contents.utf16_view().to_utf8());

    Vector<HTML::SelectedFile> files;
    files.empend(name, MUST(ByteBuffer::copy(contents_utf8.bytes())));

    auto& page = this->page();

    auto position = page.css_to_device_point({ x, y });
    page.handle_drag_and_drop_event(DragEvent::Type::DragStart, position, position, UIEvents::MouseButton::Primary, 0, 0, move(files));
    return {};
}

void Internals::simulate_drag_move(double x, double y)
{
    auto& page = this->page();

    auto position = page.css_to_device_point({ x, y });
    page.handle_drag_and_drop_event(DragEvent::Type::DragMove, position, position, UIEvents::MouseButton::Primary, 0, 0, {});
}

void Internals::simulate_drop(double x, double y)
{
    auto& page = this->page();

    auto position = page.css_to_device_point({ x, y });
    page.handle_drag_and_drop_event(DragEvent::Type::Drop, position, position, UIEvents::MouseButton::Primary, 0, 0, {});
}

void Internals::clear_storage_for_testing(Utf16String const& type)
{
    auto storage_endpoint = StorageAPI::StorageEndpointType::LocalStorage;
    if (type == "session"_utf16)
        storage_endpoint = StorageAPI::StorageEndpointType::SessionStorage;
    else if (type == "media-device-id"_utf16)
        storage_endpoint = StorageAPI::StorageEndpointType::MediaDeviceIdSalt;
    page().client().page_did_request_clear_storage_for_testing(storage_endpoint, window().associated_document().relevant_settings_object());
}

void Internals::expire_cookies_with_time_offset(WebIDL::LongLong seconds)
{
    page().client().page_did_expire_cookies_with_time_offset(AK::Duration::from_seconds(seconds));
}

GC::Ref<WebIDL::Promise> Internals::delete_all_cookies()
{
    auto promise = WebIDL::create_promise_for(window());
    auto const& document = window().associated_document();

    page().client().page_did_delete_all_cookies(document.url(), promise);
    return promise;
}

WebIDL::ExceptionOr<bool> Internals::has_cookie_for_url(Utf16String const& url, String const& name, String const& value)
{
    auto parsed_url = URL::Parser::basic_parse(url.utf16_view());
    if (!parsed_url.has_value())
        return WebIDL::SimpleException { .type = WebIDL::SimpleExceptionType::TypeError, .message = Utf16String::formatted("Invalid URL: '{}'", url) };

    // NB: Look at both the first-party cookies of the URL, as its top-level documents see them, and the cookies of the
    //     URL under this document's top-level site, as its cross-site frames see them.
    auto has_cookie = [&](Optional<HTTP::Cookie::PartitionContext> const& partition_context) {
        auto cookies = page().client().page_did_request_all_cookies_webdriver(parsed_url.value(), partition_context);
        return any_of(cookies, [&](auto const& cookie) {
            return cookie.name == name && cookie.value == value;
        });
    };
    if (has_cookie({}))
        return true;

    auto partition_key = Fetch::Fetching::determine_the_network_partition_key(window().associated_document().relevant_settings_object());
    return partition_key.has_value() && has_cookie(HTTP::Cookie::PartitionContext { partition_key->top_level_site, partition_key->has_cross_site_ancestor });
}

bool Internals::set_http_memory_cache_enabled(bool enabled)
{
    auto was_enabled = Web::Fetch::Fetching::http_memory_cache_enabled();
    Web::Fetch::Fetching::set_http_memory_cache_enabled(enabled);
    return was_enabled;
}

static CSS::CascadeOrigin cascade_origin_from_internals(Bindings::InternalsCSSOrigin origin)
{
    return origin == Bindings::InternalsCSSOrigin::User ? CSS::CascadeOrigin::User : CSS::CascadeOrigin::Author;
}

WebIDL::UnsignedLongLong Internals::insert_css(Utf16String const& css, Bindings::InternalsCSSOrigin origin)
{
    return window().associated_document().style_scope().add_injected_style_sheet(css, cascade_origin_from_internals(origin));
}

bool Internals::remove_css(Utf16String const& css, Bindings::InternalsCSSOrigin origin)
{
    return window().associated_document().style_scope().remove_injected_style_sheets(css, cascade_origin_from_internals(origin));
}

bool Internals::remove_css_by_handle(WebIDL::UnsignedLongLong handle)
{
    return window().associated_document().style_scope().remove_injected_style_sheet(handle);
}

bool Internals::compiled_script_cache_contains(Utf16String const& url)
{
    auto parsed_url = DOMURL::parse(url);
    if (!parsed_url.has_value())
        return false;

    auto key = Fetch::Fetching::determine_the_network_partition_key(window().associated_document().relevant_settings_object());
    auto partition = key.has_value() ? key->disk_cache_partition() : OptionalNone {};
    if (!partition.has_value())
        return false;

    HTML::ScriptCompilation::CacheKey cache_key {
        .partition = partition.release_value(),
        .url_without_fragment = Utf16String::from_utf8(HTTP::serialize_url_for_cache_storage(*parsed_url)),
    };
    return HTML::ScriptCompilation::cache_contains(cache_key, HTML::ScriptCompilation::Type::ClassicScript, 1);
}

bool Internals::set_disk_cache_enabled_for_navigations(bool enabled)
{
    auto was_enabled = Web::Fetch::Fetching::disk_cache_enabled_for_navigations_for_testing();
    Web::Fetch::Fetching::set_disk_cache_enabled_for_navigations_for_testing(enabled);
    page().client().page_did_set_disk_cache_enabled_for_navigations_for_testing(enabled);
    return was_enabled;
}

void Internals::simulate_request_server_connection_loss()
{
    Vector<Optional<Utf16String>> top_level_sites { OptionalNone {} };
    for (auto& top_level_site : ResourceLoader::the().top_level_sites())
        top_level_sites.append(move(top_level_site));

    for (auto const& top_level_site : top_level_sites) {
        auto disconnected_client = ResourceLoader::the().take_client_for_testing(top_level_site);
        if (!disconnected_client)
            continue;
        auto request_server_died_callback = move(disconnected_client->on_request_server_died);
        disconnected_client = nullptr;

        // Replace the connection synchronously so resource loading can continue.
        page().client().page_did_lose_request_server_connection(top_level_site);

        // Exercise reconnection before the deferred connection-loss callback runs.
        if (request_server_died_callback)
            request_server_died_callback();
    }
}

void Internals::simulate_worker_request_server_connection_loss()
{
    page().client().page_did_simulate_worker_request_server_connection_loss();
}

void Internals::terminate_service_worker(GC::Ref<ServiceWorker::ServiceWorker> worker)
{
    page().client().page_did_request_service_worker_termination_for_testing(ServiceWorker::service_worker_id(worker), false);
}

void Internals::kill_service_worker_process(GC::Ref<ServiceWorker::ServiceWorker> worker)
{
    page().client().page_did_request_service_worker_termination_for_testing(ServiceWorker::service_worker_id(worker), true);
}

void Internals::reload_stored_service_worker_registrations()
{
    page().client().page_did_request_reload_of_stored_service_worker_registrations_for_testing();
}

WebIDL::ExceptionOr<void> Internals::send_bad_ipc_message_for_testing(Utf16String const& kind)
{
    auto kind_utf8 = MUST(kind.utf16_view().to_utf8());
    if (kind_utf8 != "cookie-request-unknown-page-id"sv)
        return WebIDL::SimpleException { .type = WebIDL::SimpleExceptionType::TypeError, .message = Utf16String::formatted("Unknown bad IPC message kind: '{}'", kind) };

    page().client().send_bad_ipc_message_for_testing(kind_utf8, window().associated_document().url());
    return {};
}

WebIDL::ExceptionOr<void> Internals::set_content_blockers(Utf16String const& patterns_source)
{
    Utf16StringBuilder patterns_builder;

    patterns_source.for_each_split_view('\n', SplitBehavior::Nothing, [&](Utf16View line) {
        if (line.ends_with('\r'))
            line = line.substring_view(0, line.length_in_code_units() - 1);
        if (line.is_empty())
            return IterationDecision::Continue;

        patterns_builder.append(line);
        patterns_builder.append("\n"_utf16);
        return IterationDecision::Continue;
    });
    auto patterns = patterns_builder.to_string();
    auto patterns_utf8 = MUST(patterns.utf16_view().to_utf8());

    auto& blocker = ContentBlocker::the();
    auto had_cosmetic_rules = blocker.has_cosmetic_rules();
    auto result = blocker.set_rules_from_bytes(patterns_utf8.bytes());
    if (result.is_error())
        return WebIDL::OperationError::create(Utf16String::formatted("Could not set content blockers: {}", result.error()));

    if (had_cosmetic_rules || blocker.has_cosmetic_rules())
        page().invalidate_user_style();

    return {};
}

WebIDL::ExceptionOr<void> Internals::set_site_compatibility_data(Utf16String const& source)
{
    auto source_utf8 = MUST(source.utf16_view().to_utf8());
    auto json = JsonValue::from_string(source_utf8);
    if (json.is_error())
        return WebIDL::OperationError::create("Could not parse site compatibility data"_utf16);

    auto data = SiteCompatibilityData::from_json(json.value());
    if (data.is_error())
        return WebIDL::OperationError::create(Utf16String::formatted("Could not set site compatibility data: {}", data.error()));

    Web::set_site_compatibility_data(data.release_value());
    page().client().page_did_set_site_compatibility_data_for_testing(json.value());
    page().invalidate_user_style();
    return {};
}

void Internals::set_content_blocking_enabled(bool enabled)
{
    page().set_content_blocking_policy(enabled, {});
}

void Internals::begin_layout_trace(Bindings::LayoutTraceOptions const& options)
{
    // A script reads the render state, which waits for a frame in flight.
    Layout::ForcedReadScope read { window().associated_document() };
    Layout::RustFFI::render_state_begin_layout_trace(window().associated_document().layout_node_arena().host(), [](Layout::RustFFI::DocumentHost const* host, Layout::BegunRead const* read, Compositing::RustFFI::NodeSlotId slot, void* sink, void (*append)(void*, u8 const*, size_t)) {
            auto const& node = *static_cast<Layout::Node const*>(Layout::RustFFI::render_state_node_shell_if_live(host, read, slot));
            DOM::RustFFI::rust_layout_row_describe(&node.document(), host, read, slot, sink, append); }, options.tree_builds);
}

void Internals::update_layout_for_testing()
{
    window().associated_document().update_layout(DOM::UpdateLayoutReason::InternalsLayoutTest);
}

Utf16String Internals::take_visual_context_trace()
{
    auto& document = window().associated_document();
    // A script reads the render state, which waits for a frame in flight.
    Layout::ForcedReadScope read { document };
    struct Context {
        GC::Ref<CSS::StyleComputer> style_computer;
        Utf16StringBuilder builder;
    } context { document.style_computer(), {} };
    Layout::RustFFI::render_state_take_visual_context_trace(document.layout_node_arena().host(), read, &context,
        [](void* raw_context, bool indented, u32 element, u8 const* name, size_t name_length, u8 const* text, size_t text_length) {
            auto& context = *static_cast<Context*>(raw_context);
            if (indented)
                context.builder.append_ascii("  "sv);
            GC::Ptr<DOM::Element> dom_element;
            if (element)
                dom_element = context.style_computer->element_for_style_node(CSS::StyleNodeID { element });
            if (dom_element)
                context.builder.appendff("{}", dom_element->debug_description());
            else
                context.builder.append_ascii(StringView { name, name_length });
            context.builder.append_ascii(StringView { text, text_length });
            context.builder.append_ascii('\n');
        });
    return context.builder.to_string();
}

void Internals::update_visual_contexts_for_testing()
{
    auto& document = window().associated_document();
    Layout::ForcedReadScope read { document };
    document.update_layout(DOM::UpdateLayoutReason::Debugging);
    Layout::RustFFI::render_state_prepare_paint_properties(document.layout_node_arena().host(), read);
}

u64 Internals::describe_owners_of_visual_context_nodes()
{
    return Painting::describe_owners_of_visual_context_nodes(window().associated_document(), {}, {}).structural_epoch;
}

void Internals::begin_input_trace()
{
    page().input_trace().begin();
    if (auto* compositor_context = compositor_context_routing_input_for(window()))
        compositor_context->begin_input_trace_for_testing();
}

static Vector<InputTraceRecord> take_input_trace_records(HTML::Window& window)
{
    Vector<InputTraceRecord> records;
    if (auto* compositor_context = compositor_context_routing_input_for(window))
        records.extend(compositor_context->take_input_trace_for_testing());
    records.extend(window.page().input_trace().take());

    // The compositor sees each input event from the UI before this process does. Events in UI order, and within
    // an event the compositor's records first, read as the way the event went. Input that did not come from the UI
    // goes last.
    auto ui_order = [](InputTraceRecord const& record) {
        return record.input_event_id == 0 ? NumericLimits<u64>::max() : record.input_event_id;
    };
    insertion_sort(records, [&](auto const& a, auto const& b) { return ui_order(a) < ui_order(b); });
    return records;
}

static Gfx::FloatPoint device_position_as_float_point(DevicePixelPoint position)
{
    return { static_cast<float>(position.x().value()), static_cast<float>(position.y().value()) };
}

// A scroller as the input hooks describe it: the document for its viewport, or the element whose box scrolls, with the
// pseudo-element that generated the box, if any. The unique ID of a node stands for the node.
static void set_scroller_properties(JsonObject& object, Optional<AsyncScrollNodeStableID> scroller)
{
    if (scroller.has_value())
        object.set("scroller"sv, scroller->node_id.value());
    else
        object.set("scroller"sv, JsonValue {});
    if (scroller.has_value() && scroller->kind == AsyncScrollNodeKind::PseudoElement)
        object.set("scrollerPseudoElement"sv, CSS::pseudo_element_name(static_cast<CSS::PseudoElement>(scroller->pseudo_element_type)));
}

static JsonValue node_id_or_null(Optional<UniqueNodeID> node_id)
{
    if (!node_id.has_value())
        return {};
    return node_id->value();
}

JsonArray Internals::take_input_trace()
{
    auto records = take_input_trace_records(window());
    JsonArray array;
    for (auto const& record : records) {
        JsonObject object;
        object.set("id"sv, record.input_event_id);
        object.set("stage"sv, input_trace_stage_name(record.stage));
        object.set("decision"sv, input_routing_decision_name(record.decision));
        set_scroller_properties(object, record.scroller);
        object.set("target"sv, node_id_or_null(record.dom_target));
        array.must_append(move(object));
    }
    return array;
}

JsonObject Internals::first_wheel_step_route_report(Compositing::FirstWheelStepRouteForTesting const& result)
{
    JsonObject object;
    object.set("decision"sv, input_routing_decision_name(result.route.decision));
    set_scroller_properties(object, result.route.scroller);
    object.set("document"sv, node_id_or_null(result.document_id));
    return object;
}

JsonObject Internals::compositor_wheel_target_at(double x, double y, double delta_x, double delta_y)
{
    let_compositor_take_in_every_rendered_frame(window());
    Optional<Compositing::FirstWheelStepRouteForTesting> result;
    if (auto* compositor_context = compositor_context_routing_input_for(window())) {
        auto position = page().css_to_device_point(window().navigable()->to_page_position({ x, y }));
        result = compositor_context->route_first_wheel_step_for_testing(device_position_as_float_point(position), { static_cast<float>(delta_x), static_cast<float>(delta_y) });
    }
    return first_wheel_step_route_report(result.value_or({ .route = { InputRoutingDecision::NoAnswerFromCompositor }, .document_id = {} }));
}

JsonObject Internals::recorded_display_list_wheel_target_at(double x, double y, double delta_x, double delta_y)
{
    // A script reads the render state, which waits for a frame in flight.
    Layout::ForcedReadScope read { window().associated_document() };
    auto& document = window().associated_document();
    auto position = device_position_as_float_point(page().css_to_device_point({ x, y }));
    Layout::RustFFI::FfiRecordedFirstWheelStepRoute route {};
    if (!Layout::RustFFI::render_state_recorded_route_first_wheel_step(document.layout_node_arena().host(), document.wheel_event_listener_state_generation(), position, { static_cast<float>(delta_x), static_cast<float>(delta_y) }, &route))
        return first_wheel_step_route_report({ .route = { InputRoutingDecision::NoAsyncScrollingState }, .document_id = {} });
    Compositing::FirstWheelStepRouteForTesting result { .route = { static_cast<InputRoutingDecision>(route.decision) }, .document_id = {} };
    if (route.has_scroller) {
        result.route.scroller = Web::AsyncScrollNodeStableID {
            .node_id = Web::UniqueNodeID { route.scroller_node_id },
            .kind = static_cast<Web::AsyncScrollNodeKind>(route.scroller_kind),
            .pseudo_element_type = route.scroller_pseudo_element_type,
        };
    }
    if (route.has_document_id)
        result.document_id = Web::UniqueNodeID { route.document_id };
    return first_wheel_step_route_report(result);
}

bool Internals::recorded_display_list_blocks_wheel_event_at(double x, double y)
{
    // A script reads the render state, which waits for a frame in flight.
    Layout::ForcedReadScope read { window().associated_document() };
    auto& document = window().associated_document();
    auto position = device_position_as_float_point(page().css_to_device_point({ x, y }));
    return Layout::RustFFI::render_state_recorded_blocks_wheel_event_at(document.layout_node_arena().host(), position);
}

void Internals::record_display_list_for_testing(bool paint_overlay, bool cold, bool finest_runs)
{
    auto& document = window().associated_document();
    Layout::ForcedReadScope read { document };
    document.update_layout(DOM::UpdateLayoutReason::InternalsHitTest);
    if (!document.navigable() || !document.has_committed_viewport_box())
        return;
    // A recording against a visual context tree built fresh copies nothing from the published one.
    if (cold)
        document.schedule_full_accumulated_visual_context_rebuild(Layout::RustFFI::VisualContextUpdateScope::FreshTree);
    (void)document.record_display_list(read, HTML::PaintConfig { .paint_overlay = paint_overlay, .records_in_finest_runs = finest_runs }, Painting::PaintCommandCacheMode::ReadWrite);
}

namespace {

// Plays the frames of a media file over and over, at the pace they were recorded at, to the tracks of a source.
struct EncodedVideoFilePlayer final : public RefCounted<EncodedVideoFilePlayer> {
    Vector<MediaClient::DemuxedVideoFrame> frames;
    size_t next_frame_index { 0 };
    // NB: The source's tracks keep the source alive, and it keeps the player alive.
    WeakPtr<MediaCapture::EncodedVideoSource> source;
    RefPtr<Core::Timer> timer;

    void deliver_next_frame()
    {
        auto strong_source = source.strong_ref();
        if (!strong_source || !strong_source->has_tracks()) {
            timer->stop();
            return;
        }
        auto const& frame = frames[next_frame_index];
        next_frame_index = (next_frame_index + 1) % frames.size();
        strong_source->deliver({
            .codec_id = frame.codec_id,
            .is_key_frame = frame.is_keyframe,
            .captured_at = MonotonicTime::now(),
            .data = frame.data.span(),
        });
        timer->restart(frame.duration);
    }
};

}

WebIDL::ExceptionOr<GC::Ref<MediaCapture::MediaStreamTrack>> Internals::create_encoded_video_track(ErrorOr<ByteBuffer> media)
{
    static constexpr AK::Duration DEFAULT_FRAME_DURATION = AK::Duration::from_milliseconds(33);

    auto invalid_media = [] {
        return WebIDL::SimpleException { WebIDL::SimpleExceptionType::TypeError, "The media has no video track that can be read"_utf16 };
    };

    if (media.is_error())
        return invalid_media();

    auto client = MediaClient::Client::acquire();
    if (client.is_error())
        return invalid_media();
    auto frames = client.value()->demux_video_frames(media.value());
    if (!frames.has_value())
        return invalid_media();

    auto player = adopt_ref(*new EncodedVideoFilePlayer);
    player->frames = frames.release_value();
    for (auto& frame : player->frames) {
        if (frame.duration <= AK::Duration::zero())
            frame.duration = DEFAULT_FRAME_DURATION;
    }
    if (player->frames.is_empty() || !player->frames.first().is_keyframe)
        return invalid_media();

    // Whatever starts playing the track, or a clone of it, gets the frames from a key frame on.
    auto source = MediaCapture::EncodedVideoSource::create([player] {
        while (!player->frames[player->next_frame_index].is_keyframe)
            player->next_frame_index = (player->next_frame_index + 1) % player->frames.size();
    });
    player->source = source;
    auto track = MediaCapture::MediaStreamTrack::create(Bindings::MediaStreamTrackKind::Video, "Encoded video for testing"_utf16);
    track->set_encoded_video_source(source);
    player->timer = Core::Timer::create_single_shot(player->frames.first().duration, [player = player.ptr()] {
        player->deliver_next_frame();
    });
    player->timer->start();
    return track;
}

void Internals::set_autoplay_policy(Utf16String const& policy)
{
    if (auto parsed = HTML::autoplay_policy_from_string(policy.utf16_view()); parsed.has_value())
        HTML::AutoplaySettings::the().set_policy(*parsed, {});
}

// NOLINTNEXTLINE(readability-convert-member-functions-to-static
Utf16String Internals::get_computed_role(DOM::Element& element)
{
    if (auto role = element.role_or_default(); role.has_value())
        return ARIA::role_name(role.value());
    return Utf16String {};
}

Utf16String Internals::get_computed_label(DOM::Element& element)
{
    auto& active_document = window().associated_document();
    return MUST(element.accessible_name(active_document));
}

Utf16String Internals::get_computed_aria_level(DOM::Element& element)
{
    // NB: This is how the aria-level state serializes: its integer value, or the empty string when it has none.
    auto aria_level = element.aria_level_or_default_semantics();
    if (!aria_level.has_value())
        return {};
    if (auto level = aria_level->to_number<i32>(); level.has_value())
        return Utf16String::number(*level);
    return {};
}

void Internals::set_accessibility_focus_target(DOM::Element& element)
{
    element.document().set_accessibility_focus_target(&element);
}

// Makes the page report accessibility tree changes as it does once an assistive technology has asked for the tree.
void Internals::set_accessibility_interested()
{
    page().set_accessibility_interested(true);
}

void Internals::set_listen_for_dom_mutations()
{
    page().set_listen_for_dom_mutations(true);
}

u16 Internals::get_echo_server_port()
{
    return s_echo_server_port;
}

void Internals::set_echo_server_port(u16 const port)
{
    s_echo_server_port = port;
}

u16 Internals::get_https_echo_server_port()
{
    return s_https_echo_server_port;
}

void Internals::set_https_echo_server_port(u16 const port)
{
    s_https_echo_server_port = port;
}

WebIDL::ExceptionOr<void> Internals::set_hsts_policy(Utf16String const& domain, u64 max_age, bool include_sub_domains)
{
    auto domain_utf8 = MUST(domain.utf16_view().to_utf8());

    // NB: Clamp to i64::max so AK::Duration::from_seconds cannot overflow, mirroring the HSTS header parser.
    auto clamped_seconds = AK::min<u64>(max_age, NumericLimits<i64>::max());
    page().client().page_did_store_hsts_policy_for_testing(domain_utf8, HTTP::HSTS::ParsedHSTSPolicy {
                                                                            AK::Duration::from_seconds(static_cast<i64>(clamped_seconds)),
                                                                            include_sub_domains,
                                                                        });
    return {};
}

WebIDL::ExceptionOr<void> Internals::ingest_hsts_header(Utf16String const& url, Utf16String const& header_value)
{
    auto url_utf8 = MUST(url.utf16_view().to_utf8());
    auto parsed_url = URL::Parser::basic_parse(url_utf8);
    if (!parsed_url.has_value())
        return {};

    // https://www.rfc-editor.org/rfc/rfc6797#section-8.1
    // If the substring matching the host production from the Request-URI (of the message to which the host responded)
    // syntactically matches the IP-literal or IPv4address productions from Section 3.2.2 of [RFC3986], then the UA
    // MUST NOT note this host as a Known HSTS Host.
    if (!parsed_url->host().has_value() || !parsed_url->host()->is_domain())
        return {};

    auto header_value_utf8 = MUST(header_value.utf16_view().to_utf8());
    auto parsed_policy = HTTP::HSTS::parse_header(header_value_utf8);
    if (!parsed_policy.has_value())
        return {};

    page().client().page_did_store_hsts_policy_for_testing(parsed_url->host()->get<String>(), parsed_policy.value());
    return {};
}

GC::Ref<WebIDL::Promise> Internals::is_known_hsts_host(Utf16String const& domain)
{
    auto& settings_object = window().relevant_settings_object();
    auto promise = WebIDL::create_promise_for(window());
    auto domain_utf8 = domain.to_utf8();
    if (ResourceLoader::is_preloaded_hsts_host(domain_utf8)) {
        WebIDL::resolve_promise_with_boolean(promise, true);
        return promise;
    }

    auto network_isolation_key = Fetch::Fetching::determine_the_network_partition_key(window().associated_document().relevant_settings_object());
    ResourceLoader::the().look_up_known_hsts_host(network_isolation_key, domain_utf8, [settings_object = GC::make_root(settings_object), promise = GC::make_root(promise)](bool is_known_hsts_host) {
        HTML::TemporaryExecutionContext execution_context { *settings_object };
        WebIDL::resolve_promise_with_boolean(*promise, is_known_hsts_host);
    });
    return promise;
}

void Internals::set_browser_zoom(double factor)
{
    page().client().page_did_set_browser_zoom(factor);
}

void Internals::set_device_pixel_ratio(double ratio)
{
    page().client().page_did_set_device_pixel_ratio_for_testing(ratio);
}

void Internals::resize_window(i32 width, i32 height)
{
    page().client().page_did_request_resize_window({ width, height }, 0);
}

bool Internals::headless()
{
    return page().client().is_headless();
}

bool Internals::needs_repaint()
{
    Layout::ForcedReadScope read { window().associated_document() };
    window().associated_document().update_highlight_states_if_needed(read);
    auto local_root = local_root_of(window());
    return local_root && local_root->needs_repaint();
}

// Defined in Bindings/Rust/src/html/animation_frame_callbacks.rs.
extern "C" bool web_html_global_scope_has_animation_frame_callbacks(DOM::EventTarget&);

bool Internals::has_animation_frame_callbacks()
{
    return web_html_global_scope_has_animation_frame_callbacks(window());
}

bool Internals::needs_display_list_record()
{
    Layout::ForcedReadScope read { window().associated_document() };
    window().associated_document().update_highlight_states_if_needed(read);
    auto local_root = local_root_of(window());
    return local_root && local_root->needs_to_record_display_list();
}

bool Internals::screen_wake_lock_active()
{
    return page().is_screen_wake_lock_active();
}

Utf16String Internals::picture_in_picture_window_state()
{
    auto const& controller = page().picture_in_picture_controller();
    if (controller.is_waiting_for_window_to_open())
        return "opening"_utf16;
    if (controller.has_open_window())
        return "open"_utf16;
    return "none"_utf16;
}

static Utf16String dump_string_to_utf16(String const& string)
{
    return Utf16String::from_utf8_without_validation(string.bytes_as_string_view());
}

Utf16String Internals::dump_display_list(Bindings::DisplayListDumpOptions const& options)
{
    return window().associated_document().dump_display_list({
        .owners = options.owners,
        .text = options.text,
        .fonts = options.fonts,
        .record_ids = options.record_ids,
        .chunks = options.chunks,
        .raw_node_indices = options.raw_node_indices,
        .jsonl = options.format == Bindings::DisplayListDumpFormat::Jsonl,
    });
}

Utf16String Internals::dump_display_list_changes(Bindings::DisplayListDumpOptions const& options)
{
    auto& document = window().associated_document();
    auto jsonl = document.dump_display_list({ .raw_node_indices = options.raw_node_indices, .jsonl = true }).to_utf8();
    Optional<StringView> previous_jsonl;
    if (m_display_list_dump_for_changes.has_value() && m_display_list_dump_for_changes->document_id == document.unique_id())
        previous_jsonl = m_display_list_dump_for_changes->jsonl;
    auto changes = Painting::display_list_dump_changes(previous_jsonl, jsonl);
    m_display_list_dump_for_changes = DisplayListDumpForChanges { document.unique_id(), move(jsonl) };
    return changes;
}

Utf16String Internals::dump_accessibility_tree()
{
    return window().associated_document().dump_accessibility_tree_as_json();
}

String Internals::accessibility_character_offsets(GC::Ref<DOM::Node> node)
{
    auto& document = node->document();
    document.update_layout(DOM::UpdateLayoutReason::InspectAccessibilityTree);
    auto node_id = static_cast<i64>(node->unique_id().value());
    StringBuilder builder;
    for (auto const& node_data : document.build_accessibility_node_data()) {
        if (node_data.id != node_id)
            continue;
        auto const& geometry = *node_data.text_geometry;
        for (size_t i = 0; i < geometry.character_count(); ++i) {
            if (!builder.is_empty())
                builder.append(' ');
            auto offset = geometry.character_offset(i);
            builder.appendff("{},{}", offset.x(), offset.y());
        }
        break;
    }
    return builder.to_string_without_validation();
}

// Dumps the node data in a form that stays the same from run to run: Node IDs become labels in tree order (n0 is the
// dumped node), a reference to a node outside the dumped subtree prints as "outside", and only the fields that differ
// from their defaults print. So a test can compare the data the UI process receives before and after a change.
String Internals::dump_accessibility_node_data(GC::Ref<DOM::Node> node)
{
    auto& document = node->document();
    document.update_layout(DOM::UpdateLayoutReason::InspectAccessibilityTree);
    auto nodes = document.build_accessibility_node_data();
    WebView::resolve_accessibility_bounds(nodes);

    HashMap<i64, size_t> index_by_id;
    for (size_t i = 0; i < nodes.size(); ++i)
        index_by_id.set(nodes[i].id, i);
    auto root_index = index_by_id.get(static_cast<i64>(node->unique_id().value()));
    if (!root_index.has_value())
        return "(not in the accessibility tree)"_string;

    // Label the subtree's nodes in tree order.
    HashMap<i64, size_t> label_by_id;
    Vector<size_t> order;
    Vector<size_t> depths;
    auto label = [&](this auto const& self, size_t index, size_t depth) -> void {
        if (label_by_id.contains(nodes[index].id))
            return;
        label_by_id.set(nodes[index].id, label_by_id.size());
        order.append(index);
        depths.append(depth);
        for (auto child_id : nodes[index].child_ids) {
            if (auto child_index = index_by_id.get(child_id); child_index.has_value())
                self(*child_index, depth + 1);
        }
    };
    label(*root_index, 0);

    auto reference = [&](i64 id) -> String {
        if (id == -1)
            return "none"_string;
        if (auto found = label_by_id.get(id); found.has_value())
            return MUST(String::formatted("n{}", *found));
        return "outside"_string;
    };
    auto references = [&](Vector<i64> const& ids) {
        StringBuilder builder;
        for (auto id : ids) {
            if (!builder.is_empty())
                builder.append(' ');
            builder.append(reference(id));
        }
        return builder.to_string_without_validation();
    };
    auto quoted = [](String const& string) {
        StringBuilder builder;
        builder.append('"');
        for (auto code_point : string.code_points()) {
            if (code_point == '"' || code_point == '\\')
                builder.append('\\');
            if (code_point == '\n')
                builder.append("\\n"sv);
            else
                builder.append_code_point(code_point);
        }
        builder.append('"');
        return builder.to_string_without_validation();
    };

    StringBuilder builder;
    for (size_t i = 0; i < order.size(); ++i) {
        auto const& data = nodes[order[i]];
        builder.append_repeated("  "sv, depths[i]);
        if (data.role.is_empty())
            builder.appendff("n{} (no role)", i);
        else
            builder.appendff("n{} {}", i, data.role);
        auto field = [&](StringView name, auto const& value) { builder.appendff(" {}={}", name, value); };
        if (!data.name.is_empty())
            field("name"sv, quoted(data.name));
        if (!data.details->description.is_empty())
            field("description"sv, quoted(data.details->description));
        if (!data.details->value.is_empty())
            field("value"sv, quoted(data.details->value));
        if (!data.details->url.is_empty())
            field("url"sv, quoted(data.details->url));
        if (!data.details->language.is_empty())
            field("language"sv, data.details->language);
        builder.appendff(" bounds={},{} {}x{}", data.bounds.x(), data.bounds.y(), data.bounds.width(), data.bounds.height());
        if (data.is_focused)
            builder.append(" focused"sv);
        if (data.is_disabled)
            builder.append(" disabled"sv);
        if (data.heading_level != 0)
            field("heading_level"sv, data.heading_level);
        if (data.hierarchical_level != 0)
            field("hierarchical_level"sv, data.hierarchical_level);
        if (!data.details->live.is_empty())
            field("live"sv, data.details->live);
        if (data.details->column_span != 1 || data.details->row_span != 1)
            builder.appendff(" span={}x{}", data.details->column_span, data.details->row_span);
        if (data.details->cell_column_index != -1)
            field("column_index"sv, data.details->cell_column_index);
        if (data.details->table_row_index != -1)
            field("row_index"sv, data.details->table_row_index);
        if (data.details->table_row_count != -1 || data.details->table_column_count != -1)
            builder.appendff(" table={}x{}", data.details->table_row_count, data.details->table_column_count);
        if (data.details->table_caption_id != -1)
            field("caption"sv, reference(data.details->table_caption_id));
        if (!data.details->table_summary.is_empty())
            field("summary"sv, quoted(data.details->table_summary));
        if (!data.details->column_header_ids.is_empty())
            builder.appendff(" column_headers=[{}]", references(data.details->column_header_ids));
        if (!data.details->row_header_ids.is_empty())
            builder.appendff(" row_headers=[{}]", references(data.details->row_header_ids));
        if (!data.details->keybinding.is_empty())
            field("keybinding"sv, quoted(data.details->keybinding));
        if (data.details->value_numeric.has_value())
            field("value_now"sv, *data.details->value_numeric);
        if (data.details->value_minimum.has_value())
            field("value_min"sv, *data.details->value_minimum);
        if (data.details->value_maximum.has_value())
            field("value_max"sv, *data.details->value_maximum);
        if (data.details->value_step.has_value())
            field("value_step"sv, *data.details->value_step);
        if (data.is_selected)
            builder.append(" selected"sv);
        using CheckedState = WebView::AccessibilityNodeData::CheckedState;
        using ExpandedState = WebView::AccessibilityNodeData::ExpandedState;
        using PressedState = WebView::AccessibilityNodeData::PressedState;
        auto tristate = [](bool is_true, bool is_mixed) {
            if (is_mixed)
                return "mixed"sv;
            return is_true ? "true"sv : "false"sv;
        };
        if (data.checked_state != CheckedState::NotApplicable)
            field("checked"sv, tristate(data.checked_state == CheckedState::Checked, data.checked_state == CheckedState::Mixed));
        if (data.expanded_state != ExpandedState::NotApplicable)
            field("expanded"sv, tristate(data.expanded_state == ExpandedState::Expanded, false));
        if (data.pressed_state != PressedState::NotApplicable)
            field("pressed"sv, tristate(data.pressed_state == PressedState::Pressed, data.pressed_state == PressedState::Mixed));
        auto flag = [&](bool value, StringView name) {
            if (value)
                builder.appendff(" {}", name);
        };
        flag(data.is_editable, "editable"sv);
        flag(data.is_multi_line, "multi_line"sv);
        flag(data.is_password, "password"sv);
        flag(data.is_read_only, "read_only"sv);
        flag(data.is_required, "required"sv);
        flag(data.is_invalid, "invalid"sv);
        flag(data.is_multi_selectable, "multi_selectable"sv);
        flag(data.is_visited, "visited"sv);
        if (data.caret_offset != -1)
            field("caret"sv, data.caret_offset);
        if (data.selection_start != -1 || data.selection_end != -1)
            builder.appendff(" selection={}..{}", data.selection_start, data.selection_end);
        if (!data.text_style->font_family.is_empty())
            builder.appendff(" font={} {} {} {}", quoted(data.text_style->font_family), data.text_style->font_size, data.text_style->font_weight, data.text_style->font_style);
        if (!data.text_style->color.is_empty())
            field("color"sv, data.text_style->color);
        if (!data.text_style->background_color.is_empty())
            field("background"sv, data.text_style->background_color);
        if (!data.text_style->text_decoration.is_empty() && data.text_style->text_decoration != "none"sv)
            field("decoration"sv, data.text_style->text_decoration);
        auto const& geometry = *data.text_geometry;
        if (geometry.character_count() > 0) {
            builder.append(" characters="sv);
            for (size_t j = 0; j < geometry.character_count(); ++j) {
                auto offset = geometry.character_offset(j);
                builder.appendff("{}{},{}", j ? " "sv : ""sv, offset.x(), offset.y());
            }
        }
        if (!geometry.line_break_character_offsets().is_empty()) {
            builder.append(" lines="sv);
            for (size_t j = 0; j < geometry.line_break_character_offsets().size(); ++j) {
                auto height = j < geometry.line_heights().size() ? geometry.line_heights()[j] : -1;
                builder.appendff("{}{}@{}", j ? " "sv : ""sv, geometry.line_break_character_offsets()[j], height);
            }
        }
        builder.append('\n');
    }
    return builder.to_string_without_validation();
}

String Internals::accessibility_cached_text_mismatches()
{
    StringBuilder builder;
    for (auto const& mismatch : window().associated_document().cached_accessible_text_mismatches())
        builder.appendff("{}\n", mismatch);
    return builder.to_string_without_validation();
}

String Internals::accessibility_cached_record_mismatches()
{
    StringBuilder builder;
    for (auto const& mismatch : window().associated_document().cached_accessibility_record_mismatches())
        builder.appendff("{}\n", mismatch);
    return builder.to_string_without_validation();
}

String Internals::accessibility_change_tracking_mismatches()
{
    auto& document = window().associated_document();
    document.update_layout(DOM::UpdateLayoutReason::InspectAccessibilityTree);

    // Apply what changed since the last call to the tree as it stood then, as the UI process does with what WebContent
    // sends it, and compare the result with the whole tree built again.
    auto change = document.build_accessibility_tree_change(m_accessibility_change_tracker, false);
    m_last_accessibility_change_size = change.is_whole_tree
        ? MUST(String::formatted("whole tree of {} nodes", change.nodes.size()))
        : MUST(String::formatted("{} nodes changed, {} removed", change.nodes.size(), change.removed_ids.size()));
    if (change.is_whole_tree)
        m_accessibility_tracked_tree.clear();
    for (auto id : change.removed_ids)
        m_accessibility_tracked_tree.remove(id);
    for (auto& node : change.nodes)
        m_accessibility_tracked_tree.set(node.id, move(node));

    StringBuilder builder;
    HashTable<i64> built_ids;
    for (auto const& node : document.build_accessibility_node_data()) {
        built_ids.set(node.id);
        auto tracked = m_accessibility_tracked_tree.find(node.id);
        if (tracked == m_accessibility_tracked_tree.end())
            builder.appendff("{} \"{}\": missing from the tree built from changes\n", node.role, node.name);
        else if (tracked->value != node)
            builder.appendff("{} \"{}\": differs in the tree built from changes\n", node.role, node.name);
    }
    for (auto const& [id, node] : m_accessibility_tracked_tree) {
        if (!built_ids.contains(id))
            builder.appendff("{} \"{}\": still in the tree built from changes\n", node.role, node.name);
    }
    return builder.to_string_without_validation();
}

String Internals::accessibility_cached_geometry_mismatches()
{
    StringBuilder builder;
    for (auto const& mismatch : window().associated_document().cached_text_geometry_mismatches())
        builder.appendff("{}\n", mismatch);
    return builder.to_string_without_validation();
}

Utf16String Internals::dump_layout_tree(GC::Ref<DOM::Node> node)
{
    // The test API's read of the render state of the node's document.
    Layout::ForcedReadScope read { node->document() };
    if (auto navigable = node->document().navigable())
        navigable->update_layout_of_hosted_inclusive_descendant_documents(DOM::UpdateLayoutReason::Debugging);

    auto* layout_node = node->layout_node(read);
    if (!layout_node)
        return "(no layout node)"_utf16;

    StringBuilder builder;
    Web::dump_tree(builder, *layout_node);
    return dump_string_to_utf16(builder.to_string_without_validation());
}

Utf16String Internals::dump_stacking_context_tree()
{
    return window().associated_document().dump_stacking_context_tree();
}

Utf16String Internals::stacking_context_structure_verification_report()
{
    auto& document = window().associated_document();
    Layout::ForcedReadScope read { document };
    document.update_layout(DOM::UpdateLayoutReason::DumpDisplayList);
    if (!document.has_committed_viewport_box())
        return {};
    StringBuilder builder;
    Layout::RustFFI::render_state_stacking_context_structure_verification_report(
        document.layout_node_arena().host(), read, Painting::viewport_row_slot(read, document), &builder,
        [](void* context, u8 const* bytes, size_t byte_count) {
            static_cast<StringBuilder*>(context)->append(StringView { bytes, byte_count });
        });
    return Utf16String::from_utf8_without_validation(builder.string_view());
}

Utf16String Internals::dump_gc_graph()
{
    return dump_string_to_utf16(GC::Heap::the().dump_graph().serialized());
}

Utf16String Internals::heap_census()
{
    // Collect first, so that the census counts what is reachable rather than what the last collection left behind.
    auto& heap = this->heap();
    heap.collect_garbage();
    return dump_string_to_utf16(heap.census().serialized());
}

Utf16String Internals::dump_session_history()
{
    auto& document = window().associated_document();
    auto navigable = document.navigable();
    if (!navigable)
        return "(no navigable)"_utf16;

    auto serialized_history = document.page().client().page_did_request_ui_process_session_history_for_testing();
    auto parsed_history = JsonValue::from_string(serialized_history);
    if (parsed_history.is_error() || !parsed_history.value().is_object())
        return "(invalid UI process session history)"_utf16;

    auto const& history = parsed_history.value().as_object();
    auto top_level_entries = history.get_array("entries"sv);
    auto used_steps = history.get_array("usedSteps"sv);
    if (!top_level_entries.has_value() || !used_steps.has_value())
        return "(invalid UI process session history)"_utf16;

    Optional<i32> current_step;
    for (auto const& step : used_steps->values()) {
        if (!step.is_object())
            continue;
        auto const& step_object = step.as_object();
        if (step_object.get_bool("current"sv).value_or(false)) {
            current_step = step_object.get_i32("step"sv);
            break;
        }
    }

    auto const* entries = &*top_level_entries;
    if (!navigable->is_traversable()) {
        auto navigable_id = MUST(String::formatted("{}", navigable->id()));
        Function<JsonArray const*(JsonArray const&)> find_entries =
            [&](JsonArray const& candidate_entries) -> JsonArray const* {
            for (auto const& candidate_entry : candidate_entries.values()) {
                if (!candidate_entry.is_object())
                    continue;
                auto nested_histories = candidate_entry.as_object().get_array("nestedHistories"sv);
                if (!nested_histories.has_value())
                    continue;
                for (auto const& nested_history : nested_histories->values()) {
                    if (!nested_history.is_object())
                        continue;
                    auto const& nested_history_object = nested_history.as_object();
                    auto nested_entries = nested_history_object.get_array("entries"sv);
                    if (!nested_entries.has_value())
                        continue;
                    if (auto nested_history_id = nested_history_object.get_string("id"sv);
                        nested_history_id.has_value()
                        && *nested_history_id == navigable_id) {
                        return &*nested_entries;
                    }
                    if (auto const* result = find_entries(*nested_entries))
                        return result;
                }
            }
            return nullptr;
        };
        entries = find_entries(*top_level_entries);
        if (!entries)
            return "(no canonical session history entries)"_utf16;
    }

    // Find the minimum step to use as a base offset, so output is stable across test runs.
    Optional<int> min_step;
    for (auto const& entry : entries->values()) {
        if (!entry.is_object())
            continue;
        auto step = entry.as_object().get_i32("step"sv);
        if (step.has_value()
            && (!min_step.has_value() || *step < *min_step)) {
            min_step = *step;
        }
    }

    StringBuilder builder;
    for (auto const& entry : entries->values()) {
        if (!entry.is_object())
            continue;
        auto const& entry_object = entry.as_object();
        auto step = entry_object.get_i32("step"sv);
        auto serialized_url = entry_object.get_string("url"sv);
        if (!step.has_value() || !serialized_url.has_value())
            continue;
        auto url = URL::Parser::basic_parse(*serialized_url);
        if (!url.has_value())
            continue;
        auto filename = url->basename();
        StringBuilder display_builder;
        display_builder.append(filename);
        if (url->query().has_value())
            display_builder.appendff("?{}", *url->query());
        if (url->fragment().has_value())
            display_builder.appendff("#{}", *url->fragment());
        auto display = display_builder.to_string_without_validation();
        auto is_current = current_step == step;
        auto relative_step = min_step.has_value()
            ? String::number(*step - *min_step)
            : "pending"_string;
        builder.appendff("  step {} {}{}\n", relative_step, display, is_current ? " (current)"sv : ""sv);
    }
    return dump_string_to_utf16(builder.to_string_without_validation());
}

Utf16String Internals::dump_ui_process_session_history()
{
    auto& document = window().associated_document();
    return dump_string_to_utf16(document.page().client().page_did_request_ui_process_session_history_for_testing());
}

Utf16String Internals::dump_ui_process_session_history_without_update()
{
    return dump_string_to_utf16(window().associated_document().page().client().page_did_request_ui_process_session_history_for_testing());
}

bool Internals::capture_session_history_snapshot()
{
    return window().associated_document().page().client().page_did_request_capture_session_history_snapshot_for_testing();
}

bool Internals::restore_captured_session_history_snapshot()
{
    return window().associated_document().page().client().page_did_request_restore_session_history_snapshot_for_testing();
}

bool Internals::record_reported_session_history()
{
    return window().associated_document().page().client().page_did_request_record_reported_session_history_for_testing();
}

Utf16String Internals::dump_reported_session_history()
{
    return dump_string_to_utf16(window().associated_document().page().client().page_did_request_reported_session_history_for_testing());
}

bool Internals::has_populated_document(HTML::HTMLIFrameElement& iframe)
{
    auto navigable = iframe.content_navigable();
    if (!navigable)
        return false;
    return window().associated_document().page().client().page_did_request_has_populated_document_for_testing(navigable->id());
}

bool Internals::canvas_has_unpresented_content(HTML::HTMLCanvasElement& canvas)
{
    return canvas.has_unpresented_content();
}

Utf16String Internals::dump_site_isolation_process_tree()
{
    return dump_string_to_utf16(window().associated_document().page().client().dump_site_isolation_process_tree_for_testing());
}

void Internals::crash_remote_frame_processes()
{
    window().associated_document().page().client().crash_remote_frame_processes_for_testing();
}

i32 Internals::web_content_process_id()
{
    return Core::System::getpid();
}

Vector<String> Internals::documents_in_this_process()
{
    Vector<String> urls;
    for (auto const& document : HTML::main_thread_event_loop().documents_in_this_event_loop_matching([](auto const&) { return true; }))
        urls.append(document->url().serialize());
    return urls;
}

void Internals::close_tab_through_ui_process()
{
    window().associated_document().page().client().close_tab_for_testing();
}

void Internals::stop_loading_through_ui_process()
{
    window().associated_document().page().client().stop_loading_through_ui_process_for_testing();
}

void Internals::reload_through_ui_process()
{
    window().associated_document().page().client().reload_through_ui_process_for_testing(false);
}

void Internals::reload_bypassing_cache_through_ui_process()
{
    window().associated_document().page().client().reload_through_ui_process_for_testing(true);
}

void Internals::traverse_history_through_ui_process(i32 delta)
{
    window().associated_document().page().client().traverse_history_by_delta_through_ui_process_for_testing(delta);
}

GC::Ref<WebIDL::Promise> Internals::flush_session_history_traversal_queue()
{
    auto& settings_object = window().relevant_settings_object();
    auto promise = WebIDL::create_promise_for(window());
    auto& document = window().associated_document();
    auto navigable = document.navigable();
    if (!navigable) {
        WebIDL::resolve_promise(promise);
        return promise;
    }

    navigable->page().history_executor().request_history_operation(
        FlushSessionHistoryTraversalQueueOperationParameters {},
        {
            .on_complete = GC::create_function(heap(), GC::captures(settings_object, promise), [](auto& settings_object, auto& promise, HistoryOperationOutcome) {
                HTML::TemporaryExecutionContext execution_context { settings_object };
                WebIDL::resolve_promise(promise);
            }),
        });
    return promise;
}

void Internals::exhaust_navigation_rate_limit()
{
    if (auto navigable = window().associated_document().navigable())
        navigable->exhaust_navigation_or_history_update_rate_limit_for_testing();
}

bool Internals::has_shadow_root(GC::Ref<DOM::Element> element)
{
    return element->shadow_root() != nullptr;
}

GC::Ptr<DOM::ShadowRoot> Internals::get_shadow_root(GC::Ref<DOM::Element> element)
{
    if (auto* input = as_if<HTML::HTMLInputElement>(*element))
        input->ensure_user_agent_shadow_tree({});
    return element->shadow_root();
}

void Internals::pump_gamepad_events()
{
    page().client().pump_gamepad_events();
}

GC::Ref<InternalGamepad> Internals::connect_virtual_gamepad()
{
    auto virtual_gamepad = page().client().create_virtual_gamepad();
    VERIFY(virtual_gamepad.has_value());
    auto gamepad = InternalGamepad::create(window(), *this, virtual_gamepad.release_value());
    m_gamepads.append(gamepad);
    return gamepad;
}

void Internals::disconnect_virtual_gamepad(GC::Ref<InternalGamepad> gamepad)
{
    if (auto index = m_gamepads.find_first_index(gamepad); index.has_value())
        m_gamepads.remove(index.value());
}

void Internals::perform_per_test_cleanup()
{
    // Detach any virtual gamepads
    while (!m_gamepads.is_empty())
        m_gamepads.take_last()->disconnect();

    // Reset gamepad access, so that no test relies on the gamepad use and gestures of an earlier one
    page().client().reset_gamepad_access_for_testing();

    // Clear any input state
    if (auto local_root = local_root_of(window())) {
        local_root->event_handler().clear_per_test_input_state();
        WebDriver::reset_input_state(*local_root->top_level_traversable());
    }
    if (auto* compositor_context = compositor_context_routing_input_for(window()))
        compositor_context->clear_per_test_input_state_for_testing();
    if (page().input_trace().is_recording())
        (void)take_input_trace_records(window());

    // Restore the page to the visible state.
    page().client().page_did_request_set_system_visibility_state(HTML::VisibilityState::Visible);
}

void Internals::set_highlighted_node(GC::Ptr<DOM::Node> node)
{
    window().associated_document().set_highlighted_node(node, {});
}

void Internals::clear_element(HTML::HTMLElement& element)
{
    auto& form_associated_element = as<HTML::FormAssociatedElement>(element);
    form_associated_element.clear_algorithm();
}

void Internals::set_environments_top_level_url(Utf16String const& url)
{
    window().associated_document().relevant_settings_object().top_level_creation_url = URL::Parser::basic_parse(url.utf16_view());
}

void Internals::set_geolocation_emulated_position(double latitude, double longitude, double accuracy, Optional<double> altitude, Optional<double> altitude_accuracy, Optional<double> heading, Optional<double> speed)
{
    page().set_emulated_position_data(Geolocation::CoordinatesData {
        .accuracy = accuracy,
        .latitude = latitude,
        .longitude = longitude,
        .altitude = altitude,
        .altitude_accuracy = altitude_accuracy,
        .heading = heading,
        .speed = speed,
    });
}

// Every position request then fails with POSITION_UNAVAILABLE, as it does when no position can be found.
void Internals::set_geolocation_emulated_position_unavailable()
{
    page().set_emulated_position_data(Geolocation::GeolocationPositionErrorCode::PositionUnavailable);
}

WebIDL::ExceptionOr<GC::Ref<WebIDL::Promise>> Internals::request_permission(Utf16String const& name)
{
    auto permission_name = PermissionsAPI::permission_name_from(name);
    if (!permission_name.has_value())
        return WebIDL::SimpleException { .type = WebIDL::SimpleExceptionType::TypeError, .message = Utf16String::formatted("Unknown permission: '{}'", name) };

    auto promise = WebIDL::create_promise_for(window());
    auto& settings = window().associated_document().relevant_settings_object();
    PermissionsAPI::request_permission_with_user_prompt(*permission_name, settings, GC::create_function(heap(), GC::captures(settings, promise), [](auto& settings, auto& promise, PermissionsAPI::PermissionState state) {
        HTML::TemporaryExecutionContext execution_context { settings };
        WebIDL::resolve_promise(promise, Bindings::idl_enum_to_string(state));
    }));
    return promise;
}

// The UI process answers with the snapshot that holds the change; resolving in a task on the permissions task source lets
// whatever the change queued run first.
static GC::Ref<WebIDL::Promise> apply_snapshot_then_resolve(HTML::Window& window, Optional<Web::Permissions::PermissionSnapshot> snapshot)
{
    auto promise = WebIDL::create_promise_for(window);
    if (snapshot.has_value())
        PermissionsAPI::PermissionStore::the().apply_snapshot(snapshot.release_value());
    HTML::queue_global_task(HTML::Task::Source::Permissions, window.associated_document().relevant_settings_object(), GC::create_function(window.heap(), GC::captures(window, promise), [](auto& window, auto& promise) {
        auto& settings_object = window.relevant_settings_object();
        HTML::TemporaryExecutionContext execution_context { settings_object };
        WebIDL::resolve_promise(promise);
    }));
    return promise;
}

GC::Ref<WebIDL::Promise> Internals::set_permission(Utf16String const& name, Utf16String const& state)
{
    auto snapshot = page().client().page_did_set_permission_for_testing(window().associated_document().id(), name.to_utf8(), state.to_utf8());
    return apply_snapshot_then_resolve(window(), move(snapshot));
}

void Internals::set_next_permission_prompt_outcome(Utf16String const& name, Utf16String const& outcome, bool held)
{
    page().client().page_did_set_next_permission_prompt_outcome_for_testing(name.to_utf8(), outcome.to_utf8(), held);
}

void Internals::set_paste_popup_answer(Utf16String const& answer, u32 reads)
{
    page().client().page_did_set_paste_confirmation_answer_for_testing(answer.to_utf8(), reads);
}

void Internals::set_system_microphone_authorization(Utf16String const& authorization, Utf16String const& answer, bool held)
{
    page().client().page_did_set_system_microphone_authorization_for_testing(authorization.to_utf8(), answer.to_utf8(), held);
}

void Internals::release_system_microphone_answer()
{
    page().client().page_did_release_system_microphone_answer_for_testing();
}

Utf16String Internals::microphone_state()
{
    return Utf16String::from_utf8(page().client().page_did_request_microphone_state_for_testing());
}

void Internals::set_system_camera_authorization(Utf16String const& authorization, Utf16String const& answer, bool held)
{
    page().client().page_did_set_system_camera_authorization_for_testing(authorization.to_utf8(), answer.to_utf8(), held);
}

void Internals::release_system_camera_answer()
{
    page().client().page_did_release_system_camera_answer_for_testing();
}

Utf16String Internals::camera_state()
{
    return Utf16String::from_utf8(page().client().page_did_request_camera_state_for_testing());
}

bool Internals::audio_capture_is_pending()
{
    return Audio::ClientConnection::capture_is_pending_for_testing();
}

void Internals::release_held_permission_prompt(WebIDL::UnsignedLong waiters)
{
    page().client().page_did_release_held_permission_prompt_for_testing(waiters);
}

GC::Ref<WebIDL::Promise> Internals::advance_permission_clock(WebIDL::UnsignedLongLong milliseconds)
{
    auto snapshot = page().client().page_did_advance_permission_clock_for_testing(milliseconds);
    return apply_snapshot_then_resolve(window(), move(snapshot));
}

Vector<String> Internals::permission_cache_origins()
{
    return PermissionsAPI::PermissionStore::the().cached_origins_for_testing();
}

String Internals::virtual_authenticator_command_for_testing(Utf16String const& command, Utf16String const& parameters)
{
    return page().client().page_did_request_virtual_authenticator_command_for_testing(command.to_utf8(), parameters.to_utf8());
}

String Internals::notifications_state_for_testing()
{
    return page().client().page_did_request_notifications_state_for_testing();
}

// A promise that the answer of the browser resolves.
static GC::Ref<WebIDL::Promise> promise_for_extension_popup_answer(HTML::Window& window, Function<void(GC::Ref<GC::Function<void(String)>>)> ask)
{
    auto promise = WebIDL::create_promise_for(window);
    auto& settings = window.relevant_settings_object();
    ask(GC::create_function(window.heap(), GC::captures(settings, promise), [](auto& settings, auto& promise, String answer) {
        HTML::TemporaryExecutionContext execution_context { settings };
        WebIDL::resolve_promise(promise, Utf16String::from_utf8(answer));
    }));
    return promise;
}

GC::Ref<WebIDL::Promise> Internals::load_test_extension(Utf16String const& name)
{
    return promise_for_extension_popup_answer(window(), [&](auto on_answer) {
        page().client().page_did_request_extension_change_for_testing("load"_string, name.to_utf8(), on_answer);
    });
}

GC::Ref<WebIDL::Promise> Internals::answer_next_extension_permission_prompt(Utf16String const& id, Utf16String const& answer)
{
    auto action = MUST(String::formatted("permission-{}", answer));
    return promise_for_extension_popup_answer(window(), [&](auto on_answer) {
        page().client().page_did_request_extension_change_for_testing(action, id.to_utf8(), on_answer);
    });
}

GC::Ref<WebIDL::Promise> Internals::unload_extension(Utf16String const& id)
{
    return promise_for_extension_popup_answer(window(), [&](auto on_answer) {
        page().client().page_did_request_extension_change_for_testing("unload"_string, id.to_utf8(), on_answer);
    });
}

GC::Ref<WebIDL::Promise> Internals::set_extension_private_browsing_allowed(Utf16String const& id, bool allowed)
{
    return promise_for_extension_popup_answer(window(), [&](auto on_answer) {
        page().client().page_did_request_extension_change_for_testing(allowed ? "allow-private"_string : "deny-private"_string, id.to_utf8(), on_answer);
    });
}

GC::Ref<WebIDL::Promise> Internals::extension_uninstall_url(Utf16String const& id)
{
    return promise_for_extension_popup_answer(window(), [&](auto on_answer) {
        page().client().page_did_request_extension_change_for_testing("uninstall-url"_string, id.to_utf8(), on_answer);
    });
}

GC::Ref<WebIDL::Promise> Internals::forget_extension_and_load_again(Utf16String const& id)
{
    return promise_for_extension_popup_answer(window(), [&](auto on_answer) {
        page().client().page_did_request_extension_change_for_testing("forget-and-load"_string, id.to_utf8(), on_answer);
    });
}

GC::Ref<WebIDL::Promise> Internals::restart_extension_as_at_browser_start(Utf16String const& id)
{
    return promise_for_extension_popup_answer(window(), [&](auto on_answer) {
        page().client().page_did_request_extension_change_for_testing("restart-at-start"_string, id.to_utf8(), on_answer);
    });
}

GC::Ref<WebIDL::Promise> Internals::start_extension_background_page(Utf16String const& id)
{
    return promise_for_extension_popup_answer(window(), [&](auto on_answer) {
        page().client().page_did_request_extension_change_for_testing("start-background"_string, id.to_utf8(), on_answer);
    });
}

GC::Ref<WebIDL::Promise> Internals::extension_request_held_at_start()
{
    return promise_for_extension_popup_answer(window(), [&](auto on_answer) {
        page().client().page_did_request_extension_change_for_testing("wait-held"_string, {}, on_answer);
    });
}

GC::Ref<WebIDL::Promise> Internals::no_extension_event_waits_for_request(Utf16String const& url)
{
    return promise_for_extension_popup_answer(window(), [&](auto on_answer) {
        page().client().page_did_request_extension_change_for_testing("wait-no-event"_string, url.to_utf8(), on_answer);
    });
}

GC::Ref<WebIDL::Promise> Internals::change_history_for_testing(Utf16String const& action, Utf16String const& json)
{
    return promise_for_extension_popup_answer(window(), [&](auto on_answer) {
        auto action_string = action.to_utf8();
        if (!action_string.is_one_of("history-visit"sv, "history-remove"sv, "bookmarks-set"sv, "sessions-close"sv)) {
            on_answer->function()("Unknown action"_string);
            return;
        }
        page().client().page_did_request_extension_change_for_testing(action_string, json.to_utf8(), on_answer);
    });
}

GC::Ref<WebIDL::Promise> Internals::click_extension_action(Utf16String const& id)
{
    return promise_for_extension_popup_answer(window(), [&](auto on_answer) {
        page().client().page_did_request_extension_change_for_testing("click-action"_string, id.to_utf8(), on_answer);
    });
}

GC::Ref<WebIDL::Promise> Internals::extension_action_state(Utf16String const& id)
{
    return promise_for_extension_popup_answer(window(), [&](auto on_answer) {
        page().client().page_did_request_extension_change_for_testing("action-state"_string, id.to_utf8(), on_answer);
    });
}

GC::Ref<WebIDL::Promise> Internals::extension_background_page_loaded(Utf16String const& id)
{
    return promise_for_extension_popup_answer(window(), [&](auto on_answer) {
        page().client().page_did_request_extension_change_for_testing("wait"_string, id.to_utf8(), on_answer);
    });
}

GC::Ref<WebIDL::Promise> Internals::report_window_for_testing(Utf16String const& report)
{
    return promise_for_extension_popup_answer(window(), [&](auto on_answer) {
        page().client().page_did_request_extension_change_for_testing("window-report"_string, report.to_utf8(), on_answer);
    });
}

GC::Ref<WebIDL::Promise> Internals::window_request_for_testing()
{
    return promise_for_extension_popup_answer(window(), [&](auto on_answer) {
        page().client().page_did_request_extension_change_for_testing("window-request"_string, {}, on_answer);
    });
}

GC::Ref<WebIDL::Promise> Internals::answer_window_request_for_testing(Utf16String const& answer)
{
    return promise_for_extension_popup_answer(window(), [&](auto on_answer) {
        page().client().page_did_request_extension_change_for_testing("window-request-done"_string, answer.to_utf8(), on_answer);
    });
}

GC::Ref<WebIDL::Promise> Internals::hold_tab_placement_for_testing()
{
    return promise_for_extension_popup_answer(window(), [&](auto on_answer) {
        page().client().page_did_request_extension_change_for_testing("tab-placement-hold"_string, {}, on_answer);
    });
}

GC::Ref<WebIDL::Promise> Internals::release_tab_placement_for_testing(Utf16String const& tab_id)
{
    return promise_for_extension_popup_answer(window(), [&](auto on_answer) {
        page().client().page_did_request_extension_change_for_testing("tab-placement-release"_string, tab_id.to_utf8(), on_answer);
    });
}

GC::Ref<WebIDL::Promise> Internals::extension_menu_items_for_testing(Utf16String const& context)
{
    return promise_for_extension_popup_answer(window(), [&](auto on_answer) {
        page().client().page_did_request_extension_change_for_testing("menu-items"_string, context.to_utf8(), on_answer);
    });
}

GC::Ref<WebIDL::Promise> Internals::extension_menu_item_click_for_testing(u64 id, u32 modifiers)
{
    return promise_for_extension_popup_answer(window(), [&](auto on_answer) {
        page().client().page_did_request_extension_change_for_testing("menu-click"_string, MUST(String::formatted("{} {}", id, modifiers)), on_answer);
    });
}

GC::Ref<WebIDL::Promise> Internals::before_unload_prompt_requested(Utf16String const& origin)
{
    return promise_for_extension_popup_answer(window(), [&](auto on_answer) {
        page().client().page_did_request_extension_change_for_testing("beforeunload-prompted"_string, origin.to_utf8(), on_answer);
    });
}

GC::Ref<WebIDL::Promise> Internals::hold_before_unload_prompts(Utf16String const& origin)
{
    return promise_for_extension_popup_answer(window(), [&](auto on_answer) {
        page().client().page_did_request_extension_change_for_testing("beforeunload-hold"_string, origin.to_utf8(), on_answer);
    });
}

GC::Ref<WebIDL::Promise> Internals::wait_for_before_unload_prompt(Utf16String const& origin)
{
    return promise_for_extension_popup_answer(window(), [&](auto on_answer) {
        page().client().page_did_request_extension_change_for_testing("beforeunload-wait"_string, origin.to_utf8(), on_answer);
    });
}

GC::Ref<WebIDL::Promise> Internals::answer_before_unload_prompt(Utf16String const& origin, bool accept)
{
    return promise_for_extension_popup_answer(window(), [&](auto on_answer) {
        page().client().page_did_request_extension_change_for_testing(accept ? "beforeunload-accept"_string : "beforeunload-refuse"_string, origin.to_utf8(), on_answer);
    });
}

GC::Ref<WebIDL::Promise> Internals::open_extension_popup(Utf16String const& extension_id)
{
    return promise_for_extension_popup_answer(window(), [&](auto on_answer) {
        page().client().page_did_request_open_extension_popup_for_testing(extension_id.to_utf8(), on_answer);
    });
}

String Internals::extension_popup_state()
{
    return page().client().page_did_request_extension_popup_state_for_testing();
}

GC::Ref<WebIDL::Promise> Internals::extension_popup_state_change(Utf16String const& state)
{
    return promise_for_extension_popup_answer(window(), [&](auto on_answer) {
        page().client().page_did_request_extension_popup_state_change_for_testing(state.to_utf8(), on_answer);
    });
}

void Internals::click_notification_for_testing(NotificationsAPI::Notification& notification)
{
    page().client().page_did_request_click_notification_for_testing(notification.id_for_testing());
}

void Internals::click_notification_by_id_for_testing(WebIDL::UnsignedLongLong browser_notification_id)
{
    page().client().page_did_request_click_notification_by_id_for_testing(browser_notification_id);
}

void Internals::dismiss_notification_for_testing(NotificationsAPI::Notification& notification)
{
    page().client().page_did_request_dismiss_notification_for_testing(notification.id_for_testing());
}

void Internals::hold_next_notification_show_for_testing()
{
    page().client().page_did_request_hold_next_notification_show_for_testing();
}

void Internals::fail_held_notification_show_for_testing()
{
    page().client().page_did_request_fail_held_notification_show_for_testing();
}

bool Internals::html_parser_body_is_exhausted(DOM::Document& document)
{
    auto parser = document.parser();
    return parser && parser->streaming_body_is_exhausted();
}

bool Internals::media_element_is_fetching(HTML::HTMLMediaElement& element)
{
    return element.is_fetching();
}

bool Internals::media_element_is_playing_audio(HTML::HTMLMediaElement& element)
{
    return element.is_playing_audio();
}

GC::Ref<WebIDL::Promise> Internals::wait_for_media_session_artwork()
{
    auto promise = WebIDL::create_promise_for(window());
    window().page().active_media_session_tracker().when_artwork_settled(promise);
    return promise;
}

void Internals::trigger_media_session_action(Bindings::MediaSessionAction action, Bindings::InternalMediaSessionActionDetails const& details)
{
    window().page().handle_media_session_action(action, details.seek_offset, details.seek_time, details.fast_seek);
}

void Internals::trigger_now_playing_action_for_testing(Bindings::MediaSessionAction action, Bindings::InternalMediaSessionActionDetails const& details)
{
    window().page().client().page_did_trigger_now_playing_action_for_testing(action, details.seek_offset, details.seek_time, details.fast_seek);
}

static JsonValue media_session_state_report(Optional<Web::MediaSession::MediaSessionState> const& state)
{
    if (!state.has_value())
        return {};

    JsonObject object;
    object.set("activationCounter"sv, state->activation_counter);
    object.set("title"sv, state->title);
    object.set("artist"sv, state->artist);
    object.set("album"sv, state->album);
    object.set("playbackState"sv, Bindings::idl_enum_to_string(state->playback_state).to_utf8());

    JsonValue artwork;
    if (state->artwork) {
        JsonObject artwork_object;
        artwork_object.set("width"sv, state->artwork->width());
        artwork_object.set("height"sv, state->artwork->height());
        artwork = move(artwork_object);
    }
    object.set("artwork"sv, move(artwork));

    JsonValue position;
    if (state->position.has_value()) {
        JsonObject position_object;
        position_object.set("duration"sv, state->position->duration);
        position_object.set("playbackRate"sv, state->position->playback_rate);
        position_object.set("position"sv, state->position->position);
        position = move(position_object);
    }
    object.set("position"sv, move(position));

    JsonArray actions;
    for (auto action : state->supported_actions)
        actions.must_append(Bindings::idl_enum_to_string(action).to_utf8());
    object.set("supportedActions"sv, move(actions));
    return object;
}

JsonValue Internals::active_media_session_state()
{
    return media_session_state_report(window().page().active_media_session_tracker().compute_state());
}

JsonValue Internals::now_playing_state_for_testing()
{
    return media_session_state_report(window().page().client().page_did_request_now_playing_state_for_testing());
}

bool Internals::document_is_playing_audio(DOM::Document& document)
{
    return document.is_playing_audio();
}

bool Internals::tab_is_playing_audio()
{
    return window().associated_document().page().client().page_did_request_tab_is_playing_audio_for_testing();
}

bool Internals::tab_is_heard_playing_audio()
{
    return window().associated_document().page().client().page_did_request_tab_is_heard_playing_audio_for_testing();
}

bool Internals::tab_is_using_microphone()
{
    return window().associated_document().page().client().page_did_request_tab_is_using_microphone_for_testing();
}

bool Internals::tab_is_capturing_video()
{
    return window().associated_document().page().client().page_did_request_tab_is_capturing_video_for_testing();
}

unsigned long Internals::camera_capture_stream_count()
{
    return Camera::ClientConnection::capture_stream_count_for_testing();
}

bool Internals::tab_is_capturing_audio()
{
    return window().associated_document().page().client().page_did_request_tab_is_capturing_audio_for_testing();
}

void Internals::report_audio_capture_of_unknown_page(bool capturing)
{
    report_audio_capture_of_page(NumericLimits<u64>::max(), capturing);
}

WebIDL::UnsignedLongLong Internals::picture_in_picture_window_page_id()
{
    auto window = page().picture_in_picture_controller().open_window();
    VERIFY(window);
    return window->traversable().active_document()->page().client().id().value();
}

void Internals::report_audio_capture_of_page(WebIDL::UnsignedLongLong page_id, bool capturing)
{
    page().client().page_did_report_audio_capture_for_testing(Web::PageId { page_id }, capturing);
}

void Internals::retire_picture_in_picture_window()
{
    page().client().page_did_retire_picture_in_picture_window_for_testing();
}

WebIDL::UnsignedLongLong Internals::audio_capture_stream_count()
{
    return Audio::ClientConnection::capture_stream_count_for_testing();
}

Vector<String> Internals::tab_audibility_transitions()
{
    Vector<String> transitions;
    for (auto shown : window().associated_document().page().client().page_did_request_tab_audibility_transitions_for_testing())
        transitions.append(shown ? "shown"_string : "hidden"_string);
    return transitions;
}

bool Internals::media_element_video_sink_is_ticking(HTML::HTMLMediaElement& element)
{
    return element.m_video_sink_is_ticking.value_or(false);
}

void Internals::set_media_element_ready_state(HTML::HTMLMediaElement& element, u16 ready_state)
{
    if (ready_state > to_underlying(HTML::HTMLMediaElement::ReadyState::HaveEnoughData))
        return;
    element.set_ready_state(static_cast<HTML::HTMLMediaElement::ReadyState>(ready_state));
}

void Internals::set_media_element_paused(HTML::HTMLMediaElement& element, bool paused)
{
    element.set_paused(paused);
}

void Internals::set_media_element_seeking(HTML::HTMLMediaElement& element, bool seeking)
{
    element.set_seeking(seeking);
}

void Internals::disconnect_media_server()
{
    if (auto client = MediaClient::Client::acquire(); !client.is_error())
        client.value()->shutdown();
}

void Internals::disconnect_audio_server()
{
    if (auto connection = Audio::ClientConnection::acquire(); !connection.is_error())
        connection.value()->shutdown();
    WebAudio::disconnect_audio_server();
}

static void inject_clock_tick_at_scroll_offset(DOM::Document& document, double frame_time_ms, Layout::RustFFI::FfiScrollOffset const* scroll_offset)
{
    auto frame_time = document.relevant_settings_object().time_origin() + frame_time_ms;
    Layout::RustFFI::document_host_inject_clock_tick(document.layout_node_arena().host(), static_cast<i64>(frame_time * 1'000'000.0), scroll_offset);
}

void Internals::inject_clock_tick(double frame_time_ms, Optional<double> viewport_scroll_y)
{
    auto& document = window().associated_document();
    auto scroll_offset = viewport_scroll_y.map([&](double y) { return Layout::RustFFI::FfiScrollOffset { document.unique_id().value(), 0, y }; });
    inject_clock_tick_at_scroll_offset(document, frame_time_ms, scroll_offset.has_value() ? &*scroll_offset : nullptr);
}

void Internals::inject_clock_tick_scrolling_element(double frame_time_ms, DOM::Element& scroller, double x, double y)
{
    Layout::RustFFI::FfiScrollOffset scroll_offset { scroller.unique_id().value(), x, y };
    inject_clock_tick_at_scroll_offset(window().associated_document(), frame_time_ms, &scroll_offset);
}

void Internals::inject_hover_pointer(double x, double y, Optional<double> frame_time_ms, Optional<u64> input_event_id, u32 buttons)
{
    auto& document = window().associated_document();
    auto device_pixels_per_css_pixel = page().client().device_pixels_per_css_pixel();
    auto frame_time = frame_time_ms.has_value() ? document.relevant_settings_object().time_origin() + *frame_time_ms : HighResolutionTime::unsafe_shared_current_time();
    Layout::RustFFI::document_host_inject_pointer(document.layout_node_arena().host(), static_cast<float>(x * device_pixels_per_css_pixel), static_cast<float>(y * device_pixels_per_css_pixel), buttons, static_cast<i64>(frame_time * 1'000'000.0), input_event_id.value_or(0));
}

void Internals::inject_hover_pointer_left(double frame_time_ms)
{
    auto& document = window().associated_document();
    auto frame_time = document.relevant_settings_object().time_origin() + frame_time_ms;
    Layout::RustFFI::document_host_inject_pointer_left(document.layout_node_arena().host(), static_cast<i64>(frame_time * 1'000'000));
}

void Internals::note_animated_content_moved_under_pointer(double frame_time_ms)
{
    auto& document = window().associated_document();
    auto frame_time = document.relevant_settings_object().time_origin() + frame_time_ms;
    if (auto navigable = document.navigable())
        navigable->event_handler().note_animated_content_moved_under_pointer(static_cast<i64>(frame_time * 1'000'000.0));
}

void Internals::inject_pointer_rests_on_moving_content(double frame_time_ms)
{
    auto& document = window().associated_document();
    auto frame_time = document.relevant_settings_object().time_origin() + frame_time_ms;
    Layout::RustFFI::document_host_inject_pointer_rest(document.layout_node_arena().host(), static_cast<i64>(frame_time * 1'000'000.0));
}

u64 Internals::queue_mouse_move(double x, double y, u32 buttons)
{
    // NB: Above every id a UI process hands out in a test.
    static u64 next_input_event_id = 1ull << 40;
    auto& page = this->page();
    auto position = page.css_to_device_point(window().navigable()->to_page_position({ x, y }));
    Web::MouseEvent event;
    event.type = Web::MouseEvent::Type::MouseMove;
    event.position = position;
    event.screen_position = position;
    event.buttons = static_cast<UIEvents::MouseButton>(buttons);
    event.id = next_input_event_id++;
    auto id = event.id;
    page.client().input_event_queue().enqueue({ page.client().id(), move(event), {}, {} });
    return id;
}

void Internals::move_hover_pointer(double x, double y, Optional<u64> input_event_id)
{
    auto& document = window().associated_document();
    auto device_pixels_per_css_pixel = page().client().device_pixels_per_css_pixel();
    Layout::RustFFI::document_host_move_pointer(document.layout_node_arena().host(), static_cast<float>(x * device_pixels_per_css_pixel), static_cast<float>(y * device_pixels_per_css_pixel), input_event_id.value_or(0));
}

Utf16String Internals::clock_lane_state(DOM::Document& document)
{
    switch (Layout::RustFFI::document_host_clock_lane_state(document.layout_node_arena().host())) {
    case Layout::RustFFI::FfiClockLaneState::None:
        return "none"_utf16;
    case Layout::RustFFI::FfiClockLaneState::Ticking:
        return "ticking"_utf16;
    case Layout::RustFFI::FfiClockLaneState::Parked:
        return "parked"_utf16;
    case Layout::RustFFI::FfiClockLaneState::Hovering:
        return "hovering"_utf16;
    }
    VERIFY_NOT_REACHED();
}

bool Internals::clock_lane_is_coming(DOM::Document& document)
{
    return Layout::RustFFI::document_host_clock_lane_is_coming(document.layout_node_arena().host());
}

struct SelectionForTesting {
    GC::Ref<DOM::Document> document;
    Utf16StringBuilder text {};
};

static void push_selection_for_testing(void* context, u32 style_node, u8 state, size_t start_offset, size_t end_offset, u32 background_color, u32 text_color)
{
    auto& selection = *static_cast<SelectionForTesting*>(context);
    auto node = selection.document->style_computer().node_for_style_node(CSS::StyleNodeID { style_node });
    if (!node)
        return;
    if (!selection.text.is_empty())
        selection.text.append_ascii(" | "sv);
    auto const* text = as_if<DOM::Text>(*node);
    auto append_selection_colors = [&] {
        if (background_color != 0 || text_color != 0)
            selection.text.appendff(" ({} on {})", Color::from_bgra(text_color).serialize_a_srgb_value(), Color::from_bgra(background_color).serialize_a_srgb_value());
    };
    if (!text) {
        selection.text.appendff("<{}>", node->node_name());
        append_selection_colors();
        return;
    }
    auto data = text->data().utf16_view();
    auto selection_state = static_cast<Painting::SelectionState>(state);
    auto start = first_is_one_of(selection_state, Painting::SelectionState::Start, Painting::SelectionState::StartAndEnd) ? min(start_offset, data.length_in_code_units()) : 0;
    auto end = first_is_one_of(selection_state, Painting::SelectionState::End, Painting::SelectionState::StartAndEnd) ? min(end_offset, data.length_in_code_units()) : data.length_in_code_units();
    selection.text.append(data.substring_view(start, max(start, end) - start));
    append_selection_colors();
}

enum class SelectionShownBy : u8 {
    Lane,
    Host,
};

static Utf16String selection_for_testing(DOM::Document& document, SelectionShownBy shown_by)
{
    SelectionForTesting selection { document };
    Layout::RustFFI::document_host_selection_for_testing(document.layout_node_arena().host(), shown_by == SelectionShownBy::Lane, &selection, push_selection_for_testing);
    return selection.text.to_string();
}

Utf16String Internals::presented_selection()
{
    return selection_for_testing(window().associated_document(), SelectionShownBy::Lane);
}

Utf16String Internals::painted_selection()
{
    return selection_for_testing(window().associated_document(), SelectionShownBy::Host);
}

GC::Ptr<Geometry::DOMRect> Internals::presented_border_box(DOM::Element& element)
{
    CSSPixelRect rect;
    if (!element.style_node_id() || !Layout::RustFFI::document_host_presented_border_box(element.document().layout_node_arena().host(), element.style_node_id().value(), &rect))
        return nullptr;
    return Geometry::DOMRect::create(rect.x().to_double(), rect.y().to_double(), rect.width().to_double(), rect.height().to_double());
}

GC::Ptr<Geometry::DOMPointReadOnly> Internals::presented_scroll_offset(DOM::Element& scroller)
{
    CSSPixelPoint offset;
    if (!scroller.style_node_id() || !Layout::RustFFI::document_host_presented_scroll_offset(scroller.document().layout_node_arena().host(), scroller.style_node_id().value(), &offset))
        return nullptr;
    return Geometry::DOMPointReadOnly::create(offset.x().to_double(), offset.y().to_double());
}

Optional<Vector<String>> Internals::presented_compositor_animations(DOM::Element& element)
{
    u32 properties = 0;
    if (!element.style_node_id() || !Layout::RustFFI::document_host_presented_compositor_animation_properties(element.document().layout_node_arena().host(), element.style_node_id().value(), &properties))
        return {};
    static constexpr Array property_names { "opacity"sv, "background-color"sv, "filter"sv, "transform"sv };
    Vector<String> animated;
    for (size_t index = 0; index < property_names.size(); ++index) {
        if (properties & (1u << index))
            animated.append(MUST(String::from_utf8(property_names[index])));
    }
    return animated;
}

Optional<double> Internals::presented_opacity(DOM::Element& element)
{
    float opacity = 0;
    if (!element.style_node_id() || !Layout::RustFFI::document_host_presented_opacity(element.document().layout_node_arena().host(), element.style_node_id().value(), &opacity))
        return {};
    return opacity;
}

Optional<String> Internals::presented_color(DOM::Element& element, Optional<Utf16String> const& pseudo_element)
{
    u8 generated_for = 0;
    if (pseudo_element.has_value()) {
        if (*pseudo_element == "::before"sv)
            generated_for = Layout::RustFFI::GENERATED_FOR_BEFORE;
        else if (*pseudo_element == "::after"sv)
            generated_for = Layout::RustFFI::GENERATED_FOR_AFTER;
        else if (*pseudo_element == "::marker"sv)
            generated_for = Layout::RustFFI::GENERATED_FOR_MARKER;
        else
            return {};
    }
    u32 argb = 0;
    if (!element.style_node_id() || !Layout::RustFFI::document_host_presented_color(element.document().layout_node_arena().host(), element.style_node_id().value(), generated_for, &argb))
        return {};
    return Color::from_bgra(argb).serialize_a_srgb_value();
}

void Internals::set_manual_rendering_opportunities(bool enabled)
{
    // A test that injects its rendering opportunities injects its clock ticks too: the clock lanes tick with the display
    // no more, and the frame in flight reaches the compositor first.
    Compositor::RenderClock::the().set_manual_for_testing(enabled);
    if (enabled) {
        // A lane armed before ticks with the display until it declines a tick, at the compositor's own scroll offsets.
        Compositor::RenderClock::the().disarm_all_for_testing();
        if (auto* navigable = as_if<HTML::LocalNavigable>(window().associated_document().navigable().ptr()))
            (void)navigable->presenter();
    }
    page().client().set_manual_rendering_opportunities(enabled);
}

void Internals::inject_rendering_opportunity(double frame_time_ms, Optional<double> cadence_ms, bool display_tick)
{
    auto frame_time = window().associated_document().relevant_settings_object().time_origin() + frame_time_ms;
    page().client().inject_rendering_opportunity(frame_time, cadence_ms, display_tick);
}

Utf16String Internals::frame_scheduler_state() const
{
    auto const& event_loop = HTML::main_thread_event_loop();
    if (event_loop.lays_out_rendering_update_in_flight())
        return "laying-out"_utf16;
    if (event_loop.has_frame_in_flight())
        return "in-flight"_utf16;
    if (event_loop.has_rendering_update_in_flight())
        return "landed"_utf16;
    return "idle"_utf16;
}

void Internals::hold_next_frame(Utf16String const& hold)
{
    if (hold == "claim"sv) {
        Layout::RustFFI::render_state_hold_next_style_flight_claim_for_testing();
        return;
    }
    if (hold == "style"sv) {
        Layout::RustFFI::render_state_hold_next_style_flight_for_testing();
        HTML::main_thread_event_loop().hold_next_frame_for_testing();
        return;
    }
    Layout::RustFFI::render_state_hold_next_recording_for_testing();
    if (hold == "layout"sv) {
        HTML::main_thread_event_loop().hold_next_layout_for_testing();
        return;
    }
    HTML::main_thread_event_loop().hold_next_frame_for_testing();
}

bool Internals::last_frame_keyboard_scroll_state_is_current()
{
    auto& page = this->page();
    if (!page.has_local_traversable())
        return false;
    return page.local_traversable()->presenter().last_keyboard_scroll_state_generation() == page.keyboard_scroll_state_generation();
}

Utf16String Internals::last_frame_presented_by(DOM::Document& document)
{
    auto* navigable = as_if<HTML::LocalNavigable>(document.navigable().ptr());
    if (!navigable)
        return {};
    auto presented_by = navigable->presenter().last_frame_presented_by();
    if (!presented_by.has_value())
        return "none"_utf16;
    switch (*presented_by) {
    case Compositor::PresentedBy::Commit:
        return "commit"_utf16;
    case Compositor::PresentedBy::Clock:
        return "clock"_utf16;
    }
    VERIFY_NOT_REACHED();
}

String Internals::display_list_window_scroll_positions(DOM::Document& document)
{
    auto* navigable = as_if<HTML::LocalNavigable>(document.navigable().ptr());
    if (!navigable)
        return {};
    return navigable->presenter().display_list_window_scroll_positions_for_testing();
}

void Internals::release_held_frame()
{
    Layout::RustFFI::render_state_release_held_recording_for_testing();
    HTML::main_thread_event_loop().release_held_frames_for_testing();
}

bool Internals::rendering_update_holds_tasks_of(DOM::Document& document)
{
    return HTML::main_thread_event_loop().rendering_update_in_flight_holds_tasks_of_for_testing(document);
}

bool Internals::animation_can_skip_per_frame_style_update(DOM::Element& element)
{
    for (auto animation : element.associated_animations_unordered()) {
        if (auto effect = animation.effect(); effect.has_value())
            return effect->can_skip_per_frame_style_update();
    }
    return false;
}

void Internals::update_compositor_animations()
{
    Layout::ForcedReadScope read { window().associated_document() };
    window().associated_document().update_compositor_animations(read);
}

bool Internals::run_empty_animation_style_update_for_testing()
{
    return window().associated_document().run_empty_animation_style_update_for_testing({});
}

void Internals::arm_compositor_animation_timers_for_testing()
{
    window().associated_document().arm_compositor_animation_timers_for_testing({});
}

void Internals::fire_compositor_animation_wakeup_for_testing(double frame_time_ms)
{
    window().associated_document().fire_compositor_animation_wakeup_for_testing({}, frame_time_ms);
}

void Internals::force_visual_context_tree_rebuild_on_next_compositor_animation_update_for_testing()
{
    window().associated_document().force_visual_context_tree_rebuild_on_next_compositor_animation_update_for_testing({});
}

void Internals::request_reentrant_animation_style_flush_for_testing(GC::Ref<DOM::Node> node)
{
    window().associated_document().request_reentrant_animation_style_flush_for_testing({}, node);
}

JsonObject Internals::compare_layout_tree_with_full_rebuild()
{
    auto& document = window().associated_document();

    auto snapshot_layout_tree = [&]() {
        Layout::ForcedReadScope read { document };
        document.update_layout(DOM::UpdateLayoutReason::Debugging);
        // NB: The dump goes into the documents that this one hosts, and reads their layout trees too.
        if (auto navigable = document.navigable())
            navigable->update_layout_of_hosted_inclusive_descendant_documents(DOM::UpdateLayoutReason::Debugging);
        VERIFY(document.layout_node(read));

        StringBuilder builder;
        Web::dump_tree(builder, *document.layout_node(read));
        return builder.to_string_without_validation();
    };

    auto incremental_tree = snapshot_layout_tree();

    // Deliberately tear down every layout node. The next snapshot is therefore produced by the
    // builder's full-tree path and acts as an oracle for the incremental result above.
    document.invalidate_layout_tree(DOM::InvalidateLayoutTreeReason::InternalsFullRebuildComparison);
    auto full_tree = snapshot_layout_tree();

    JsonObject object;
    auto matches = incremental_tree == full_tree;
    object.set("matches"sv, matches);
    if (!matches) {
        object.set("incremental"sv, move(incremental_tree));
        object.set("full"sv, move(full_tree));
    }
    return object;
}

void Internals::request_full_layout_tree_update()
{
    window().associated_document().set_needs_full_layout_tree_update();
}

// The bytes of the objects script sees of an animation and of its associated effect, beside their records. Defined in
// Bindings/Rust/src/animations/animation.rs.
extern "C" size_t web_animation_object_memory_size(Animations::RustFFI::AnimationCell const*);

// NB: The Animation objects of the animations associated with the document's elements, which a CSS animation or
//     transition only has once script asks for it.
static u64 animation_object_bytes(DOM::Document& document)
{
    u64 bytes = 0;
    document.for_each_in_inclusive_subtree_of_type<DOM::Element>([&](DOM::Element& element) {
        for (auto const& animation : element.associated_animations_unordered())
            bytes += web_animation_object_memory_size(&animation.record());
        return TraversalDecision::Continue;
    });
    return bytes;
}

// NB: The records animations and their effects keep their state in, the keyframe sets they run, each counted once
//     however many effects share it, and each element's lists of its animations and transitions.
static u64 animation_record_bytes(DOM::Document& document)
{
    u64 bytes = 0;
    HashTable<Animations::RustFFI::KeyframeSet const*> counted_keyframe_sets;
    document.for_each_in_inclusive_subtree_of_type<DOM::Element>([&](DOM::Element& element) {
        bytes += element.animation_record_memory_size([](void* context, Animations::RustFFI::KeyframeSet const* keyframe_set) {
            return static_cast<HashTable<Animations::RustFFI::KeyframeSet const*>*>(context)->set(keyframe_set) == HashSetResult::InsertedNewEntry;
        },
            &counted_keyframe_sets);
        return TraversalDecision::Continue;
    });
    return bytes;
}

JsonObject Internals::layout_memory_report()
{
    auto& document = window().associated_document();
    Layout::ForcedReadScope read { document };
    auto define = [&](JsonObject& object, StringView name, u64 value) {
        object.set(name, value);
    };

    Vector<u64> bytes;
    for (size_t index = 0;; ++index) {
        size_t name_length = 0;
        if (!Layout::RustFFI::layout_memory_owner_name(index, &name_length))
            break;
        bytes.append(0);
    }
    u64 slots = 0;
    u64 live_rows = 0;
    u64 layout_nodes = 0;
    auto count = Layout::RustFFI::layout_memory_report(document.layout_node_arena().host(), read, bytes.span(), &slots, &live_rows, &layout_nodes);
    VERIFY(count == bytes.size());

    JsonObject owners;
    for (size_t index = 0; index < bytes.size(); ++index) {
        size_t name_length = 0;
        auto const* name = Layout::RustFFI::layout_memory_owner_name(index, &name_length);
        define(owners, StringView { name, name_length }, bytes[index]);
    }
    JsonObject object;
    object.set("owners"sv, move(owners));
    define(object, "slots"sv, slots);
    define(object, "liveRows"sv, live_rows);
    define(object, "layoutNodes"sv, layout_nodes);
    return object;
}

JsonObject Internals::style_memory_report()
{
    auto& document = window().associated_document();
    Layout::ForcedReadScope read { document };
    JsonObject owners;
    auto define = [&](JsonObject& object, StringView name, u64 value) {
        object.set(name, value);
    };

    Vector<u64> bytes;
    for (size_t index = 0;; ++index) {
        size_t name_length = 0;
        if (!CSS::StyleEngineFFI::style_engine_memory_owner_name(index, &name_length))
            break;
        bytes.append(0);
    }
    u64 elements = 0;
    u64 styled_elements = 0;
    auto count = CSS::StyleEngineFFI::style_engine_memory_report(document.style_computer().style_engine().host(), read, bytes.span(), &elements, &styled_elements);
    VERIFY(count == bytes.size());
    for (size_t index = 0; index < bytes.size(); ++index) {
        size_t name_length = 0;
        auto const* name = CSS::StyleEngineFFI::style_engine_memory_owner_name(index, &name_length);
        define(owners, StringView { name, name_length }, bytes[index]);
    }

    // NB: What the elements hold of style on the C++ side: the installed style view each carries and the presentational
    //     hints it published. The custom-property environments they hold are the style engine's stores.
    u64 installed_style_bytes = 0;
    u64 hint_bytes = 0;
    document.for_each_in_inclusive_subtree_of_type<DOM::Element>([&](DOM::Element& element) {
        installed_style_bytes += sizeof(CSS::InstalledStyle);
        hint_bytes += element.published_presentational_hint_properties_heap_size();
        return TraversalDecision::Continue;
    });
    define(owners, "cppInstalledStyles"sv, installed_style_bytes);
    define(owners, "cppHintProperties"sv, hint_bytes);
    define(owners, "animationObjects"sv, animation_object_bytes(document));
    define(owners, "animationRecords"sv, animation_record_bytes(document));

    JsonObject object;
    object.set("owners"sv, move(owners));
    define(object, "elements"sv, elements);
    define(object, "styledElements"sv, styled_elements);
    return object;
}

u64 Internals::style_memory_of_frames()
{
    auto* sizer = CSS::StyleEngineFFI::style_engine_memory_sizer_create();
    u64 bytes = 0;
    for (auto const& navigable : window().associated_document().inclusive_descendant_navigables()) {
        auto* local_navigable = as_if<HTML::LocalNavigable>(*navigable);
        if (!local_navigable || !local_navigable->active_document())
            continue;
        auto document = local_navigable->active_document();
        Layout::ForcedReadScope read { *document };
        bytes += CSS::StyleEngineFFI::style_engine_memory_beyond(document->style_computer().style_engine().host(), read, sizer);
    }
    CSS::StyleEngineFFI::style_engine_memory_sizer_destroy(sizer);
    return bytes;
}

JsonObject Internals::style_engine_counters()
{
    Layout::ForcedReadScope read { window().associated_document() };
    JsonObject object;
    auto& style_engine = window().associated_document().style_computer().style_engine();
    StringView name;
    u64 value = 0;
    for (size_t index = 0; style_engine.counter(read, index, name, value); ++index)
        object.set(name, value);
    auto const& statistics = window().associated_document().style_update_statistics();
    struct NamedStatistic {
        StringView name;
        u64 value;
    };
    for (auto const& [key, value] : Array<NamedStatistic, 10> {
             NamedStatistic { "styleEngineReactionBatchRuns"sv, statistics.style_engine_reaction_batch_runs },
             NamedStatistic { "styleEngineReactionElements"sv, statistics.style_engine_reaction_elements },
             NamedStatistic { "styleEnginePublishedReactions"sv, statistics.style_engine_published_reactions },
             NamedStatistic { "styleEngineTransactionSetups"sv, statistics.style_engine_transaction_setups },
             NamedStatistic { "styleEngineTransactionSetupMicroseconds"sv, statistics.style_engine_transaction_setup_microseconds },
             NamedStatistic { "styleUpdateMicroseconds"sv, statistics.style_update_microseconds },
             NamedStatistic { "styleUpdateSubmissionMicroseconds"sv, statistics.style_update_submission_microseconds },
             NamedStatistic { "styleUpdateBridgeMicroseconds"sv, statistics.style_update_bridge_microseconds },
             NamedStatistic { "styleUpdateApplyMicroseconds"sv, statistics.style_update_apply_microseconds },
             NamedStatistic { "styleUpdateRemainderMicroseconds"sv, statistics.style_update_remainder_microseconds },
         })
        object.set(key, value);
    return object;
}

Vector<String> Internals::style_self_check()
{
    // A script reads the render state, which waits for a frame in flight.
    Layout::ForcedReadScope read { window().associated_document() };
    auto& document = window().associated_document();
    auto* root = document.document_element();
    Vector<String> lines;
    CSS::StyleEngineFFI::style_engine_self_check_report(document.style_computer().style_engine().host(), read, root ? root->style_node_id().value() : 0, &lines,
        [](void* context, u8 const* bytes, size_t length) {
            static_cast<Vector<String>*>(context)->append(MUST(String::from_utf8(StringView { bytes, length })));
        });
    return lines;
}

void Internals::begin_rendering_trace()
{
    HTML::main_thread_event_loop().begin_rendering_trace();
}

String Internals::take_rendering_trace()
{
    return HTML::main_thread_event_loop().take_rendering_trace();
}

void Internals::begin_style_trace()
{
    // A script reads the render state, which waits for a frame in flight.
    Layout::ForcedReadScope read { window().associated_document() };
    (void)CSS::StyleEngineFFI::style_engine_begin_style_trace(window().associated_document().style_computer().style_engine().host(), read);
}

Utf16String Internals::take_style_trace()
{
    // A script reads the render state, which waits for a frame in flight.
    Layout::ForcedReadScope read { window().associated_document() };
    auto& document = window().associated_document();
    auto& style_computer = document.style_computer();
    auto host = style_computer.style_engine().host();
    auto* root = document.document_element();
    auto root_id = root ? root->style_node_id() : CSS::StyleNodeID {};
    Utf16StringBuilder builder;
    HashMap<Utf16String, u32> occurrences_in_pass;
    auto size = CSS::StyleEngineFFI::style_engine_style_trace_size(host, read, root_id);
    for (u32 index = 0; index < size; ++index) {
        auto entry = CSS::StyleEngineFFI::style_engine_style_trace_entry(host, read, root_id, index);
        auto kind = (entry >> 32) & 0xff;
        if (kind == 7) {
            static constexpr Array event_names {
                "rule index built"sv,
                "rule index updated"sv,
                "user agent rule index built"sv,
                "selectors compiled"sv,
                "style rules compiled"sv,
                "sheet declarations interned"sv,
                "sheet declarations shared"sv,
            };
            auto event = (entry >> 40) & 0xff;
            auto times = entry & 0xffffffff;
            builder.appendff("  {}", event_names[event - 1]);
            if (times > 1)
                builder.appendff(" x{}", times);
            builder.append_ascii('\n');
            continue;
        }
        if (kind != 4) {
            occurrences_in_pass.clear();
            static constexpr Array pass_names { "FULL"sv, "PARTIAL"sv, "COLD"sv, ""sv, "ANIMATION"sv, "PROGRAM"sv };
            builder.appendff("style {}\n", pass_names[kind - 1]);
            continue;
        }
        auto element = style_computer.element_for_style_node(CSS::StyleNodeID { static_cast<u32>(entry) });
        if (!element)
            continue;
        auto description = element->debug_description();
        auto occurrence = ++occurrences_in_pass.ensure(description, [] { return 0u; });
        builder.appendff("  {}", description);
        if (occurrence > 1)
            builder.appendff("@{}", occurrence);
        Vector<StringView, 2> notes;
        switch ((entry >> 40) & 0xff) {
        case 1:
            notes.append("computed"sv);
            break;
        case 2:
            notes.append("shared"sv);
            break;
        case 3:
            notes.append("reused"sv);
            break;
        case 4:
            notes.append("declined"sv);
            break;
        case 5:
            notes.append("kept"sv);
            break;
        case 6:
            notes.append("sampled"sv);
            break;
        case 7:
            notes.append("sampled every group"sv);
            break;
        default:
            break;
        }
        if (entry & (1ull << 48))
            notes.append("changed"sv);
        if (!notes.is_empty())
            builder.appendff(" ({})", MUST(String::join(", "sv, notes)));
        builder.append_ascii('\n');
    }
    (void)CSS::StyleEngineFFI::style_engine_end_style_trace(host, read);
    return builder.to_string();
}

// Names every rule identity StyleEngine was given, so a disagreement can be reported as the selector
// that caused it rather than as a number.
static void collect_style_engine_rule_names(Layout::BegunRead const& read, CSS::StyleComputer const& style_computer, CSS::CSSRule const& rule, HashMap<CSS::StyleEngineRuleID, Utf16String>& names, HashMap<CSS::StyleEngineRuleID, Utf16String>& places, Utf16String const& place)
{
    if (auto rule_id = style_computer.style_engine_rule_id_for(read, rule.native_rule()); rule_id != 0) {
        places.set(rule_id, place);
        if (auto const* style_rule = as_if<CSS::CSSStyleRule>(rule)) {
            names.set(rule_id, style_rule->selector_text());
        } else if (auto const* nested = as_if<CSS::CSSNestedDeclarations>(rule)) {
            names.set(rule_id, Utf16String::formatted("{} (nested declarations)", nested->parent_style_rule().selector_text()));
        } else {
            names.set(rule_id, Utf16String::formatted("<rule {}>", rule_id.value()));
        }
    }
    if (auto const* group = as_if<CSS::CSSGroupingRule>(rule)) {
        for (size_t index = 0; index < group->css_rules().length(); ++index)
            collect_style_engine_rule_names(read, style_computer, *group->css_rules().item(index), names, places, place);
    }
    // An imported sheet's rules are the importing sheet's rules as far as the cascade is concerned,
    // and they are not in any style sheet list of their own, so nothing else would reach them.
    if (auto const* import_rule = as_if<CSS::CSSImportRule>(rule)) {
        if (auto const* imported = import_rule->loaded_style_sheet()) {
            for (size_t index = 0; index < imported->css_rules()->length(); ++index)
                collect_style_engine_rule_names(read, style_computer, *imported->css_rules()->item(index), names, places, place);
        }
    }
}

// What the style engine matches, element by element, in the order the cascade applies it.
//
// This is a snapshot of the engine's own answer rather than a comparison against a second matcher:
// a shape whose matching changes shows up as a diff, and the expectation is readable enough to say
// whether the change was meant.
Utf16String Internals::style_engine_matched_rules()
{
    // A script reads the render state, which waits for a frame in flight.
    Layout::ForcedReadScope read { window().associated_document() };
    auto& document = window().associated_document();
    document.update_style();

    auto& style_computer = document.style_computer();
    // The page's own rules are what a test is about, so the engine leaves user-agent rules out and
    // only the page's are named.
    HashMap<CSS::StyleEngineRuleID, Utf16String> rule_names;
    HashMap<CSS::StyleEngineRuleID, Utf16String> rule_places;
    auto name_sheet = [&](CSS::StyleSheetState& source_sheet, StringView place) {
        NonnullRefPtr sheet = source_sheet;
        u64 identity = 0;
        u8 const* base_url = nullptr;
        size_t base_url_length = 0;
        CSS::Parser::ValueParserFFI::NativeRuleList const* rules = nullptr;
        if (source_sheet.shares_compiled_style_sheet() && CSS::Parser::ValueParserFFI::rust_style_sheet_shared_compiled_contents(source_sheet.native_sheet().handle(), &identity, &base_url, &base_url_length, &rules))
            sheet = CSS::StyleSheetState::create(CSS::RustRuleList { rules }, &document, CSS::RustMediaList {}, {});
        for (size_t index = 0; index < sheet->css_rules()->length(); ++index)
            collect_style_engine_rule_names(read, style_computer, *sheet->css_rules()->item(index), rule_names, rule_places, Utf16String::from_utf8(place));
    };
    document.style_scope().for_each_stylesheet(CSS::CascadeOrigin::User, [&](CSS::StyleSheetState& sheet) { name_sheet(sheet, "user"sv); });
    document.style_scope().for_each_stylesheet(CSS::CascadeOrigin::Author, [&](CSS::StyleSheetState& sheet) { name_sheet(sheet, "author"sv); });
    document.style_scope().for_each_css_style_sheet([&](CSS::StyleSheetState& sheet) { name_sheet(sheet, "author"sv); });
    document.for_each_shadow_root([&](DOM::ShadowRoot& shadow_root) {
        shadow_root.style_scope().for_each_stylesheet(CSS::CascadeOrigin::Author, [&](CSS::StyleSheetState& sheet) { name_sheet(sheet, "shadow"sv); });
        shadow_root.style_scope().for_each_css_style_sheet([&](CSS::StyleSheetState& sheet) { name_sheet(sheet, "shadow"sv); });
    });

    GC::RootVector<GC::Ref<DOM::Element>> elements;
    Vector<u32> nodes;
    document.for_each_shadow_including_descendant([&](DOM::Node& node) {
        if (auto* element = as_if<DOM::Element>(node); element && element->style_node_id() != 0) {
            elements.append(*element);
            nodes.append(element->style_node_id().value());
        }
        return TraversalDecision::Continue;
    });

    auto host = style_computer.style_engine().host();
    Vector<CSS::StyleEngineFFI::FfiMatchedRule> matches;
    matches.resize(max(nodes.size() * 4, 16uz));
    auto count = CSS::StyleEngineFFI::style_engine_matched_rules(host, read, nodes.span(), matches.span(), false);
    if (count > matches.size()) {
        // Nothing was written, so grow and ask again.
        matches.resize(count);
        count = CSS::StyleEngineFFI::style_engine_matched_rules(host, read, nodes.span(), matches.span(), false);
        VERIFY(count <= matches.size());
    }
    matches.shrink(count);

    auto describe = [&](DOM::Element const& element) {
        Utf16StringBuilder description;
        description.append(element.local_name());
        if (auto id = element.id(); id.has_value())
            description.appendff("#{}", *id);
        for (auto const& class_name : element.class_names())
            description.appendff(".{}", class_name);
        return description.to_string();
    };

    Utf16StringBuilder builder;
    size_t next_match = 0;
    for (u32 position = 0; position < elements.size(); ++position) {
        auto const& element = *elements[position];
        Utf16StringBuilder line;
        bool answered = true;
        for (; next_match < matches.size() && matches[next_match].node == position; ++next_match) {
            auto const& match = matches[next_match];
            if (match.rule == 0) {
                answered = false;
                continue;
            }
            auto name = rule_names.get(CSS::StyleEngineRuleID { match.rule }).value_or(Utf16String::formatted("<rule {}>", match.rule));
            line.appendff(" {}", name);
            if (match.pseudo_element != NumericLimits<u32>::max())
                line.appendff("[pseudo {}]", match.pseudo_element);
        }
        if (!answered) {
            builder.appendff("{}: the engine could not answer\n", describe(element));
            continue;
        }
        if (line.is_empty())
            continue;
        builder.append(describe(element));
        builder.append(":"sv);
        builder.append(line.to_string());
        builder.append("\n"sv);
    }
    return builder.to_string();
}

Utf16String Internals::dump_style_records(GC::Ptr<DOM::Node> root, Bindings::StyleRecordsDumpOptions const& options)
{
    auto& document = window().associated_document();
    Layout::ForcedReadScope read { document };
    if (options.layout)
        document.update_layout(DOM::UpdateLayoutReason::Debugging);
    else
        document.update_style();
    HashMap<u64, size_t> record_numbers;
    HashMap<u64, size_t> environment_numbers;
    HashMap<void const*, size_t> payload_numbers;
    auto number = [](auto& numbers, auto key) { return numbers.ensure(key, [&] { return numbers.size() + 1; }); };
    StringBuilder builder;
    Function<void(DOM::Node const&, size_t)> dump = [&](DOM::Node const& node, size_t depth) {
        auto const* element = as_if<DOM::Element>(node);
        if (element) {
            builder.append_repeated("  "sv, depth);
            builder.appendff("{}", element->debug_description());
            auto record = element->style_record_identity().value();
            if (record == 0)
                builder.append(" no record"sv);
            else
                builder.appendff(" record {}", number(record_numbers, record));
            if (options.custom_property_environments && record != 0) {
                auto environment = element->installed_style().custom_property_environment();
                builder.appendff(" environment {}", environment ? number(environment_numbers, environment) : 0);
            }
            if (options.layout) {
                auto const* layout_node = element->layout_node(read);
                if (!layout_node)
                    builder.append(", no box"sv);
                else if (auto layout_record = layout_node->style_record_identity().value())
                    builder.appendff(", box record {}", number(record_numbers, layout_record));
                else
                    builder.append(", box holds no record"sv);
            }
            if (options.groups) {
                if (auto computed_values = element->computed_style()) {
                    auto parent = element->parent_element();
                    auto parent_values = parent ? parent->computed_style() : CSS::ComputedStyleRecordView {};
                    size_t group_index = 0;
                    computed_values->for_each_style_group_sharing_state(parent_values ? &*parent_values : nullptr, [&](StringView name, bool shared_with_parent, bool is_default) {
                        auto const* payload = computed_values->style_group_payload(static_cast<CSS::StyleGroupIndex>(group_index++));
                        if (shared_with_parent)
                            builder.appendff(" {}=parent", name);
                        else if (is_default)
                            builder.appendff(" {}=default", name);
                        else
                            builder.appendff(" {}={}", name, number(payload_numbers, payload));
                    });
                }
            }
            builder.append('\n');
            if (auto shadow_root = element->shadow_root())
                dump(*shadow_root, depth + 1);
        }
        for (auto const* child = node.first_child(); child; child = child->next_sibling())
            dump(*child, element ? depth + 1 : depth);
    };
    dump(root ? *root : static_cast<DOM::Node const&>(document), 0);
    return Utf16String::from_utf8_without_validation(builder.string_view());
}

void Internals::update_style()
{
    window().associated_document().update_style();
}

void Internals::set_user_style(Utf16String const& source)
{
    page().set_user_style(source);
}

void Internals::set_preferred_color_scheme(Utf16String const& color_scheme)
{
    auto preferred_color_scheme = CSS::preferred_color_scheme_from_string(color_scheme.utf16_view());

    Optional<CSS::PreferredColorScheme> preferred_color_scheme_override;
    if (preferred_color_scheme != CSS::PreferredColorScheme::Auto)
        preferred_color_scheme_override = preferred_color_scheme;
    page().set_preferred_color_scheme_override_for_testing(preferred_color_scheme_override);
    page().invalidate_style_for_preference_change();
}

void Internals::set_page_focus(bool has_focus)
{
    // Publish before dispatching events so a handler's later focus change supersedes this one.
    page().client().page_did_request_set_system_focus(has_focus);
    page().client().set_has_focus(has_focus);
}

void Internals::set_system_visibility_state(Utf16String const& state)
{
    auto visibility_state = state == "hidden"sv ? HTML::VisibilityState::Hidden : HTML::VisibilityState::Visible;
    page().client().page_did_request_set_system_visibility_state(visibility_state);
}

void Internals::set_hidden_document_timer_wake_up_interval(double milliseconds)
{
    window().set_hidden_document_timer_wake_up_interval({}, milliseconds);
}

void Internals::set_hidden_document_intensive_timer_throttling(double wake_up_interval, double grace_period_once_loaded, double grace_period_while_loading)
{
    window().set_hidden_document_intensive_timer_throttling({}, wake_up_interval, grace_period_once_loaded, grace_period_while_loading);
}

size_t Internals::active_timer_count(HTML::Window& window)
{
    return window.active_timer_count({});
}

Vector<i32> Internals::active_timer_ids(HTML::Window& window)
{
    return window.active_timer_ids({});
}

WebIDL::UnsignedLongLong Internals::task_queue_length()
{
    return HTML::main_thread_event_loop().task_queue().size_slow();
}

GC::Ptr<DOM::Node> Internals::active_favicon()
{
    return window().associated_document().active_favicon();
}

Utf16String Internals::canvas_color_scheme()
{
    auto& document = window().associated_document();
    Layout::ForcedReadScope read { document };
    document.update_layout(DOM::UpdateLayoutReason::Debugging);
    return CSS::preferred_color_scheme_to_utf16_fly_string(document.canvas_color_scheme(read)).to_utf16_string();
}

Vector<String> Internals::image_request_urls(DOM::Document const& document) const
{
    Vector<String> urls;
    for (auto const& request : document.shared_resource_requests())
        urls.append(request.key.url.serialize());
    quick_sort(urls);
    return urls;
}

WebIDL::ExceptionOr<JsonObject> Internals::image_animation_state_for_url(Utf16String const& url)
{
    auto& document = window().associated_document();
    auto parsed_url = document.encoding_parse_url(url);
    auto url_utf8 = MUST(url.utf16_view().to_utf8());
    if (!parsed_url.has_value())
        return WebIDL::SimpleException { .type = WebIDL::SimpleExceptionType::TypeError, .message = Utf16String::formatted("Invalid URL: '{}'", url_utf8) };

    auto& shared_resource_requests = document.shared_resource_requests();
    auto it = find_if(shared_resource_requests.begin(), shared_resource_requests.end(), [&](auto const& entry) { return entry.key.url == *parsed_url; });
    if (it == shared_resource_requests.end())
        return WebIDL::SimpleException { .type = WebIDL::SimpleExceptionType::TypeError, .message = Utf16String::formatted("URL doesn't have any associated shared resource requests: '{}'", url_utf8) };

    auto image_data = it->value->image_data();

    if (!image_data)
        return WebIDL::SimpleException { .type = WebIDL::SimpleExceptionType::TypeError, .message = Utf16String::formatted("URL's shared resource request doesn't have any associated image data: '{}'", url_utf8) };

    DOM::RustFFI::AnimatedImageFactsForTesting facts {};
    if (!web_rust_decoded_image_data_animated_facts_for_testing(image_data.ptr(), &facts))
        return WebIDL::SimpleException { .type = WebIDL::SimpleExceptionType::TypeError, .message = Utf16String::formatted("URL's associated image is not an animated bitmap: '{}'", url_utf8) };

    JsonObject object;

    Compositor::AnimatedImageState state;
    if (auto const* compositor_host = static_cast<WeakPtr<Compositor::CompositorHost> const*>(facts.compositor_host); compositor_host && *compositor_host)
        state = (*compositor_host)->animated_image_state_for_testing(facts.frame_id);
    object.set("isAnimating"sv, state.is_animating);
    object.set("sessionID"sv, static_cast<double>(facts.session_id));
    object.set("frameIndex"sv, state.frame_index);
    object.set("shownFrameIndex"sv, state.shown_frame_index);
    object.set("frameCount"sv, facts.frame_count);
    object.set("loopsCompleted"sv, state.loops_completed);
    object.set("loopCount"sv, facts.loop_count);
    object.set("clientCount"sv, facts.client_count);

    return object;
}

String Internals::viewport_overflow_x()
{
    auto& document = window().associated_document();
    Layout::ForcedReadScope read { document };
    document.update_layout(DOM::UpdateLayoutReason::Debugging);
    auto overflow = document.layout_node(read)->overflow_x();
    switch (overflow) {
    case CSS::Overflow::Auto:
        return "auto"_string;
    case CSS::Overflow::Clip:
        return "clip"_string;
    case CSS::Overflow::Hidden:
        return "hidden"_string;
    case CSS::Overflow::Scroll:
        return "scroll"_string;
    case CSS::Overflow::Visible:
        return "visible"_string;
    }
    VERIFY_NOT_REACHED();
}

namespace {

// The bytes of a stream from create_stream_pulling_from_bytes() that it has not pulled yet.
struct UnpulledBytes final : public RefCounted<UnpulledBytes> {
    GC_HOLDS_NO_CELL_EDGES;

    explicit UnpulledBytes(ByteBuffer bytes)
        : bytes(move(bytes))
    {
    }

    ByteBuffer bytes;
};

}

GC::Ref<Streams::ReadableStream> Internals::create_stream_pulling_from_bytes(String const& bytes, WebIDL::UnsignedLong pull_size)
{
    auto& settings_object = HTML::relevant_settings_object(window());
    auto stream = Streams::ReadableStream::create(settings_object);
    auto unpulled = make_ref_counted<UnpulledBytes>(MUST(ByteBuffer::copy(bytes.bytes())));

    auto pull_algorithm = GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { settings_object }, stream, unpulled, pull_size), [](auto& settings_object, auto& stream, auto& unpulled, auto& pull_size) {
        auto& remaining = unpulled->bytes;
        auto size = min(remaining.size(), static_cast<size_t>(pull_size));
        if (auto view_byte_length = stream->current_byob_request_view_byte_length(); view_byte_length.has_value())
            size = min(size, static_cast<size_t>(*view_byte_length));

        if (size > 0) {
            MUST(stream->pull_from_bytes(remaining.bytes().trim(size)));
            remaining = MUST(remaining.slice(size, remaining.size() - size));
        }
        if (remaining.is_empty())
            stream->close();
        return WebIDL::create_resolved_promise_for(*settings_object);
    });

    stream->set_up_with_byte_reading_support(pull_algorithm);
    return stream;
}

static StringView context_menu_kind_to_string(Page::ContextMenuRequest::Kind kind)
{
    switch (kind) {
    case Page::ContextMenuRequest::Kind::Page:
        return "page"sv;
    case Page::ContextMenuRequest::Kind::Image:
        return "image"sv;
    case Page::ContextMenuRequest::Kind::Link:
        return "link"sv;
    case Page::ContextMenuRequest::Kind::Media:
        return "media"sv;
    }
    VERIFY_NOT_REACHED();
}

bool Internals::select_word_for_dictionary_lookup(double x, double y)
{
    auto& page = this->page();
    return page.select_word_for_dictionary_lookup(page.css_to_device_point({ x, y }));
}

// NB: Lends the report while the request keeps its target alive.
void Internals::take_context_menu_request(void* context, WebDriver::JSONNodeSteps steps)
{
    auto request = page().take_context_menu_request();
    if (!request.has_value()) {
        WebDriver::lend_json_nodes({}, context, steps);
        return;
    }

    JsonObject object;
    object.set("kind"sv, context_menu_kind_to_string(request->kind));
    object.set("target"sv, request->target->unique_id().value());
    object.set("x"sv, request->position.x().to_double());
    object.set("y"sv, request->position.y().to_double());
    if (request->link_url.has_value())
        object.set("linkURL"sv, request->link_url->serialize());
    if (request->image_mime_type.has_value())
        object.set("imageMimeType"sv, *request->image_mime_type);
    if (request->media.has_value()) {
        object.set("isPictureInPicture"sv, request->media->is_picture_in_picture);
        object.set("canEnterPictureInPicture"sv, request->media->can_enter_picture_in_picture);
        if (request->media->playback_rate.has_value())
            object.set("playbackRate"sv, request->media->playback_rate.value());
        else
            object.set("playbackRate"sv, JsonValue {});
    }
    WebDriver::lend_json_nodes(object, context, steps);
}

// The text node a spellchecking test names: the node itself, or the inner text node of a text control.
static GC::Ptr<DOM::Text> spelling_test_text_node(DOM::Node& node)
{
    if (auto* text = as_if<DOM::Text>(node))
        return text;
    if (auto* text_control = as_if<HTML::FormAssociatedTextControlElement>(node))
        return text_control->form_associated_element_to_text_node();
    return nullptr;
}

WebIDL::ExceptionOr<void> Internals::add_spelling_error_for_testing(GC::Ref<DOM::Node> node, WebIDL::UnsignedLong start, WebIDL::UnsignedLong end)
{
    auto text = spelling_test_text_node(node);
    if (!text || start >= end || end > text->length_in_utf16_code_units())
        return WebIDL::IndexSizeError::create("No text to flag in that range"_utf16);
    DOM::RustFFI::rust_editing_add_spelling_marker_for_testing(text.ptr(), start, end);
    return {};
}

Utf16String Internals::spelling_error_ranges(GC::Ref<DOM::Node> node)
{
    auto text = spelling_test_text_node(node);
    if (!text)
        return {};
    return Utf16String::adopt_raw(DOM::RustFFI::rust_editing_spelling_marker_ranges_for_testing(text.ptr()));
}

GC::Ref<WebIDL::Promise> Internals::check_spelling_for_testing(Utf16String const& text)
{
    auto& settings_object = window().relevant_settings_object();
    auto promise = WebIDL::create_promise_for(window());
    auto& page = this->page();
    if (!page.spell_checking_available()) {
        WebIDL::reject_promise(promise, "Spellchecking is unavailable"_utf16);
        return promise;
    }
    page.request_spell_check(text, GC::create_function(heap(), GC::captures(settings_object, promise), [](auto& settings_object, auto& promise, Vector<SpellingError> errors) {
        HTML::TemporaryExecutionContext execution_context { settings_object };
        StringBuilder builder;
        for (auto const& error : errors) {
            if (!builder.is_empty())
                builder.append(' ');
            builder.appendff("{}-{}", error.offset, error.offset + error.length);
        }
        WebIDL::resolve_promise(promise, Utf16String::from_utf8(builder.string_view()));
    }));
    return promise;
}

GC::Ref<WebIDL::Promise> Internals::spell_check_settled()
{
    auto& settings_object = window().relevant_settings_object();
    auto promise = WebIDL::create_promise_for(window());
    page().when_spell_checking_settled(GC::create_function(heap(), GC::captures(settings_object, promise), [](auto& settings_object, auto& promise) {
        HTML::TemporaryExecutionContext execution_context { settings_object };
        WebIDL::resolve_promise(promise);
    }));
    return promise;
}

void Internals::translate_page(Utf16String const& target_language)
{
    page().request_translation_for_testing(target_language.to_utf8_but_should_be_ported_to_utf16());
}

GC::Ref<WebIDL::Promise> Internals::translation_settled()
{
    auto& settings_object = window().relevant_settings_object();
    auto promise = WebIDL::create_promise_for(window());
    page().when_translation_settled(GC::create_function(heap(), GC::captures(settings_object, promise), [](auto& settings_object, auto& promise) {
        HTML::TemporaryExecutionContext execution_context { settings_object };
        WebIDL::resolve_promise(promise);
    }));
    return promise;
}

GC::Ref<WebIDL::Promise> Internals::request_writing_suggestion_for_testing(Utf16String const& text, WebIDL::UnsignedLong caret_offset)
{
    auto& settings_object = window().relevant_settings_object();
    auto promise = WebIDL::create_promise_for(window());
    auto& page = this->page();
    if (!page.writing_suggestions_available()) {
        WebIDL::reject_promise(promise, "Writing suggestions are unavailable"_utf16);
        return promise;
    }
    page.request_writing_suggestion(text, caret_offset, GC::create_function(heap(), GC::captures(settings_object, promise), [](auto& settings_object, auto& promise, Optional<WritingSuggestion> suggestion) {
        HTML::TemporaryExecutionContext execution_context { settings_object };
        auto result = suggestion.has_value()
            ? Utf16String::formatted("{}-{}:{}", suggestion->replacement_start, suggestion->replacement_length, suggestion->text)
            : "(none)"_utf16;
        WebIDL::resolve_promise(promise, move(result));
    }));
    return promise;
}

// The writing suggestion showing in any document of the page.
Utf16String Internals::writing_suggestion()
{
    for (auto const& navigable : page().hosted_navigables()) {
        auto* local_navigable = as_if<HTML::LocalNavigable>(*navigable);
        if (!local_navigable || !local_navigable->active_document())
            continue;
        auto document = local_navigable->active_document();
        if (size_t remainder = 0; DOM::RustFFI::rust_editing_showing_writing_suggestion(document.ptr(), &remainder))
            return Utf16String::adopt_raw(remainder);
    }
    return "(none)"_utf16;
}

GC::Ref<WebIDL::Promise> Internals::writing_suggestion_settled()
{
    auto& settings_object = window().relevant_settings_object();
    auto promise = WebIDL::create_promise_for(window());
    page().when_writing_suggestions_settled(GC::create_function(heap(), GC::captures(settings_object, promise), [](auto& settings_object, auto& promise) {
        HTML::TemporaryExecutionContext execution_context { settings_object };
        WebIDL::resolve_promise(promise);
    }));
    return promise;
}

GC::Ref<WebIDL::Promise> Internals::text_replacement_settled()
{
    auto& settings_object = window().relevant_settings_object();
    auto promise = WebIDL::create_promise_for(window());
    page().when_text_replacements_settled(GC::create_function(heap(), GC::captures(settings_object, promise), [](auto& settings_object, auto& promise) {
        HTML::TemporaryExecutionContext execution_context { settings_object };
        WebIDL::resolve_promise(promise);
    }));
    return promise;
}

GC::Ref<WebIDL::Promise> Internals::writing_suggestion_request_sent()
{
    auto& settings_object = window().relevant_settings_object();
    auto promise = WebIDL::create_promise_for(window());
    page().when_writing_suggestion_requested(GC::create_function(heap(), GC::captures(settings_object, promise), [](auto& settings_object, auto& promise) {
        HTML::TemporaryExecutionContext execution_context { settings_object };
        WebIDL::resolve_promise(promise);
    }));
    return promise;
}

GC::Ref<WebIDL::Promise> Internals::activate_spelling_menu_item(Bindings::SpellingMenuItem item, WebIDL::UnsignedLong guess_index)
{
    auto& settings_object = window().relevant_settings_object();
    auto promise = WebIDL::create_promise_for(window());
    auto action = [&] {
        switch (item) {
        case Bindings::SpellingMenuItem::None:
            return SpellingMenuActionForTesting::None;
        case Bindings::SpellingMenuItem::Guess:
            return SpellingMenuActionForTesting::Guess;
        case Bindings::SpellingMenuItem::Ignore:
            return SpellingMenuActionForTesting::IgnoreSpelling;
        case Bindings::SpellingMenuItem::Learn:
            return SpellingMenuActionForTesting::LearnSpelling;
        }
        VERIFY_NOT_REACHED();
    }();
    page().request_spelling_menu_action_for_testing(action, guess_index, GC::create_function(heap(), GC::captures(settings_object, promise), [](auto& settings_object, auto& promise, String menu) {
        HTML::TemporaryExecutionContext execution_context { settings_object };
        WebIDL::resolve_promise(promise, Utf16String::from_utf8(menu));
    }));
    return promise;
}

void Internals::copy_context_menu_image()
{
    page().copy_context_menu_image();
}

void Internals::toggle_media_context_menu_picture_in_picture()
{
    page().toggle_media_picture_in_picture_state();
}

void Internals::set_media_context_menu_playback_rate(double playback_rate)
{
    page().set_media_playback_rate(playback_rate);
}

// NB: Lends the report while the result keeps its node alive.
void Internals::hit_test(double x, double y, void* context, WebDriver::JSONNodeSteps steps)
{
    auto result = hit_test(x, y);
    if (!result.has_value()) {
        WebDriver::lend_json_nodes({}, context, steps);
        return;
    }
    JsonObject report;
    report.set("node"sv, result->dom_node()->unique_id().value());
    report.set("indexInNode"sv, result->index_in_node);
    WebDriver::lend_json_nodes(report, context, steps);
}

JsonObject Internals::recorded_async_scrolling_state()
{
    auto& document = window().associated_document();
    String json;
    Layout::RustFFI::render_state_recorded_async_scrolling_state_json(document.layout_node_arena().host(), &json, [](void* receiver, u8 const* bytes, size_t byte_count) {
        *static_cast<String*>(receiver) = MUST(String::from_utf8(StringView { bytes, byte_count }));
    });
    return MUST(JsonValue::from_string(json)).as_object();
}

// NB: The document that a scrolling state report names by its documentID, if it is still around.
static DOM::Node* document_of_scrolling_state_report(JsonObject const& report)
{
    auto document_id = report.get_i64("documentID"sv);
    if (!document_id.has_value())
        return nullptr;
    return DOM::Node::from_unique_id(UniqueNodeID { *document_id });
}

// NB: Why the steps of the Rust bindings could not list the properties of an object, PropertiesError in
//     Bindings/Rust/src/html/devtools_object_table.rs.
enum class DevToolsPropertiesError : u8 {
    None,
    Prototype,
    Properties,
    Property,
    UnknownObject,
};

// NB: The steps of the Rust bindings that list the prototype and the own properties of an object into the result.
using DevToolsPropertiesSteps = DevToolsPropertiesError (*)(void* context, WebView::DebuggerObjectProperties&);

// The reports of Internals that Bindings/Rust/src/internals/internals.rs lends to script as objects without a prototype.
extern "C" {
void web_internals_compare_layout_tree_with_full_rebuild(Internals&, void* context, WebDriver::JSONNodeSteps);
void web_internals_style_engine_counters(Internals&, void* context, WebDriver::JSONNodeSteps);
void web_internals_style_memory_report(Internals&, void* context, WebDriver::JSONNodeSteps);
void web_internals_layout_memory_report(Internals&, void* context, WebDriver::JSONNodeSteps);
DOM::Node* web_internals_compositor_scroll_state(Internals&, GC::Cell* scroller, void* context, WebDriver::JSONNodeSteps);
DOM::Node* web_internals_recorded_async_scrolling_state(Internals&, void* context, WebDriver::JSONNodeSteps);
void web_internals_take_input_trace(Internals&, void* context, WebDriver::JSONNodeSteps);
void web_internals_compositor_wheel_target_at(Internals&, double x, double y, double delta_x, double delta_y, void* context, WebDriver::JSONNodeSteps);
void web_internals_recorded_display_list_wheel_target_at(Internals&, double x, double y, double delta_x, double delta_y, void* context, WebDriver::JSONNodeSteps);
void web_internals_take_context_menu_request(Internals&, void* context, WebDriver::JSONNodeSteps);
void web_internals_hit_test(Internals&, double x, double y, void* context, WebDriver::JSONNodeSteps);
bool web_internals_image_animation_state_for_url(DOM::RustFFI::HookException*, Internals&, FlatPtr url, void* context, WebDriver::JSONNodeSteps);
void web_internals_active_media_session_state(Internals&, void* context, WebDriver::JSONNodeSteps);
void web_internals_now_playing_state_for_testing(Internals&, void* context, WebDriver::JSONNodeSteps);
DOM::Node* web_internals_node_with_unique_id(i64);
GC::ForeignCell* web_internals_devtools_objects(Internals&);
void web_internals_set_devtools_objects(Internals&, GC::ForeignCell&);
FlatPtr web_internals_json_text(void* context, WebDriver::JSONCloneSteps);
FlatPtr web_internals_devtools_properties_text(void* context, DevToolsPropertiesSteps, bool with_prototype);
GC::Cell* web_internals_world_realm_execution_context(Internals&, FlatPtr world_name);
GC::Cell* web_internals_create_world_script(HTML::EnvironmentSettingsObject&, GC::Cell& world_realm, FlatPtr source);
bool web_internals_has_pending_activity(Bindings::Wrappable&, DOM::Document*, Bindings::Wrappable& relevant_global);
HTML::Window* web_internals_window_of(HTML::WindowProxy*, Bindings::Wrappable*);
bool web_internals_window_has_destroyed_document(Bindings::Wrappable&);
u64 web_internals_active_timer_count(Internals&, HTML::Window&);
size_t web_internals_active_timer_ids(Internals&, HTML::Window&, i32* ids, size_t capacity);
}

GC::Cell* web_internals_world_realm_execution_context(Internals& internals, FlatPtr world_name)
{
    return internals.world_realm_execution_context(Utf16String::from_raw(world_name)).ptr();
}

// A classic script of the source, which the caller gives up, of the realm that the global object of the settings object
// has in a wrapper world other than the main one, as the content script of an extension is.
GC::Cell* web_internals_create_world_script(HTML::EnvironmentSettingsObject& settings, GC::Cell& world_realm, FlatPtr source)
{
    return HTML::ClassicScript::create({}, Utf16String::adopt_raw(source), settings, settings.api_base_url(), 1, HTML::ClassicScript::MutedErrors::No, HTML::ScriptRegistry::IsInlineSource::No, world_realm).ptr();
}

bool web_internals_has_pending_activity(Bindings::Wrappable& wrappable, DOM::Document* document, Bindings::Wrappable& relevant_global)
{
    auto* target = as_if<DOM::EventTarget>(wrappable);
    if (!target)
        return false;
    if (document)
        return document->window() && document->window()->has_pending_activity(*target);
    return HTML::relevant_window_or_worker_global_scope(as<DOM::EventTarget>(relevant_global)).has_pending_activity(*target);
}

HTML::Window* web_internals_window_of(HTML::WindowProxy* window_proxy, Bindings::Wrappable* wrappable)
{
    if (window_proxy)
        return window_proxy->window().ptr();
    return wrappable ? as_if<HTML::Window>(*wrappable) : nullptr;
}

bool web_internals_window_has_destroyed_document(Bindings::Wrappable& global)
{
    auto* window = as_if<HTML::Window>(global);
    return window && window->associated_document().has_been_destroyed();
}

u64 web_internals_active_timer_count(Internals& internals, HTML::Window& window)
{
    return internals.active_timer_count(window);
}

size_t web_internals_active_timer_ids(Internals& internals, HTML::Window& window, i32* ids, size_t capacity)
{
    auto active_timer_ids = internals.active_timer_ids(window);
    for (size_t index = 0; index < min(capacity, active_timer_ids.size()); ++index)
        ids[index] = active_timer_ids[index];
    return active_timer_ids.size();
}

extern "C" {

void web_internals_compare_layout_tree_with_full_rebuild(Internals& internals, void* context, WebDriver::JSONNodeSteps steps)
{
    WebDriver::lend_json_nodes(internals.compare_layout_tree_with_full_rebuild(), context, steps);
}

void web_internals_style_engine_counters(Internals& internals, void* context, WebDriver::JSONNodeSteps steps)
{
    WebDriver::lend_json_nodes(internals.style_engine_counters(), context, steps);
}

void web_internals_style_memory_report(Internals& internals, void* context, WebDriver::JSONNodeSteps steps)
{
    WebDriver::lend_json_nodes(internals.style_memory_report(), context, steps);
}

void web_internals_layout_memory_report(Internals& internals, void* context, WebDriver::JSONNodeSteps steps)
{
    WebDriver::lend_json_nodes(internals.layout_memory_report(), context, steps);
}

DOM::Node* web_internals_compositor_scroll_state(Internals& internals, GC::Cell* scroller, void* context, WebDriver::JSONNodeSteps steps)
{
    auto report = internals.compositor_scroll_state(scroller ? &as<DOM::Element>(*scroller) : nullptr);
    WebDriver::lend_json_nodes(report, context, steps);
    return document_of_scrolling_state_report(report);
}

DOM::Node* web_internals_recorded_async_scrolling_state(Internals& internals, void* context, WebDriver::JSONNodeSteps steps)
{
    auto report = internals.recorded_async_scrolling_state();
    WebDriver::lend_json_nodes(report, context, steps);
    return document_of_scrolling_state_report(report);
}

void web_internals_take_input_trace(Internals& internals, void* context, WebDriver::JSONNodeSteps steps)
{
    WebDriver::lend_json_nodes(internals.take_input_trace(), context, steps);
}

void web_internals_compositor_wheel_target_at(Internals& internals, double x, double y, double delta_x, double delta_y, void* context, WebDriver::JSONNodeSteps steps)
{
    WebDriver::lend_json_nodes(internals.compositor_wheel_target_at(x, y, delta_x, delta_y), context, steps);
}

void web_internals_recorded_display_list_wheel_target_at(Internals& internals, double x, double y, double delta_x, double delta_y, void* context, WebDriver::JSONNodeSteps steps)
{
    WebDriver::lend_json_nodes(internals.recorded_display_list_wheel_target_at(x, y, delta_x, delta_y), context, steps);
}

void web_internals_take_context_menu_request(Internals& internals, void* context, WebDriver::JSONNodeSteps steps)
{
    internals.take_context_menu_request(context, steps);
}

void web_internals_hit_test(Internals& internals, double x, double y, void* context, WebDriver::JSONNodeSteps steps)
{
    internals.hit_test(x, y, context, steps);
}

bool web_internals_image_animation_state_for_url(DOM::RustFFI::HookException* exception, Internals& internals, FlatPtr url, void* context, WebDriver::JSONNodeSteps steps)
{
    auto report = internals.image_animation_state_for_url(Utf16String::from_raw(url));
    if (report.is_error()) {
        DOM::store_hook_exception(*exception, report.release_error());
        return false;
    }
    WebDriver::lend_json_nodes(report.value(), context, steps);
    return true;
}

void web_internals_active_media_session_state(Internals& internals, void* context, WebDriver::JSONNodeSteps steps)
{
    WebDriver::lend_json_nodes(internals.active_media_session_state(), context, steps);
}

void web_internals_now_playing_state_for_testing(Internals& internals, void* context, WebDriver::JSONNodeSteps steps)
{
    WebDriver::lend_json_nodes(internals.now_playing_state_for_testing(), context, steps);
}

DOM::Node* web_internals_node_with_unique_id(i64 node_id)
{
    return DOM::Node::from_unique_id(UniqueNodeID { node_id });
}

GC::ForeignCell* web_internals_devtools_objects(Internals& internals)
{
    return internals.devtools_objects().ptr();
}

void web_internals_set_devtools_objects(Internals& internals, GC::ForeignCell& devtools_objects)
{
    internals.set_devtools_objects(devtools_objects);
}

// NB: The text of the JSON value that the steps of the Rust bindings append.
FlatPtr web_internals_json_text(void* context, WebDriver::JSONCloneSteps steps)
{
    return Utf16String::from_utf8(WebDriver::json_clone(context, steps).release_value().serialized()).into_raw();
}

// NB: What DevTools lists when an object is expanded, which the steps of the Rust bindings list: the names of its own
//     properties, and if asked for, the class of its prototype.
FlatPtr web_internals_devtools_properties_text(void* context, DevToolsPropertiesSteps steps, bool with_prototype)
{
    WebView::DebuggerObjectProperties properties;
    switch (steps(context, properties)) {
    case DevToolsPropertiesError::None:
        break;
    case DevToolsPropertiesError::Prototype:
        return "Unable to inspect object prototype"_utf16.into_raw();
    case DevToolsPropertiesError::Properties:
        return "Unable to inspect object properties"_utf16.into_raw();
    case DevToolsPropertiesError::Property:
        return "Unable to inspect object property"_utf16.into_raw();
    case DevToolsPropertiesError::UnknownObject:
        return "Unable to locate object"_utf16.into_raw();
    }

    JsonArray names;
    for (auto const& property : properties.properties)
        names.must_append(property.name.to_utf8());
    if (!with_prototype)
        return Utf16String::from_utf8(names.serialized()).into_raw();

    JsonObject result;
    result.set("properties"sv, move(names));
    if (auto const& prototype = properties.prototype; prototype.has_value())
        result.set("prototype"sv, prototype->type == WebView::DebuggerValueType::Object ? JsonValue { prototype->object_class } : JsonValue {});
    return Utf16String::from_utf8(result.serialized()).into_raw();
}
}

}
