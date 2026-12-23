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
#include <LibMediaCodecs/Limits.h>
#include <LibThreading/Thread.h>
#include <LibURL/Parser.h>
#include <LibWeb/Animations/RecordHandles.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/Bindings/PlatformObject.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/CSS/CSSGroupingRule.h>
#include <LibWeb/CSS/CSSImportRule.h>
#include <LibWeb/CSS/CSSNestedDeclarations.h>
#include <LibWeb/CSS/CSSStyleRule.h>
#include <LibWeb/CSS/ComputedValues.h>
#include <LibWeb/CSS/CustomPropertyData.h>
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
#include <LibWeb/DOM/NodeList.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/DOMURL/DOMURL.h>
#include <LibWeb/Dump.h>
#include <LibWeb/Fetch/Fetching/ClientContextSnapshots.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/Geolocation/Geolocation.h>
#include <LibWeb/Geometry/DOMRect.h>
#include <LibWeb/HTML/AutoplaySettings.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/DecodedImageData.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/EventLoop/TaskQueue.h>
#include <LibWeb/HTML/HTMLElement.h>
#include <LibWeb/HTML/HTMLIFrameElement.h>
#include <LibWeb/HTML/HTMLImageElement.h>
#include <LibWeb/HTML/HTMLMediaElement.h>
#include <LibWeb/HTML/HistoryExecutor.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/HTML/MessagePort.h>
#include <LibWeb/HTML/Navigable.h>
#include <LibWeb/HTML/Scripting/Agent.h>
#include <LibWeb/HTML/Scripting/ClassicScript.h>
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
#include <LibWeb/Loader/SourceHighlighter.h>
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
#include <LibWebCommon/Bindings/Internals.h>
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

static GC::RootVector<GC::Ref<DOM::Element>> elements_with_attribute_value(DOM::Document& document, Utf16FlyString const& local_name, Utf16FlyString const& attribute_name, Utf16View value)
{
    GC::RootVector<GC::Ref<DOM::Element>> elements;
    document.for_each_in_subtree_of_type<DOM::Element>([&](DOM::Element& element) {
        auto attribute_value = element.get_attribute_value(attribute_name);
        if (element.local_name() == local_name && attribute_value.utf16_view().equals_ignoring_ascii_case(value))
            elements.append(element);
        return TraversalDecision::Continue;
    });
    return elements;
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
    auto collect_references = [&document](Utf16View type) -> WebIDL::ExceptionOr<JsonArray> {
        JsonArray references;
        for (auto const& reference_element : elements_with_attribute_value(*document, HTML::TagNames::link, HTML::AttributeNames::rel, type)) {
            auto href = reference_element->get_attribute_value(HTML::AttributeNames::href);
            auto url = document->encoding_parse_url(href);
            if (!url.has_value())
                return WebIDL::OperationError::create(Utf16String::formatted("Failed to construct URL for '{}'", href));
            references.must_append(url->to_string());
        }
        return references;
    };
    metadata.set("match_references"sv, TRY(collect_references(u"match"sv)));
    metadata.set("mismatch_references"sv, TRY(collect_references(u"mismatch"sv)));

    // Collect all <meta name="fuzzy" content=".."> values.
    JsonArray fuzzy_configurations;
    for (auto const& fuzzy_element : elements_with_attribute_value(*document, HTML::TagNames::meta, HTML::AttributeNames::name, u"fuzzy"sv)) {
        auto content = fuzzy_element->get_attribute_value(HTML::AttributeNames::content);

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

void Internals::release_memory()
{
    heap().collect_garbage_and_return_memory_to_system();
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

WebIDL::ExceptionOr<Utf16String> Internals::set_time_zone(Utf16String const& time_zone)
{
    auto current_time_zone = Core::TimeZone::current_time_zone();

    if (auto result = Core::TimeZone::set_current_time_zone(time_zone); result.is_error())
        return WebIDL::OperationError::create(Utf16String::formatted("Could not set time zone: {}", result.error()));

    Bindings::clear_javascript_system_time_zone_cache();
    return current_time_zone;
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
        DOM::RustFFI::rust_html_focus(&target, DOM::RustFFI::ScrollIntoViewOnFocus::Yes, DOM::RustFFI::RequestedFocusVisibility::Unspecified);
        Array<TextEditingCommand, 1> editing_commands { TextEditingCommand { command.type, extend_selection } };
        page().handle_keydown(UIEvents::KeyCode::Key_A, UIEvents::Mod_Ctrl, 'a', false, false, false, editing_commands, true);
        return {};
    }
    return WebIDL::SimpleException { WebIDL::SimpleExceptionType::TypeError, "Unknown text editing command"_utf16 };
}

void Internals::send_text(HTML::HTMLElement& target, Utf16String const& text, WebIDL::UnsignedShort modifiers)
{
    auto& page = this->page();
    DOM::RustFFI::rust_html_focus(&target, DOM::RustFFI::ScrollIntoViewOnFocus::Yes, DOM::RustFFI::RequestedFocusVisibility::Unspecified);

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

void Internals::mouse_event_through_ui_process(Bindings::MouseEventThroughUIProcessType type, double x, double y, MouseEventOptions const& options, GC::Ref<WebIDL::Promise> promise)
{
    auto event = mouse_event_through_ui_process_at(mouse_event_type_from(type), x, y);
    event.button = button_from_unsigned_short(options.button);
    if (options.buttons)
        event.buttons = static_cast<UIEvents::MouseButton>(*options.buttons);
    else if (event.type == Web::MouseEvent::Type::MouseDown)
        event.buttons = event.button;
    event.modifiers = static_cast<UIEvents::KeyModifier>(options.modifiers);
    event.click_count = options.click_count;
    if (auto const* movement = options.locked_pointer_movement) {
        auto device_pixels_per_css_pixel = page().client().device_pixels_per_css_pixel();
        event.locked_pointer_movement = Gfx::FloatPoint { movement->x * device_pixels_per_css_pixel, movement->y * device_pixels_per_css_pixel };
    }
    auto pointer_type = options.pointer ? Utf16String::from_raw(options.pointer->pointer_type) : Utf16String {};
    if (pointer_type == u"pen"sv || pointer_type == u"touch"sv) {
        auto const& init = *options.pointer;
        PointerProperties properties;
        properties.pointer_id = init.pointer_id;
        properties.pointer_type = pointer_type == u"touch"sv ? PointerType::Touch : PointerType::Pen;
        properties.width = init.width;
        properties.height = init.height;
        properties.pressure = init.pressure;
        properties.tangential_pressure = init.tangential_pressure;
        properties.tilt_x = init.tilt_x ? *init.tilt_x : 0;
        properties.tilt_y = init.tilt_y ? *init.tilt_y : 0;
        properties.twist = init.twist;
        properties.altitude_angle = init.altitude_angle ? *init.altitude_angle : AK::Pi<double> / 2;
        properties.azimuth_angle = init.azimuth_angle ? *init.azimuth_angle : 0;
        event.pointer_data = PointerInputData { properties };
    }
    Vector<Web::MouseEvent> events;
    events.append(move(event));
    send_mouse_events_through_ui_process(move(events), promise);
}

void Internals::wheel_through_ui_process(double x, double y, double delta_x, double delta_y, bool precise, Bindings::ScrollGesturePhase phase, Optional<double> ticks_x, Optional<double> ticks_y, WebIDL::UnsignedShort modifiers, GC::Ref<WebIDL::Promise> promise)
{
    auto event = mouse_event_through_ui_process_at(Web::MouseEvent::Type::MouseWheel, x, y);
    event.modifiers = static_cast<Web::UIEvents::KeyModifier>(modifiers);
    event.wheel_delta_x = delta_x;
    event.wheel_delta_y = delta_y;
    event.wheel_delta_precision = wheel_delta_precision_from(precise);
    event.wheel_tick_120ths_x = wheel_tick_120ths_from(ticks_x, delta_x, event.wheel_delta_precision);
    event.wheel_tick_120ths_y = wheel_tick_120ths_from(ticks_y, delta_y, event.wheel_delta_precision);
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
    DOM::RustFFI::rust_html_focus(&target, DOM::RustFFI::ScrollIntoViewOnFocus::Yes, DOM::RustFFI::RequestedFocusVisibility::Unspecified);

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

CSSPixelRect Internals::last_select_picker_anchor()
{
    return page().last_select_dropdown_rect();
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
    DOM::RustFFI::rust_html_focus(&target, DOM::RustFFI::ScrollIntoViewOnFocus::Yes, DOM::RustFFI::RequestedFocusVisibility::Unspecified);

    page().handle_keydown(key_code, modifiers, code_point, false, false, false, {}, false, {}, physical_key, unmodified_key);
    page().handle_keyup(key_code, modifiers, code_point, false, physical_key, unmodified_key);
}

void Internals::paste(HTML::HTMLElement& target, Utf16String const& text)
{
    auto& page = this->page();
    DOM::RustFFI::rust_html_focus(&target, DOM::RustFFI::ScrollIntoViewOnFocus::Yes, DOM::RustFFI::RequestedFocusVisibility::Unspecified);

    if (auto navigable = page.hosted_focused_navigable())
        navigable->paste(text);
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

void Internals::wheel(double x, double y, double delta_x, double delta_y, bool precise, Bindings::ScrollGesturePhase phase, Optional<double> ticks_x, Optional<double> ticks_y, GC::Ref<WebIDL::Promise> promise)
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
    auto wheel_tick_120ths_x = wheel_tick_120ths_from(ticks_x, delta_x, wheel_delta_precision);
    auto wheel_tick_120ths_y = wheel_tick_120ths_from(ticks_y, delta_y, wheel_delta_precision);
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

GC::Ref<WebIDL::Promise> Internals::delete_all_cookies()
{
    auto promise = WebIDL::create_promise_for(window());
    auto const& document = window().associated_document();

    page().client().page_did_delete_all_cookies(document.url(), GC::create_function(heap(), GC::captures(promise), [](auto& promise, bool success) {
        HTML::TemporaryExecutionContext execution_context { WebIDL::promise_relevant_settings_object(*promise), HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };
        if (success)
            WebIDL::resolve_promise(*promise);
        else
            WebIDL::reject_promise(*promise, "Could not delete cookies"_utf16);
    }));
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
    page().client().page_did_make_request_for_testing("set-disk-cache-enabled-for-navigations"sv, Vector<String> { enabled ? "true"_string : "false"_string });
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

void Internals::begin_layout_trace(bool tree_builds)
{
    // A script reads the render state, which waits for a frame in flight.
    Layout::ForcedReadScope read { window().associated_document() };
    Layout::RustFFI::render_state_begin_layout_trace(window().associated_document().layout_node_arena().host(), [](Layout::RustFFI::DocumentHost const* host, Layout::BegunRead const* read, Compositing::RustFFI::NodeSlotId slot, void* sink, void (*append)(void*, u8 const*, size_t)) {
            auto const& node = *static_cast<Layout::Node const*>(Layout::RustFFI::render_state_node_shell_if_live(host, read, slot));
            DOM::RustFFI::rust_layout_row_describe(&node.document(), host, read, slot, sink, append); }, tree_builds);
}

void Internals::update_layout_for_testing()
{
    window().associated_document().update_layout(DOM::UpdateLayoutReason::InternalsLayoutTest);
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

static bool can_deliver_audio_frames(MediaCapture::MediaStreamTrack& track, u32 sample_rate, size_t sample_count, u32 channels)
{
    if (!track.is_audio() || track.media().device_id().has_value() || Media::audio_sample_rate_is_outside_limits(sample_rate))
        return false;
    return channels != 0 && channels <= 2 && sample_count % channels == 0 && sample_count / channels <= sample_rate;
}

void Internals::deliver_audio_frames(MediaCapture::MediaStreamTrack& track, u32 sample_rate, ReadonlySpan<float> samples, u32 channels)
{
    if (!can_deliver_audio_frames(track, sample_rate, samples.size(), channels))
        return;
    track.media().deliver_audio_frames(samples.data(), samples.size() / channels, static_cast<u8>(channels), sample_rate, MonotonicTime::now());
}

void Internals::deliver_audio_frames_while_main_thread_is_blocked(MediaCapture::MediaStreamTrack& track, u32 sample_rate, ReadonlySpan<float> samples, u32 channels)
{
    static constexpr u32 BLOCK_DURATION_MS = 10;

    if (!can_deliver_audio_frames(track, sample_rate, samples.size(), channels))
        return;
    auto producer = Threading::Thread::construct("Audio Producer"sv, [samples, fanout = track.media().audio_fanout(), sample_rate, channels] -> intptr_t {
        size_t const samples_per_block = sample_rate * BLOCK_DURATION_MS / 1000 * channels;
        for (size_t offset = 0; offset < samples.size(); offset += samples_per_block) {
            auto block = samples.slice(offset, min(samples_per_block, samples.size() - offset));
            fanout->deliver(block.data(), block.size() / channels, static_cast<u8>(channels), sample_rate, MonotonicTime::now());
            MUST(Core::System::sleep_ms(BLOCK_DURATION_MS));
        }
        return 0;
    });
    producer->start();
    (void)producer->join();
}

WebIDL::ExceptionOr<GC::Ref<MediaCapture::MediaStreamTrack>> Internals::create_encoded_video_track(ReadonlyBytes media)
{
    static constexpr AK::Duration DEFAULT_FRAME_DURATION = AK::Duration::from_milliseconds(33);

    auto invalid_media = [] {
        return WebIDL::SimpleException { WebIDL::SimpleExceptionType::TypeError, "The media has no video track that can be read"_utf16 };
    };

    auto client = MediaClient::Client::acquire();
    if (client.is_error())
        return invalid_media();
    auto frames = client.value()->demux_video_frames(media);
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
    track->media().set_encoded_video_source(source);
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

void Internals::resize_window(i32 width, i32 height)
{
    page().client().page_did_request_resize_window({ width, height }, nullptr);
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

Utf16String Internals::dump_display_list(Painting::DisplayListDumpOptions const& options)
{
    return window().associated_document().dump_display_list(options);
}

Utf16String Internals::dump_display_list_changes(bool raw_node_indices)
{
    auto& document = window().associated_document();
    auto jsonl = document.dump_display_list({ .raw_node_indices = raw_node_indices, .jsonl = true }).to_utf8();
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

    auto serialized_history = document.page().client().page_did_make_request_for_testing("ui-process-session-history"sv, {});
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

bool Internals::has_populated_document(HTML::HTMLIFrameElement& iframe)
{
    auto navigable = iframe.content_navigable();
    if (!navigable)
        return false;
    return window().associated_document().page().client().page_did_request_has_populated_document_for_testing(navigable->id());
}

Vector<String> Internals::documents_in_this_process()
{
    Vector<String> urls;
    for (auto const& document : HTML::main_thread_event_loop().documents_in_this_event_loop_matching([](auto const&) { return true; }))
        urls.append(document->url().serialize());
    return urls;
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
    page().client().page_did_make_request_for_testing("reset-gamepad-access"sv, {});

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
    page().client().page_did_make_request_for_testing("set-system-visibility-state"sv, Vector<String> { "visible"_string });
}

void Internals::set_highlighted_node(GC::Ptr<DOM::Node> node)
{
    window().associated_document().set_highlighted_node(node, {});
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

static Utf16String permission_state_to_string(PermissionsAPI::PermissionState state)
{
    switch (state) {
    case PermissionsAPI::PermissionState::Granted:
        return "granted"_utf16;
    case PermissionsAPI::PermissionState::Denied:
        return "denied"_utf16;
    case PermissionsAPI::PermissionState::Prompt:
        return "prompt"_utf16;
    }
    VERIFY_NOT_REACHED();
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
        WebIDL::resolve_promise(promise, permission_state_to_string(state));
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

static StringView display_capture_outcome_description(Page::DisplayCaptureOutcome const& outcome)
{
    return outcome.visit(
        [](ScreenCapture::DisplayCaptureGrant const& grant) {
            switch (grant.kind) {
            case ScreenCapture::SurfaceKind::Monitor:
                return "granted monitor"sv;
            case ScreenCapture::SurfaceKind::Window:
                return "granted window"sv;
            }
            VERIFY_NOT_REACHED();
        },
        [](ScreenCapture::DisplayCaptureDenial denial) {
            switch (denial) {
            case ScreenCapture::DisplayCaptureDenial::CancelledByUser:
                return "denied cancelled-by-user"sv;
            case ScreenCapture::DisplayCaptureDenial::NotAllowed:
                return "denied not-allowed"sv;
            case ScreenCapture::DisplayCaptureDenial::NotAvailable:
                return "denied not-available"sv;
            case ScreenCapture::DisplayCaptureDenial::AnotherRequestPending:
                return "denied another-request-pending"sv;
            case ScreenCapture::DisplayCaptureDenial::Failed:
                return "denied failed"sv;
            }
            VERIFY_NOT_REACHED();
        });
}

WebIDL::ExceptionOr<GC::Ref<WebIDL::Promise>> Internals::request_display_capture(bool monitors, bool windows)
{
    if (!monitors && !windows)
        return WebIDL::SimpleException { .type = WebIDL::SimpleExceptionType::TypeError, .message = "A display capture request offers monitors, windows, or both"_utf16 };

    auto promise = WebIDL::create_promise_for(window());
    auto& document = window().associated_document();
    auto& settings = document.relevant_settings_object();
    auto show_cursor = true;
    page().request_display_capture(document.id(), { .offer_monitors = monitors, .offer_windows = windows }, show_cursor, GC::create_function(heap(), GC::captures(settings, promise), [](auto& settings, auto& promise, Page::DisplayCaptureOutcome outcome) {
        HTML::TemporaryExecutionContext execution_context { settings };
        WebIDL::resolve_promise(promise, Utf16String::from_utf8_without_validation(display_capture_outcome_description(outcome)));
    }));
    return promise;
}

bool Internals::audio_capture_is_pending()
{
    return Audio::ClientConnection::capture_is_pending_for_testing();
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

bool Internals::media_element_is_fetching(HTML::HTMLMediaElement& element)
{
    return element.is_fetching();
}

GC::Ref<WebIDL::Promise> Internals::wait_for_media_session_artwork()
{
    auto promise = WebIDL::create_promise_for(window());
    window().page().active_media_session_tracker().when_artwork_settled(promise);
    return promise;
}

void Internals::trigger_media_session_action(Bindings::MediaSessionAction action, Optional<double> seek_offset, Optional<double> seek_time, Optional<bool> fast_seek)
{
    window().page().handle_media_session_action(action, seek_offset, seek_time, fast_seek);
}

void Internals::trigger_now_playing_action_for_testing(Bindings::MediaSessionAction action, Optional<double> seek_offset, Optional<double> seek_time, Optional<bool> fast_seek)
{
    window().page().client().page_did_trigger_now_playing_action_for_testing(action, seek_offset, seek_time, fast_seek);
}

static StringView media_session_playback_state_to_string(Bindings::MediaSessionPlaybackState state)
{
    switch (state) {
    case Bindings::MediaSessionPlaybackState::None:
        return "none"sv;
    case Bindings::MediaSessionPlaybackState::Paused:
        return "paused"sv;
    case Bindings::MediaSessionPlaybackState::Playing:
        return "playing"sv;
    }
    VERIFY_NOT_REACHED();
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
    object.set("playbackState"sv, media_session_playback_state_to_string(state->playback_state));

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
        actions.must_append(MediaSession::MediaSession::action_to_string(action).to_utf8());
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

unsigned long Internals::camera_capture_stream_count()
{
    return Camera::ClientConnection::capture_stream_count_for_testing();
}

WebIDL::UnsignedLongLong Internals::picture_in_picture_window_page_id()
{
    auto window = page().picture_in_picture_controller().open_window();
    VERIFY(window);
    return window->traversable().active_document()->page().client().id().value();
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

void Internals::inject_hover_pointer(double x, double y, Optional<double> frame_time_ms, Optional<u64> input_event_id, u32 buttons)
{
    auto& document = window().associated_document();
    auto device_pixels_per_css_pixel = page().client().device_pixels_per_css_pixel();
    auto frame_time = frame_time_ms.has_value() ? document.relevant_settings_object().time_origin() + *frame_time_ms : HighResolutionTime::unsafe_shared_current_time();
    Layout::RustFFI::document_host_inject_pointer(document.layout_node_arena().host(), static_cast<float>(x * device_pixels_per_css_pixel), static_cast<float>(y * device_pixels_per_css_pixel), buttons, static_cast<i64>(frame_time * 1'000'000.0), input_event_id.value_or(0));
}

void Internals::note_animated_content_moved_under_pointer(double frame_time_ms)
{
    auto& document = window().associated_document();
    auto frame_time = document.relevant_settings_object().time_origin() + frame_time_ms;
    if (auto navigable = document.navigable())
        navigable->event_handler().note_animated_content_moved_under_pointer(static_cast<i64>(frame_time * 1'000'000.0));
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

    // NB: What the elements hold of style on the C++ side: the installed style view each carries. The custom-property
    //     environments they hold are the style engine's stores.
    u64 installed_style_bytes = 0;
    document.for_each_in_inclusive_subtree_of_type<DOM::Element>([&](DOM::Element&) {
        installed_style_bytes += sizeof(CSS::InstalledStyle);
        return TraversalDecision::Continue;
    });
    define(owners, "cppInstalledStyles"sv, installed_style_bytes);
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

void Internals::begin_rendering_trace()
{
    HTML::main_thread_event_loop().begin_rendering_trace();
}

String Internals::take_rendering_trace()
{
    return HTML::main_thread_event_loop().take_rendering_trace();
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

Utf16String Internals::dump_style_records(GC::Ptr<DOM::Node> root, bool custom_property_environments, bool layout, bool groups)
{
    auto& document = window().associated_document();
    Layout::ForcedReadScope read { document };
    if (layout)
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
            if (custom_property_environments && record != 0) {
                auto environment = element->installed_style().custom_property_environment();
                builder.appendff(" environment {}", environment ? number(environment_numbers, environment) : 0);
            }
            if (layout) {
                auto const* layout_node = element->layout_node(read);
                if (!layout_node)
                    builder.append(", no box"sv);
                else if (auto layout_record = layout_node->style_record_identity().value())
                    builder.appendff(", box record {}", number(record_numbers, layout_record));
                else
                    builder.append(", box holds no record"sv);
            }
            if (groups) {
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
    page().client().page_did_make_request_for_testing("set-system-focus"sv, Vector<String> { has_focus ? "true"_string : "false"_string });
    page().client().set_has_focus(has_focus);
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

String Internals::highlighted_source(DOM::Document const& document) const
{
    return highlight_source(document.url(), document.base_url(), document.source().to_utf8(), Syntax::Language::HTML);
}

Vector<Utf16String> Internals::debugger_sources(DOM::Document const& document) const
{
    Vector<Utf16String> sources;
    auto const& registry = document.script_registry();
    auto source = document.source();
    for (auto const& entry : registry.scripts()) {
        if (auto content = registry.script_content(entry.key, source.utf16_view()); content.has_value())
            sources.append(move(content->text));
    }
    return sources;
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

GC::Ref<Streams::ReadableStream> Internals::create_stream_pulling_from_bytes(ReadonlyBytes bytes, WebIDL::UnsignedLong pull_size)
{
    auto& settings_object = HTML::relevant_settings_object(window());
    auto stream = Streams::ReadableStream::create(settings_object);
    auto unpulled = make_ref_counted<UnpulledBytes>(MUST(ByteBuffer::copy(bytes)));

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

Optional<Utf16String> Internals::dictionary_lookup_at(double x, double y)
{
    auto& page = this->page();
    auto lookup = page.dictionary_lookup(page.css_to_device_point({ x, y }));
    if (!lookup.has_value())
        return {};
    return Utf16String::from_utf8(lookup->text);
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
GC::ForeignCell* web_internals_devtools_objects(Internals&);
void web_internals_set_devtools_objects(Internals&, GC::ForeignCell&);
FlatPtr web_internals_json_text(void* context, WebDriver::JSONCloneSteps);
FlatPtr web_internals_devtools_properties_text(void* context, DevToolsPropertiesSteps, bool with_prototype);
GC::Cell* web_internals_world_realm_execution_context(Internals&, FlatPtr world_name);
GC::Cell* web_internals_create_world_script(HTML::EnvironmentSettingsObject&, GC::Cell& world_realm, FlatPtr source);
bool web_internals_has_pending_activity(Bindings::Wrappable&, DOM::Document*, Bindings::Wrappable& relevant_global);
HTML::Window* web_internals_window_of(HTML::WindowProxy*, Bindings::Wrappable*);
bool web_internals_window_has_destroyed_document(Bindings::Wrappable&);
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

// NB: Called by the Rust bindings, in Libraries/LibWeb/Bindings/Rust/src/internals/internals.rs.
extern "C" {
void web_internals_mouse_down(Internals&, double x, double y, WebIDL::UnsignedShort click_count, WebIDL::UnsignedShort button, WebIDL::UnsignedShort modifiers, WebIDL::UnsignedShort const* buttons);
void web_internals_mouse_up(Internals&, double x, double y, WebIDL::UnsignedShort button, WebIDL::UnsignedShort modifiers, WebIDL::UnsignedShort buttons);
void web_internals_mouse_move(Internals&, double x, double y, WebIDL::UnsignedShort modifiers, WebIDL::UnsignedShort buttons);
void web_internals_mouse_leave(Internals&);
void web_internals_mouse_cancel(Internals&);
void web_internals_click(Internals&, double x, double y, WebIDL::UnsignedShort click_count, WebIDL::UnsignedShort button, WebIDL::UnsignedShort modifiers);
void web_internals_click_and_hold(Internals&, double x, double y, WebIDL::UnsignedShort click_count, WebIDL::UnsignedShort button, WebIDL::UnsignedShort modifiers);
void web_internals_pinch(Internals&, double x, double y, double scale_delta, WebIDL::UnsignedShort modifiers);
void web_internals_pinch_through_ui_process(Internals&, double x, double y, double scale_delta, bool continues_gesture);
void web_internals_reset_zoom(Internals&);
void web_internals_send_text(Internals&, GC::Cell& target, FlatPtr text, WebIDL::UnsignedShort modifiers);
void web_internals_send_text_through_ui_process(Internals&, FlatPtr text);
void web_internals_send_key_through_ui_process(Internals&, FlatPtr key_name, WebIDL::UnsignedShort modifiers);
void web_internals_send_key(Internals&, GC::Cell& target, FlatPtr key_name, WebIDL::UnsignedShort modifiers, WebIDL::UnsignedLong repeat_count);
void web_internals_send_key_at_position(Internals&, GC::Cell& target, FlatPtr position_key_name, FlatPtr character, WebIDL::UnsignedShort modifiers, FlatPtr unmodified_character);
bool web_internals_send_text_editing_command(DOM::RustFFI::HookException*, Internals&, GC::Cell& target, FlatPtr command_name, bool extend_selection);
void web_internals_paste(Internals&, GC::Cell& target, FlatPtr text);
void web_internals_commit_text(Internals&);
void web_internals_set_marked_text_from_input_method(Internals&, FlatPtr text);
void web_internals_commit_text_from_input_method(Internals&, FlatPtr text, WebIDL::Long replacement_start, WebIDL::Long replacement_length);
void web_internals_unmark_text_from_input_method(Internals&);
FlatPtr web_internals_data_list_suggestions(Internals&);
void web_internals_choose_data_list_suggestion(Internals&, WebIDL::UnsignedLong index);
FlatPtr web_internals_select_picker_items(Internals&);
void web_internals_last_select_picker_anchor(Internals&, double& x, double& y, double& width, double& height);
void web_internals_choose_select_picker_item(Internals&, FlatPtr label);
WebIDL::UnsignedLong web_internals_select_picker_item_id(Internals&, FlatPtr label);
WebIDL::UnsignedLongLong web_internals_select_picker_request_id(Internals&);
void web_internals_complete_select_picker(Internals&, WebIDL::UnsignedLongLong request_id, WebIDL::UnsignedLong item_id);
FlatPtr web_internals_hovered_link(Internals&);
FlatPtr web_internals_current_cursor(Internals&);
FlatPtr web_internals_current_cursor_pixel(Internals&, i32 x, i32 y);
FlatPtr web_internals_drag_image_rect(Internals&);
FlatPtr web_internals_drag_image_pixel(Internals&, i32 x, i32 y);
FlatPtr web_internals_theme_color(Internals&);
FlatPtr web_internals_selected_text_for_clipboard(Internals&);
void web_internals_find_in_page(Internals&, FlatPtr query, bool highlight_all, bool case_sensitive, bool dim_page);
void web_internals_find_in_page_next_match(Internals&);
void web_internals_find_in_page_end(Internals&);
bool web_internals_is_dimmed_for_find_in_page(Internals&);
bool web_internals_set_clipboard_file(DOM::RustFFI::HookException*, Internals&, FlatPtr name, FlatPtr mime_type, FlatPtr data);
void web_internals_set_clipboard_text(Internals&, FlatPtr text);
bool web_internals_simulate_drag_start(DOM::RustFFI::HookException*, Internals&, double x, double y, FlatPtr mime_type, FlatPtr contents);
void web_internals_simulate_drag_move(Internals&, double x, double y);
void web_internals_simulate_drop(Internals&, double x, double y);
FlatPtr web_internals_get_computed_role(Internals&, GC::Cell& element);
FlatPtr web_internals_get_computed_label(Internals&, GC::Cell& element);
FlatPtr web_internals_get_computed_aria_level(Internals&, GC::Cell& element);
void web_internals_set_accessibility_focus_target(Internals&, GC::Cell& element);
void web_internals_set_accessibility_interested(Internals&);
void web_internals_set_listen_for_dom_mutations(Internals&);
void web_internals_clear_storage_for_testing(Internals&, FlatPtr type);
WebIDL::Promise* web_internals_delete_all_cookies(Internals&);
bool web_internals_set_http_memory_cache_enabled(Internals&, bool enabled);
bool web_internals_remove_css_by_handle(Internals&, WebIDL::UnsignedLongLong handle);
bool web_internals_compiled_script_cache_contains(Internals&, FlatPtr url);
bool web_internals_set_disk_cache_enabled_for_navigations(Internals&, bool enabled);
void web_internals_simulate_request_server_connection_loss(Internals&);
bool web_internals_send_bad_ipc_message_for_testing(DOM::RustFFI::HookException*, Internals&, FlatPtr kind);
bool web_internals_set_content_blockers(DOM::RustFFI::HookException*, Internals&, FlatPtr patterns);
bool web_internals_set_site_compatibility_data(DOM::RustFFI::HookException*, Internals&, FlatPtr source);
void web_internals_set_content_blocking_enabled(Internals&, bool enabled);
u16 web_internals_get_echo_server_port();
u16 web_internals_get_https_echo_server_port();
bool web_internals_set_hsts_policy(DOM::RustFFI::HookException*, Internals&, FlatPtr domain, u64 max_age, bool include_sub_domains);
bool web_internals_ingest_hsts_header(DOM::RustFFI::HookException*, Internals&, FlatPtr url, FlatPtr header_value);
WebIDL::Promise* web_internals_is_known_hsts_host(Internals&, FlatPtr domain);
void web_internals_copy_context_menu_image(Internals&);
void web_internals_toggle_media_context_menu_picture_in_picture(Internals&);
void web_internals_set_media_context_menu_playback_rate(Internals&, double playback_rate);
void web_internals_set_autoplay_policy(Internals&, FlatPtr policy);
FlatPtr web_internals_picture_in_picture_window_state(Internals&);
bool web_internals_audio_capture_is_pending(Internals&);
bool web_internals_media_element_is_fetching(Internals&, GC::Cell& element);
WebIDL::Promise* web_internals_wait_for_media_session_artwork(Internals&);
bool web_internals_document_is_playing_audio(Internals&, GC::Cell& document);
u32 web_internals_camera_capture_stream_count(Internals&);
u64 web_internals_picture_in_picture_window_page_id(Internals&);
u64 web_internals_audio_capture_stream_count(Internals&);
void web_internals_tab_audibility_transitions(Internals&, void* transitions, void (*append)(void*, FlatPtr));
bool web_internals_media_element_video_sink_is_ticking(Internals&, GC::Cell& element);
void web_internals_disconnect_media_server(Internals&);
void web_internals_disconnect_audio_server(Internals&);
FlatPtr web_internals_dump_accessibility_tree(Internals&);
FlatPtr web_internals_accessibility_character_offsets(Internals&, GC::Cell& node);
FlatPtr web_internals_dump_accessibility_node_data(Internals&, GC::Cell& node);
FlatPtr web_internals_accessibility_cached_text_mismatches(Internals&);
FlatPtr web_internals_accessibility_cached_record_mismatches(Internals&);
FlatPtr web_internals_accessibility_cached_geometry_mismatches(Internals&);
FlatPtr web_internals_accessibility_change_tracking_mismatches(Internals&);
FlatPtr web_internals_accessibility_last_change_size(Internals&);
FlatPtr web_internals_dump_layout_tree(Internals&, GC::Cell& node);
FlatPtr web_internals_dump_stacking_context_tree(Internals&);
FlatPtr web_internals_stacking_context_structure_verification_report(Internals&);
FlatPtr web_internals_dump_gc_graph(Internals&);
FlatPtr web_internals_heap_census(Internals&);
FlatPtr web_internals_dump_session_history(Internals&);
bool web_internals_has_populated_document(Internals&, GC::Cell& iframe);
void web_internals_documents_in_this_process(Internals&, void* urls, void (*append)(void*, FlatPtr));
WebIDL::Promise* web_internals_flush_session_history_traversal_queue(Internals&);
void web_internals_exhaust_navigation_rate_limit(Internals&);
FlatPtr web_internals_document_source(Internals&, GC::Cell& document);
FlatPtr web_internals_highlighted_source(Internals&, GC::Cell& document);
void web_internals_debugger_sources(Internals&, GC::Cell& document, void* sources, void (*append)(void*, FlatPtr));
void web_internals_pump_gamepad_events(Internals&);
void web_internals_begin_rendering_trace(Internals&);
FlatPtr web_internals_take_rendering_trace(Internals&);
void web_internals_set_manual_rendering_opportunities(Internals&, bool enabled);
void web_internals_inject_rendering_opportunity(Internals&, double frame_time_ms, double const* cadence_ms, bool display_tick);
void web_internals_inject_hover_pointer(Internals&, double x, double y, double const* frame_time_ms, u64 const* input_event_id, u32 buttons);
void web_internals_note_animated_content_moved_under_pointer(Internals&, double frame_time_ms);
u64 web_internals_queue_mouse_move(Internals&, double x, double y, u32 buttons);
void web_internals_move_hover_pointer(Internals&, double x, double y, u64 const* input_event_id);
FlatPtr web_internals_frame_scheduler_state(Internals&);
void web_internals_synchronize_compositor(Internals&);
void web_internals_hold_next_frame(Internals&, FlatPtr hold);
FlatPtr web_internals_last_frame_presented_by(Internals&, GC::Cell& document);
FlatPtr web_internals_display_list_window_scroll_positions(Internals&, GC::Cell& document);
bool web_internals_last_frame_keyboard_scroll_state_is_current(Internals&);
void web_internals_release_held_frame(Internals&);
bool web_internals_rendering_update_holds_tasks_of(Internals&, GC::Cell& document);
void web_internals_update_compositor_animations(Internals&);
bool web_internals_run_empty_animation_style_update_for_testing(Internals&);
void web_internals_arm_compositor_animation_timers_for_testing(Internals&);
void web_internals_fire_compositor_animation_wakeup_for_testing(Internals&, double frame_time_ms);
void web_internals_force_visual_context_tree_rebuild_on_next_compositor_animation_update_for_testing(Internals&);
void web_internals_request_reentrant_animation_style_flush_for_testing(Internals&, GC::Cell& node);
void web_internals_request_full_layout_tree_update(Internals&);
void web_internals_signal_test_is_done(Internals&, FlatPtr text);
void web_internals_force_incompatible_visual_context_tree_rebuild(Internals&);
void web_internals_set_force_dark_enabled(Internals&, bool enabled);
void web_internals_set_show_line_box_borders(Internals&, bool enabled);
void web_internals_set_force_dark_thresholds(Internals&, i32 foreground, i32 background);
FlatPtr web_internals_dump_visual_context_nodes(Internals&, GC::Cell& element);
FlatPtr web_internals_dump_compositor_animations(Internals&);
void web_internals_send_mismatched_visual_context_tree_update_to_compositor(Internals&);
bool web_internals_load_reference_test_metadata(DOM::RustFFI::HookException*, Internals&);
bool web_internals_has_pending_image_loads(Internals&);
void web_internals_update_layout_for_testing(Internals&);
void web_internals_update_visual_contexts_for_testing(Internals&);
u64 web_internals_describe_owners_of_visual_context_nodes(Internals&);
void web_internals_begin_input_trace(Internals&);
bool web_internals_recorded_display_list_blocks_wheel_event_at(Internals&, double x, double y);
void web_internals_record_display_list_for_testing(Internals&, bool paint_overlay, bool cold, bool finest_runs);
void web_internals_resize_window(Internals&, i32 width, i32 height);
bool web_internals_headless(Internals&);
bool web_internals_screen_wake_lock_active(Internals&);
bool web_internals_needs_repaint(Internals&);
bool web_internals_needs_display_list_record(Internals&);
u64 web_internals_style_memory_of_frames(Internals&);
FlatPtr web_internals_style_engine_matched_rules(Internals&);
void web_internals_update_style(Internals&);
void web_internals_set_user_style(Internals&, FlatPtr source);
void web_internals_set_preferred_color_scheme(Internals&, FlatPtr color_scheme);
void web_internals_set_page_focus(Internals&, bool has_focus);
u64 web_internals_task_queue_length(Internals&);
FlatPtr web_internals_canvas_color_scheme(Internals&);
FlatPtr web_internals_viewport_overflow_x(Internals&);
FlatPtr web_internals_dictionary_lookup_at(Internals&, double x, double y);
WebIDL::Promise* web_internals_check_spelling_for_testing(Internals&, FlatPtr text);
WebIDL::Promise* web_internals_spell_check_settled(Internals&);
void web_internals_translate_page(Internals&, FlatPtr target_language);
WebIDL::Promise* web_internals_translation_settled(Internals&);
WebIDL::Promise* web_internals_request_writing_suggestion_for_testing(Internals&, FlatPtr text, u32 caret_offset);
FlatPtr web_internals_writing_suggestion(Internals&);
WebIDL::Promise* web_internals_writing_suggestion_settled(Internals&);
WebIDL::Promise* web_internals_writing_suggestion_request_sent(Internals&);
WebIDL::Promise* web_internals_text_replacement_settled(Internals&);
void web_internals_gc(Internals&);
void web_internals_release_memory(Internals&);
void web_internals_gc_async(Internals&, bool move_cells, WebIDL::Promise&);
u32 web_internals_worker_agent_count(Internals&);
u32 web_internals_network_body_pump_count(Internals&);
u64 web_internals_speculative_request_count(Internals&);
bool web_internals_set_time_zone(DOM::RustFFI::HookException*, Internals&, FlatPtr time_zone, FlatPtr& previous_time_zone);
FlatPtr web_internals_generate_text_fragment_url(Internals&, DOM::Range& range, FlatPtr current_url);
Geometry::DOMRect* web_internals_current_caret_rect(Internals&);
WebIDL::Promise* web_internals_activate_spelling_menu_item(Internals&, Bindings::SpellingMenuItem item, u32 guess_index);
void web_internals_grant_transient_activation(Internals&);
void web_internals_set_blocks_pop_ups(Internals&, bool blocks);
void web_internals_spoof_current_url(Internals&, FlatPtr url);
void web_internals_spoof_current_origin_in_this_process(Internals&, FlatPtr url);
void web_internals_spoof_current_url_in_this_process(Internals&, FlatPtr url);
void web_internals_set_navigator_compatibility_mode(Internals&, Bindings::InternalsNavigatorCompatibilityMode mode);
void web_internals_load_url(Internals&, FlatPtr url);
bool web_internals_has_cookie_for_url(DOM::RustFFI::HookException*, Internals&, FlatPtr url, FlatPtr name, FlatPtr value, bool& has_cookie);
void web_internals_set_environments_top_level_url(Internals&, FlatPtr url);
void web_internals_set_geolocation_emulated_position(Internals&, double latitude, double longitude, double accuracy, double const* altitude, double const* altitude_accuracy, double const* heading, double const* speed);
void web_internals_set_geolocation_emulated_position_unavailable(Internals&);
WebIDL::Promise* web_internals_request_permission(DOM::RustFFI::HookException*, Internals&, FlatPtr name);
WebIDL::Promise* web_internals_set_permission(Internals&, FlatPtr name, FlatPtr state);
WebIDL::Promise* web_internals_request_display_capture(DOM::RustFFI::HookException*, Internals&, bool monitors, bool windows);
WebIDL::Promise* web_internals_advance_permission_clock(Internals&, u64 milliseconds);
void web_internals_permission_cache_origins(Internals&, void* strings, void (*append)(void*, FlatPtr));
FlatPtr web_internals_decoded_image_frame_size(Internals&, GC::Cell& image);
bool web_internals_dispatch_user_activated_event(DOM::RustFFI::HookException*, Internals&, GC::Cell& target, DOM::Event& event, bool& dispatch_result);
GC::Cell* web_internals_active_favicon(Internals&);
void web_internals_image_request_urls(Internals&, GC::Cell& document, void* strings, void (*append)(void*, FlatPtr));
u64 web_internals_insert_css(Internals&, FlatPtr css, Bindings::InternalsCSSOrigin origin);
bool web_internals_remove_css(Internals&, FlatPtr css, Bindings::InternalsCSSOrigin origin);
void web_internals_begin_layout_trace(Internals&, bool tree_builds);
FlatPtr web_internals_dump_display_list(Internals&, bool owners, bool text, bool fonts, bool record_ids, bool chunks, bool raw_node_indices, bool jsonl);
FlatPtr web_internals_dump_display_list_changes(Internals&, bool raw_node_indices);
void web_internals_set_highlighted_node(Internals&, GC::Cell* node);
FlatPtr web_internals_dump_style_records(Internals&, GC::Cell* root, bool custom_property_environments, bool layout, bool groups);
void web_internals_click_through_ui_process(Internals&, double x, double y, WebIDL::Promise&);
void web_internals_mouse_event_through_ui_process(Internals&, Bindings::MouseEventThroughUIProcessType, double x, double y, Internals::MouseEventOptions const&, WebIDL::Promise& promise);
void web_internals_perform_actions(Internals&, FlatPtr actions, WebIDL::Promise&);
FlatPtr web_internals_web_element_reference(Internals&, GC::Cell& element);
void web_internals_release_actions(Internals&, WebIDL::Promise&);
void web_internals_wheel_through_ui_process(Internals&, double x, double y, double delta_x, double delta_y, bool precise, Bindings::ScrollGesturePhase scroll_gesture_phase, double const* ticks_x, double const* ticks_y, WebIDL::UnsignedShort modifiers, WebIDL::Promise& promise);
void web_internals_wheel(Internals&, double x, double y, double delta_x, double delta_y, bool precise, Bindings::ScrollGesturePhase scroll_gesture_phase, double const* ticks_x, double const* ticks_y, WebIDL::Promise& promise);
void web_internals_deliver_audio_frames(Internals&, MediaCapture::MediaStreamTrack& track, u32 sample_rate, ReadonlySpan<float> samples, u32 channels);
void web_internals_deliver_audio_frames_while_main_thread_is_blocked(Internals&, MediaCapture::MediaStreamTrack& track, u32 sample_rate, ReadonlySpan<float> samples, u32 channels);
MediaCapture::MediaStreamTrack* web_internals_create_encoded_video_track(DOM::RustFFI::HookException*, Internals&, ReadonlyBytes media);
GC::Cell* web_internals_connect_virtual_gamepad(Internals&);
void web_internals_trigger_now_playing_action_for_testing(Internals&, Bindings::MediaSessionAction action, double const* seek_offset, double const* seek_time, bool const* fast_seek);
void web_internals_trigger_media_session_action(Internals&, Bindings::MediaSessionAction action, double const* seek_offset, double const* seek_time, bool const* fast_seek);
Streams::ReadableStream* web_internals_create_stream_pulling_from_bytes(Internals&, ReadonlyBytes bytes, u32 pull_size);
}

void web_internals_mouse_down(Internals& internals, double x, double y, WebIDL::UnsignedShort click_count, WebIDL::UnsignedShort button, WebIDL::UnsignedShort modifiers, WebIDL::UnsignedShort const* buttons)
{
    Optional<WebIDL::UnsignedShort> pressed_buttons;
    if (buttons)
        pressed_buttons = *buttons;
    internals.mouse_down(x, y, click_count, button, modifiers, pressed_buttons);
}

void web_internals_mouse_up(Internals& internals, double x, double y, WebIDL::UnsignedShort button, WebIDL::UnsignedShort modifiers, WebIDL::UnsignedShort buttons)
{
    internals.mouse_up(x, y, button, modifiers, buttons);
}

void web_internals_mouse_move(Internals& internals, double x, double y, WebIDL::UnsignedShort modifiers, WebIDL::UnsignedShort buttons)
{
    internals.mouse_move(x, y, modifiers, buttons);
}

void web_internals_mouse_leave(Internals& internals)
{
    internals.mouse_leave();
}

void web_internals_mouse_cancel(Internals& internals)
{
    internals.mouse_cancel();
}

void web_internals_click(Internals& internals, double x, double y, WebIDL::UnsignedShort click_count, WebIDL::UnsignedShort button, WebIDL::UnsignedShort modifiers)
{
    internals.click(x, y, click_count, button, modifiers);
}

void web_internals_click_and_hold(Internals& internals, double x, double y, WebIDL::UnsignedShort click_count, WebIDL::UnsignedShort button, WebIDL::UnsignedShort modifiers)
{
    internals.click_and_hold(x, y, click_count, button, modifiers);
}

void web_internals_pinch(Internals& internals, double x, double y, double scale_delta, WebIDL::UnsignedShort modifiers)
{
    internals.pinch(x, y, scale_delta, modifiers);
}

void web_internals_pinch_through_ui_process(Internals& internals, double x, double y, double scale_delta, bool continues_gesture)
{
    internals.pinch_through_ui_process(x, y, scale_delta, continues_gesture);
}

void web_internals_reset_zoom(Internals& internals)
{
    internals.reset_zoom();
}

void web_internals_send_text(Internals& internals, GC::Cell& target, FlatPtr text, WebIDL::UnsignedShort modifiers)
{
    internals.send_text(as<HTML::HTMLElement>(target), Utf16String::from_raw(text), modifiers);
}

void web_internals_send_text_through_ui_process(Internals& internals, FlatPtr text)
{
    internals.send_text_through_ui_process(Utf16String::from_raw(text));
}

void web_internals_send_key_through_ui_process(Internals& internals, FlatPtr key_name, WebIDL::UnsignedShort modifiers)
{
    internals.send_key_through_ui_process(Utf16String::from_raw(key_name), modifiers);
}

void web_internals_send_key(Internals& internals, GC::Cell& target, FlatPtr key_name, WebIDL::UnsignedShort modifiers, WebIDL::UnsignedLong repeat_count)
{
    internals.send_key(as<HTML::HTMLElement>(target), Utf16String::from_raw(key_name), modifiers, repeat_count);
}

void web_internals_send_key_at_position(Internals& internals, GC::Cell& target, FlatPtr position_key_name, FlatPtr character, WebIDL::UnsignedShort modifiers, FlatPtr unmodified_character)
{
    internals.send_key_at_position(as<HTML::HTMLElement>(target), Utf16String::from_raw(position_key_name), Utf16String::from_raw(character), modifiers, Utf16String::from_raw(unmodified_character));
}

bool web_internals_send_text_editing_command(DOM::RustFFI::HookException* exception, Internals& internals, GC::Cell& target, FlatPtr command_name, bool extend_selection)
{
    return DOM::completed_normally(*exception, internals.send_text_editing_command(as<HTML::HTMLElement>(target), Utf16String::from_raw(command_name), extend_selection));
}

void web_internals_paste(Internals& internals, GC::Cell& target, FlatPtr text)
{
    internals.paste(as<HTML::HTMLElement>(target), Utf16String::from_raw(text));
}

void web_internals_commit_text(Internals& internals)
{
    internals.commit_text();
}

void web_internals_set_marked_text_from_input_method(Internals& internals, FlatPtr text)
{
    internals.set_marked_text_from_input_method(Utf16String::from_raw(text));
}

void web_internals_commit_text_from_input_method(Internals& internals, FlatPtr text, WebIDL::Long replacement_start, WebIDL::Long replacement_length)
{
    internals.commit_text_from_input_method(Utf16String::from_raw(text), replacement_start, replacement_length);
}

void web_internals_unmark_text_from_input_method(Internals& internals)
{
    internals.unmark_text_from_input_method();
}

FlatPtr web_internals_data_list_suggestions(Internals& internals)
{
    return Utf16String::from_utf8(internals.data_list_suggestions()).into_raw();
}

void web_internals_choose_data_list_suggestion(Internals& internals, WebIDL::UnsignedLong index)
{
    internals.choose_data_list_suggestion(index);
}

FlatPtr web_internals_select_picker_items(Internals& internals)
{
    return Utf16String::from_utf8(internals.select_picker_items()).into_raw();
}

void web_internals_last_select_picker_anchor(Internals& internals, double& x, double& y, double& width, double& height)
{
    auto rect = internals.last_select_picker_anchor();
    x = rect.x().to_double();
    y = rect.y().to_double();
    width = rect.width().to_double();
    height = rect.height().to_double();
}

void web_internals_choose_select_picker_item(Internals& internals, FlatPtr label)
{
    internals.choose_select_picker_item(Utf16String::from_raw(label));
}

WebIDL::UnsignedLong web_internals_select_picker_item_id(Internals& internals, FlatPtr label)
{
    return internals.select_picker_item_id(Utf16String::from_raw(label));
}

WebIDL::UnsignedLongLong web_internals_select_picker_request_id(Internals& internals)
{
    return internals.select_picker_request_id();
}

void web_internals_complete_select_picker(Internals& internals, WebIDL::UnsignedLongLong request_id, WebIDL::UnsignedLong item_id)
{
    internals.complete_select_picker(request_id, item_id);
}

// The raw word of the string, whose reference passes to the caller, or 0 for none.
static FlatPtr raw_nullable_string(Optional<Utf16String> string)
{
    if (!string.has_value())
        return 0;
    return string.release_value().into_raw();
}

FlatPtr web_internals_hovered_link(Internals& internals)
{
    return raw_nullable_string(internals.hovered_link());
}

FlatPtr web_internals_current_cursor(Internals& internals)
{
    return internals.current_cursor().into_raw();
}

FlatPtr web_internals_current_cursor_pixel(Internals& internals, i32 x, i32 y)
{
    return raw_nullable_string(internals.current_cursor_pixel(x, y));
}

FlatPtr web_internals_drag_image_rect(Internals& internals)
{
    return raw_nullable_string(internals.drag_image_rect());
}

FlatPtr web_internals_drag_image_pixel(Internals& internals, i32 x, i32 y)
{
    return raw_nullable_string(internals.drag_image_pixel(x, y));
}

FlatPtr web_internals_theme_color(Internals& internals)
{
    return internals.theme_color().into_raw();
}

FlatPtr web_internals_selected_text_for_clipboard(Internals& internals)
{
    return internals.selected_text_for_clipboard().into_raw();
}

void web_internals_find_in_page(Internals& internals, FlatPtr query, bool highlight_all, bool case_sensitive, bool dim_page)
{
    internals.find_in_page(Utf16String::from_raw(query), highlight_all, case_sensitive, dim_page);
}

void web_internals_find_in_page_next_match(Internals& internals)
{
    internals.find_in_page_next_match();
}

void web_internals_find_in_page_end(Internals& internals)
{
    internals.find_in_page_end();
}

bool web_internals_is_dimmed_for_find_in_page(Internals& internals)
{
    return internals.is_dimmed_for_find_in_page();
}

bool web_internals_set_clipboard_file(DOM::RustFFI::HookException* exception, Internals& internals, FlatPtr name, FlatPtr mime_type, FlatPtr data)
{
    return DOM::completed_normally(*exception, internals.set_clipboard_file(Utf16String::from_raw(name), Utf16String::from_raw(mime_type), Utf16String::from_raw(data)));
}

void web_internals_set_clipboard_text(Internals& internals, FlatPtr text)
{
    internals.set_clipboard_text(Utf16String::from_raw(text));
}

bool web_internals_simulate_drag_start(DOM::RustFFI::HookException* exception, Internals& internals, double x, double y, FlatPtr mime_type, FlatPtr contents)
{
    return DOM::completed_normally(*exception, internals.simulate_drag_start(x, y, Utf16String::from_raw(mime_type), Utf16String::from_raw(contents)));
}

void web_internals_simulate_drag_move(Internals& internals, double x, double y)
{
    internals.simulate_drag_move(x, y);
}

void web_internals_simulate_drop(Internals& internals, double x, double y)
{
    internals.simulate_drop(x, y);
}

FlatPtr web_internals_get_computed_role(Internals& internals, GC::Cell& element)
{
    return internals.get_computed_role(as<DOM::Element>(element)).into_raw();
}

FlatPtr web_internals_get_computed_label(Internals& internals, GC::Cell& element)
{
    return internals.get_computed_label(as<DOM::Element>(element)).into_raw();
}

FlatPtr web_internals_get_computed_aria_level(Internals& internals, GC::Cell& element)
{
    return internals.get_computed_aria_level(as<DOM::Element>(element)).into_raw();
}

void web_internals_set_accessibility_focus_target(Internals& internals, GC::Cell& element)
{
    internals.set_accessibility_focus_target(as<DOM::Element>(element));
}

void web_internals_set_accessibility_interested(Internals& internals)
{
    internals.set_accessibility_interested();
}

void web_internals_set_listen_for_dom_mutations(Internals& internals)
{
    internals.set_listen_for_dom_mutations();
}

void web_internals_clear_storage_for_testing(Internals& internals, FlatPtr type)
{
    internals.clear_storage_for_testing(Utf16String::from_raw(type));
}

WebIDL::Promise* web_internals_delete_all_cookies(Internals& internals)
{
    return internals.delete_all_cookies().ptr();
}

bool web_internals_set_http_memory_cache_enabled(Internals& internals, bool enabled)
{
    return internals.set_http_memory_cache_enabled(enabled);
}

bool web_internals_remove_css_by_handle(Internals& internals, WebIDL::UnsignedLongLong handle)
{
    return internals.remove_css_by_handle(handle);
}

bool web_internals_compiled_script_cache_contains(Internals& internals, FlatPtr url)
{
    return internals.compiled_script_cache_contains(Utf16String::from_raw(url));
}

bool web_internals_set_disk_cache_enabled_for_navigations(Internals& internals, bool enabled)
{
    return internals.set_disk_cache_enabled_for_navigations(enabled);
}

void web_internals_simulate_request_server_connection_loss(Internals& internals)
{
    internals.simulate_request_server_connection_loss();
}

bool web_internals_send_bad_ipc_message_for_testing(DOM::RustFFI::HookException* exception, Internals& internals, FlatPtr kind)
{
    return DOM::completed_normally(*exception, internals.send_bad_ipc_message_for_testing(Utf16String::from_raw(kind)));
}

bool web_internals_set_content_blockers(DOM::RustFFI::HookException* exception, Internals& internals, FlatPtr patterns)
{
    return DOM::completed_normally(*exception, internals.set_content_blockers(Utf16String::from_raw(patterns)));
}

bool web_internals_set_site_compatibility_data(DOM::RustFFI::HookException* exception, Internals& internals, FlatPtr source)
{
    return DOM::completed_normally(*exception, internals.set_site_compatibility_data(Utf16String::from_raw(source)));
}

void web_internals_set_content_blocking_enabled(Internals& internals, bool enabled)
{
    internals.set_content_blocking_enabled(enabled);
}

u16 web_internals_get_echo_server_port()
{
    return Internals::get_echo_server_port();
}

u16 web_internals_get_https_echo_server_port()
{
    return Internals::get_https_echo_server_port();
}

bool web_internals_set_hsts_policy(DOM::RustFFI::HookException* exception, Internals& internals, FlatPtr domain, u64 max_age, bool include_sub_domains)
{
    return DOM::completed_normally(*exception, internals.set_hsts_policy(Utf16String::from_raw(domain), max_age, include_sub_domains));
}

bool web_internals_ingest_hsts_header(DOM::RustFFI::HookException* exception, Internals& internals, FlatPtr url, FlatPtr header_value)
{
    return DOM::completed_normally(*exception, internals.ingest_hsts_header(Utf16String::from_raw(url), Utf16String::from_raw(header_value)));
}

WebIDL::Promise* web_internals_is_known_hsts_host(Internals& internals, FlatPtr domain)
{
    return internals.is_known_hsts_host(Utf16String::from_raw(domain)).ptr();
}

void web_internals_copy_context_menu_image(Internals& internals)
{
    internals.copy_context_menu_image();
}

void web_internals_toggle_media_context_menu_picture_in_picture(Internals& internals)
{
    internals.toggle_media_context_menu_picture_in_picture();
}

void web_internals_set_media_context_menu_playback_rate(Internals& internals, double playback_rate)
{
    internals.set_media_context_menu_playback_rate(playback_rate);
}

void web_internals_set_autoplay_policy(Internals& internals, FlatPtr policy)
{
    internals.set_autoplay_policy(Utf16String::from_raw(policy));
}

FlatPtr web_internals_picture_in_picture_window_state(Internals& internals)
{
    return internals.picture_in_picture_window_state().into_raw();
}

bool web_internals_audio_capture_is_pending(Internals& internals)
{
    return internals.audio_capture_is_pending();
}

bool web_internals_media_element_is_fetching(Internals& internals, GC::Cell& element)
{
    return internals.media_element_is_fetching(as<HTML::HTMLMediaElement>(element));
}

WebIDL::Promise* web_internals_wait_for_media_session_artwork(Internals& internals)
{
    return internals.wait_for_media_session_artwork().ptr();
}

bool web_internals_document_is_playing_audio(Internals& internals, GC::Cell& document)
{
    return internals.document_is_playing_audio(as<DOM::Document>(document));
}

u32 web_internals_camera_capture_stream_count(Internals& internals)
{
    return internals.camera_capture_stream_count();
}

u64 web_internals_picture_in_picture_window_page_id(Internals& internals)
{
    return internals.picture_in_picture_window_page_id();
}

u64 web_internals_audio_capture_stream_count(Internals& internals)
{
    return internals.audio_capture_stream_count();
}

void web_internals_tab_audibility_transitions(Internals& internals, void* transitions, void (*append)(void*, FlatPtr))
{
    for (auto const& transition : internals.tab_audibility_transitions())
        append(transitions, Utf16String::from_utf8(transition).into_raw());
}

bool web_internals_media_element_video_sink_is_ticking(Internals& internals, GC::Cell& element)
{
    return internals.media_element_video_sink_is_ticking(as<HTML::HTMLMediaElement>(element));
}

void web_internals_disconnect_media_server(Internals& internals)
{
    internals.disconnect_media_server();
}

void web_internals_disconnect_audio_server(Internals& internals)
{
    internals.disconnect_audio_server();
}

FlatPtr web_internals_dump_accessibility_tree(Internals& internals)
{
    return internals.dump_accessibility_tree().into_raw();
}

FlatPtr web_internals_accessibility_character_offsets(Internals& internals, GC::Cell& node)
{
    return Utf16String::from_utf8(internals.accessibility_character_offsets(as<DOM::Node>(node))).into_raw();
}

FlatPtr web_internals_dump_accessibility_node_data(Internals& internals, GC::Cell& node)
{
    return Utf16String::from_utf8(internals.dump_accessibility_node_data(as<DOM::Node>(node))).into_raw();
}

FlatPtr web_internals_accessibility_cached_text_mismatches(Internals& internals)
{
    return Utf16String::from_utf8(internals.accessibility_cached_text_mismatches()).into_raw();
}

FlatPtr web_internals_accessibility_cached_record_mismatches(Internals& internals)
{
    return Utf16String::from_utf8(internals.accessibility_cached_record_mismatches()).into_raw();
}

FlatPtr web_internals_accessibility_cached_geometry_mismatches(Internals& internals)
{
    return Utf16String::from_utf8(internals.accessibility_cached_geometry_mismatches()).into_raw();
}

FlatPtr web_internals_accessibility_change_tracking_mismatches(Internals& internals)
{
    return Utf16String::from_utf8(internals.accessibility_change_tracking_mismatches()).into_raw();
}

FlatPtr web_internals_accessibility_last_change_size(Internals& internals)
{
    return Utf16String::from_utf8(internals.accessibility_last_change_size()).into_raw();
}

FlatPtr web_internals_dump_layout_tree(Internals& internals, GC::Cell& node)
{
    return internals.dump_layout_tree(as<DOM::Node>(node)).into_raw();
}

FlatPtr web_internals_dump_stacking_context_tree(Internals& internals)
{
    return internals.dump_stacking_context_tree().into_raw();
}

FlatPtr web_internals_stacking_context_structure_verification_report(Internals& internals)
{
    return internals.stacking_context_structure_verification_report().into_raw();
}

FlatPtr web_internals_dump_gc_graph(Internals& internals)
{
    return internals.dump_gc_graph().into_raw();
}

FlatPtr web_internals_heap_census(Internals& internals)
{
    return internals.heap_census().into_raw();
}

FlatPtr web_internals_dump_session_history(Internals& internals)
{
    return internals.dump_session_history().into_raw();
}

bool web_internals_has_populated_document(Internals& internals, GC::Cell& iframe)
{
    return internals.has_populated_document(as<HTML::HTMLIFrameElement>(iframe));
}

void web_internals_documents_in_this_process(Internals& internals, void* urls, void (*append)(void*, FlatPtr))
{
    for (auto const& url : internals.documents_in_this_process())
        append(urls, Utf16String::from_utf8(url).into_raw());
}

WebIDL::Promise* web_internals_flush_session_history_traversal_queue(Internals& internals)
{
    return internals.flush_session_history_traversal_queue().ptr();
}

void web_internals_exhaust_navigation_rate_limit(Internals& internals)
{
    internals.exhaust_navigation_rate_limit();
}

FlatPtr web_internals_document_source(Internals& internals, GC::Cell& document)
{
    return internals.document_source(as<DOM::Document>(document)).into_raw();
}

FlatPtr web_internals_highlighted_source(Internals& internals, GC::Cell& document)
{
    return Utf16String::from_utf8(internals.highlighted_source(as<DOM::Document>(document))).into_raw();
}

void web_internals_debugger_sources(Internals& internals, GC::Cell& document, void* sources, void (*append)(void*, FlatPtr))
{
    for (auto const& source : internals.debugger_sources(as<DOM::Document>(document)))
        append(sources, Utf16String(source).into_raw());
}

void web_internals_pump_gamepad_events(Internals& internals)
{
    internals.pump_gamepad_events();
}

void web_internals_begin_rendering_trace(Internals& internals)
{
    internals.begin_rendering_trace();
}

FlatPtr web_internals_take_rendering_trace(Internals& internals)
{
    return Utf16String::from_utf8(internals.take_rendering_trace()).into_raw();
}

void web_internals_set_manual_rendering_opportunities(Internals& internals, bool enabled)
{
    internals.set_manual_rendering_opportunities(enabled);
}

void web_internals_inject_rendering_opportunity(Internals& internals, double frame_time_ms, double const* cadence_ms, bool display_tick)
{
    Optional<double> cadence_ms_value;
    if (cadence_ms)
        cadence_ms_value = *cadence_ms;
    internals.inject_rendering_opportunity(frame_time_ms, cadence_ms_value, display_tick);
}

void web_internals_inject_hover_pointer(Internals& internals, double x, double y, double const* frame_time_ms, u64 const* input_event_id, u32 buttons)
{
    Optional<double> frame_time_ms_value;
    if (frame_time_ms)
        frame_time_ms_value = *frame_time_ms;
    Optional<u64> input_event_id_value;
    if (input_event_id)
        input_event_id_value = *input_event_id;
    internals.inject_hover_pointer(x, y, frame_time_ms_value, input_event_id_value, buttons);
}

void web_internals_note_animated_content_moved_under_pointer(Internals& internals, double frame_time_ms)
{
    internals.note_animated_content_moved_under_pointer(frame_time_ms);
}

u64 web_internals_queue_mouse_move(Internals& internals, double x, double y, u32 buttons)
{
    return internals.queue_mouse_move(x, y, buttons);
}

void web_internals_move_hover_pointer(Internals& internals, double x, double y, u64 const* input_event_id)
{
    Optional<u64> input_event_id_value;
    if (input_event_id)
        input_event_id_value = *input_event_id;
    internals.move_hover_pointer(x, y, input_event_id_value);
}

FlatPtr web_internals_frame_scheduler_state(Internals& internals)
{
    return internals.frame_scheduler_state().into_raw();
}

void web_internals_synchronize_compositor(Internals& internals)
{
    internals.synchronize_compositor();
}

void web_internals_hold_next_frame(Internals& internals, FlatPtr hold)
{
    internals.hold_next_frame(Utf16String::from_raw(hold));
}

FlatPtr web_internals_last_frame_presented_by(Internals& internals, GC::Cell& document)
{
    return internals.last_frame_presented_by(as<DOM::Document>(document)).into_raw();
}

FlatPtr web_internals_display_list_window_scroll_positions(Internals& internals, GC::Cell& document)
{
    return Utf16String::from_utf8(internals.display_list_window_scroll_positions(as<DOM::Document>(document))).into_raw();
}

bool web_internals_last_frame_keyboard_scroll_state_is_current(Internals& internals)
{
    return internals.last_frame_keyboard_scroll_state_is_current();
}

void web_internals_release_held_frame(Internals& internals)
{
    internals.release_held_frame();
}

bool web_internals_rendering_update_holds_tasks_of(Internals& internals, GC::Cell& document)
{
    return internals.rendering_update_holds_tasks_of(as<DOM::Document>(document));
}

void web_internals_update_compositor_animations(Internals& internals)
{
    internals.update_compositor_animations();
}

bool web_internals_run_empty_animation_style_update_for_testing(Internals& internals)
{
    return internals.run_empty_animation_style_update_for_testing();
}

void web_internals_arm_compositor_animation_timers_for_testing(Internals& internals)
{
    internals.arm_compositor_animation_timers_for_testing();
}

void web_internals_fire_compositor_animation_wakeup_for_testing(Internals& internals, double frame_time_ms)
{
    internals.fire_compositor_animation_wakeup_for_testing(frame_time_ms);
}

void web_internals_force_visual_context_tree_rebuild_on_next_compositor_animation_update_for_testing(Internals& internals)
{
    internals.force_visual_context_tree_rebuild_on_next_compositor_animation_update_for_testing();
}

void web_internals_request_reentrant_animation_style_flush_for_testing(Internals& internals, GC::Cell& node)
{
    internals.request_reentrant_animation_style_flush_for_testing(as<DOM::Node>(node));
}

void web_internals_request_full_layout_tree_update(Internals& internals)
{
    internals.request_full_layout_tree_update();
}

void web_internals_signal_test_is_done(Internals& internals, FlatPtr text)
{
    internals.signal_test_is_done(Utf16String::from_raw(text));
}

void web_internals_force_incompatible_visual_context_tree_rebuild(Internals& internals)
{
    internals.force_incompatible_visual_context_tree_rebuild();
}

void web_internals_set_force_dark_enabled(Internals& internals, bool enabled)
{
    internals.set_force_dark_enabled(enabled);
}

void web_internals_set_show_line_box_borders(Internals& internals, bool enabled)
{
    internals.set_show_line_box_borders(enabled);
}

void web_internals_set_force_dark_thresholds(Internals& internals, i32 foreground, i32 background)
{
    internals.set_force_dark_thresholds(foreground, background);
}

FlatPtr web_internals_dump_visual_context_nodes(Internals& internals, GC::Cell& element)
{
    return internals.dump_visual_context_nodes(as<DOM::Element>(element)).into_raw();
}

FlatPtr web_internals_dump_compositor_animations(Internals& internals)
{
    return internals.dump_compositor_animations().into_raw();
}

void web_internals_send_mismatched_visual_context_tree_update_to_compositor(Internals& internals)
{
    internals.send_mismatched_visual_context_tree_update_to_compositor();
}

bool web_internals_load_reference_test_metadata(DOM::RustFFI::HookException* exception, Internals& internals)
{
    return DOM::completed_normally(*exception, internals.load_reference_test_metadata());
}

bool web_internals_has_pending_image_loads(Internals& internals)
{
    return internals.has_pending_image_loads();
}

void web_internals_update_layout_for_testing(Internals& internals)
{
    internals.update_layout_for_testing();
}

void web_internals_update_visual_contexts_for_testing(Internals& internals)
{
    internals.update_visual_contexts_for_testing();
}

u64 web_internals_describe_owners_of_visual_context_nodes(Internals& internals)
{
    return internals.describe_owners_of_visual_context_nodes();
}

void web_internals_begin_input_trace(Internals& internals)
{
    internals.begin_input_trace();
}

bool web_internals_recorded_display_list_blocks_wheel_event_at(Internals& internals, double x, double y)
{
    return internals.recorded_display_list_blocks_wheel_event_at(x, y);
}

void web_internals_record_display_list_for_testing(Internals& internals, bool paint_overlay, bool cold, bool finest_runs)
{
    internals.record_display_list_for_testing(paint_overlay, cold, finest_runs);
}

void web_internals_resize_window(Internals& internals, i32 width, i32 height)
{
    internals.resize_window(width, height);
}

bool web_internals_headless(Internals& internals)
{
    return internals.headless();
}

bool web_internals_screen_wake_lock_active(Internals& internals)
{
    return internals.screen_wake_lock_active();
}

bool web_internals_needs_repaint(Internals& internals)
{
    return internals.needs_repaint();
}

bool web_internals_needs_display_list_record(Internals& internals)
{
    return internals.needs_display_list_record();
}

u64 web_internals_style_memory_of_frames(Internals& internals)
{
    return internals.style_memory_of_frames();
}

FlatPtr web_internals_style_engine_matched_rules(Internals& internals)
{
    return internals.style_engine_matched_rules().into_raw();
}

void web_internals_update_style(Internals& internals)
{
    internals.update_style();
}

void web_internals_set_user_style(Internals& internals, FlatPtr source)
{
    internals.set_user_style(Utf16String::from_raw(source));
}

void web_internals_set_preferred_color_scheme(Internals& internals, FlatPtr color_scheme)
{
    internals.set_preferred_color_scheme(Utf16String::from_raw(color_scheme));
}

void web_internals_set_page_focus(Internals& internals, bool has_focus)
{
    internals.set_page_focus(has_focus);
}

u64 web_internals_task_queue_length(Internals& internals)
{
    return internals.task_queue_length();
}

FlatPtr web_internals_canvas_color_scheme(Internals& internals)
{
    return internals.canvas_color_scheme().into_raw();
}

FlatPtr web_internals_viewport_overflow_x(Internals& internals)
{
    return Utf16String::from_utf8(internals.viewport_overflow_x()).into_raw();
}

FlatPtr web_internals_dictionary_lookup_at(Internals& internals, double x, double y)
{
    return raw_nullable_string(internals.dictionary_lookup_at(x, y));
}

WebIDL::Promise* web_internals_check_spelling_for_testing(Internals& internals, FlatPtr text)
{
    return internals.check_spelling_for_testing(Utf16String::from_raw(text)).ptr();
}

WebIDL::Promise* web_internals_spell_check_settled(Internals& internals)
{
    return internals.spell_check_settled().ptr();
}

void web_internals_translate_page(Internals& internals, FlatPtr target_language)
{
    internals.translate_page(Utf16String::from_raw(target_language));
}

WebIDL::Promise* web_internals_translation_settled(Internals& internals)
{
    return internals.translation_settled().ptr();
}

WebIDL::Promise* web_internals_request_writing_suggestion_for_testing(Internals& internals, FlatPtr text, u32 caret_offset)
{
    return internals.request_writing_suggestion_for_testing(Utf16String::from_raw(text), caret_offset).ptr();
}

FlatPtr web_internals_writing_suggestion(Internals& internals)
{
    return internals.writing_suggestion().into_raw();
}

WebIDL::Promise* web_internals_writing_suggestion_settled(Internals& internals)
{
    return internals.writing_suggestion_settled().ptr();
}

WebIDL::Promise* web_internals_writing_suggestion_request_sent(Internals& internals)
{
    return internals.writing_suggestion_request_sent().ptr();
}

WebIDL::Promise* web_internals_text_replacement_settled(Internals& internals)
{
    return internals.text_replacement_settled().ptr();
}

void web_internals_gc(Internals& internals)
{
    internals.gc();
}

void web_internals_release_memory(Internals& internals)
{
    internals.release_memory();
}

void web_internals_gc_async(Internals& internals, bool move_cells, WebIDL::Promise& promise)
{
    internals.gc_async(move_cells, promise);
}

u32 web_internals_worker_agent_count(Internals& internals)
{
    return internals.worker_agent_count();
}

u32 web_internals_network_body_pump_count(Internals& internals)
{
    return internals.network_body_pump_count();
}

u64 web_internals_speculative_request_count(Internals& internals)
{
    return internals.speculative_request_count();
}

bool web_internals_set_time_zone(DOM::RustFFI::HookException* exception, Internals& internals, FlatPtr time_zone, FlatPtr& previous_time_zone)
{
    auto result = internals.set_time_zone(Utf16String::from_raw(time_zone));
    if (!DOM::completed_normally(*exception, result))
        return false;
    previous_time_zone = result.release_value().into_raw();
    return true;
}

FlatPtr web_internals_generate_text_fragment_url(Internals& internals, DOM::Range& range, FlatPtr current_url)
{
    return raw_nullable_string(internals.generate_text_fragment_url(range, Utf16String::from_raw(current_url)));
}

Geometry::DOMRect* web_internals_current_caret_rect(Internals& internals)
{
    return internals.current_caret_rect().ptr();
}

WebIDL::Promise* web_internals_activate_spelling_menu_item(Internals& internals, Bindings::SpellingMenuItem item, u32 guess_index)
{
    return internals.activate_spelling_menu_item(item, guess_index).ptr();
}

void web_internals_grant_transient_activation(Internals& internals)
{
    internals.grant_transient_activation();
}

void web_internals_set_blocks_pop_ups(Internals& internals, bool blocks)
{
    internals.set_blocks_pop_ups(blocks);
}

void web_internals_spoof_current_url(Internals& internals, FlatPtr url)
{
    internals.spoof_current_url(Utf16String::from_raw(url));
}

void web_internals_spoof_current_origin_in_this_process(Internals& internals, FlatPtr url)
{
    internals.spoof_current_origin_in_this_process(Utf16String::from_raw(url));
}

void web_internals_spoof_current_url_in_this_process(Internals& internals, FlatPtr url)
{
    internals.spoof_current_url_in_this_process(Utf16String::from_raw(url));
}

void web_internals_set_navigator_compatibility_mode(Internals& internals, Bindings::InternalsNavigatorCompatibilityMode mode)
{
    internals.set_navigator_compatibility_mode(mode);
}

void web_internals_load_url(Internals& internals, FlatPtr url)
{
    internals.load_url(Utf16String::from_raw(url));
}

bool web_internals_has_cookie_for_url(DOM::RustFFI::HookException* exception, Internals& internals, FlatPtr url, FlatPtr name, FlatPtr value, bool& has_cookie)
{
    auto result = internals.has_cookie_for_url(Utf16String::from_raw(url), Utf16String::from_raw(name).to_utf8(), Utf16String::from_raw(value).to_utf8());
    if (!DOM::completed_normally(*exception, result))
        return false;
    has_cookie = result.release_value();
    return true;
}

void web_internals_set_environments_top_level_url(Internals& internals, FlatPtr url)
{
    internals.set_environments_top_level_url(Utf16String::from_raw(url));
}

static Optional<double> optional_double(double const* value)
{
    if (!value)
        return {};
    return *value;
}

void web_internals_set_geolocation_emulated_position(Internals& internals, double latitude, double longitude, double accuracy, double const* altitude, double const* altitude_accuracy, double const* heading, double const* speed)
{
    internals.set_geolocation_emulated_position(latitude, longitude, accuracy, optional_double(altitude), optional_double(altitude_accuracy), optional_double(heading), optional_double(speed));
}

void web_internals_set_geolocation_emulated_position_unavailable(Internals& internals)
{
    internals.set_geolocation_emulated_position_unavailable();
}

WebIDL::Promise* web_internals_request_permission(DOM::RustFFI::HookException* exception, Internals& internals, FlatPtr name)
{
    auto result = internals.request_permission(Utf16String::from_raw(name));
    if (!DOM::completed_normally(*exception, result))
        return nullptr;
    return result.release_value().ptr();
}

WebIDL::Promise* web_internals_set_permission(Internals& internals, FlatPtr name, FlatPtr state)
{
    return internals.set_permission(Utf16String::from_raw(name), Utf16String::from_raw(state)).ptr();
}

WebIDL::Promise* web_internals_request_display_capture(DOM::RustFFI::HookException* exception, Internals& internals, bool monitors, bool windows)
{
    auto result = internals.request_display_capture(monitors, windows);
    if (!DOM::completed_normally(*exception, result))
        return nullptr;
    return result.release_value().ptr();
}

WebIDL::Promise* web_internals_advance_permission_clock(Internals& internals, u64 milliseconds)
{
    return internals.advance_permission_clock(milliseconds).ptr();
}

void web_internals_permission_cache_origins(Internals& internals, void* strings, void (*append)(void*, FlatPtr))
{
    for (auto const& string : internals.permission_cache_origins())
        append(strings, Utf16String::from_utf8(string).into_raw());
}

FlatPtr web_internals_decoded_image_frame_size(Internals& internals, GC::Cell& image)
{
    return Utf16String::from_utf8(internals.decoded_image_frame_size(as<DOM::Element>(image))).into_raw();
}

bool web_internals_dispatch_user_activated_event(DOM::RustFFI::HookException* exception, Internals& internals, GC::Cell& target, DOM::Event& event, bool& dispatch_result)
{
    auto result = internals.dispatch_user_activated_event(as<DOM::EventTarget>(target), event);
    if (!DOM::completed_normally(*exception, result))
        return false;
    dispatch_result = result.release_value();
    return true;
}

GC::Cell* web_internals_active_favicon(Internals& internals)
{
    return internals.active_favicon().ptr();
}

void web_internals_image_request_urls(Internals& internals, GC::Cell& document, void* strings, void (*append)(void*, FlatPtr))
{
    for (auto const& string : internals.image_request_urls(as<DOM::Document>(document)))
        append(strings, Utf16String::from_utf8(string).into_raw());
}

u64 web_internals_insert_css(Internals& internals, FlatPtr css, Bindings::InternalsCSSOrigin origin)
{
    return internals.insert_css(Utf16String::from_raw(css), origin);
}

bool web_internals_remove_css(Internals& internals, FlatPtr css, Bindings::InternalsCSSOrigin origin)
{
    return internals.remove_css(Utf16String::from_raw(css), origin);
}

void web_internals_begin_layout_trace(Internals& internals, bool tree_builds)
{
    internals.begin_layout_trace(tree_builds);
}

FlatPtr web_internals_dump_display_list(Internals& internals, bool owners, bool text, bool fonts, bool record_ids, bool chunks, bool raw_node_indices, bool jsonl)
{
    Painting::DisplayListDumpOptions options {
        .owners = owners,
        .text = text,
        .fonts = fonts,
        .record_ids = record_ids,
        .chunks = chunks,
        .raw_node_indices = raw_node_indices,
        .jsonl = jsonl,
    };
    return internals.dump_display_list(options).into_raw();
}

FlatPtr web_internals_dump_display_list_changes(Internals& internals, bool raw_node_indices)
{
    return internals.dump_display_list_changes(raw_node_indices).into_raw();
}

void web_internals_set_highlighted_node(Internals& internals, GC::Cell* node)
{
    internals.set_highlighted_node(as_if<DOM::Node>(node));
}

FlatPtr web_internals_dump_style_records(Internals& internals, GC::Cell* root, bool custom_property_environments, bool layout, bool groups)
{
    return internals.dump_style_records(as_if<DOM::Node>(root), custom_property_environments, layout, groups).into_raw();
}

void web_internals_click_through_ui_process(Internals& internals, double x, double y, WebIDL::Promise& promise)
{
    internals.click_through_ui_process(x, y, promise);
}

void web_internals_mouse_event_through_ui_process(Internals& internals, Bindings::MouseEventThroughUIProcessType type, double x, double y, Internals::MouseEventOptions const& options, WebIDL::Promise& promise)
{
    internals.mouse_event_through_ui_process(type, x, y, options, promise);
}

void web_internals_perform_actions(Internals& internals, FlatPtr actions, WebIDL::Promise& promise)
{
    internals.perform_actions(Utf16String::from_raw(actions), promise);
}

FlatPtr web_internals_web_element_reference(Internals& internals, GC::Cell& element)
{
    return Utf16String::from_utf8(internals.web_element_reference(as<DOM::Element>(element))).into_raw();
}

void web_internals_release_actions(Internals& internals, WebIDL::Promise& promise)
{
    internals.release_actions(promise);
}

void web_internals_wheel_through_ui_process(Internals& internals, double x, double y, double delta_x, double delta_y, bool precise, Bindings::ScrollGesturePhase scroll_gesture_phase, double const* ticks_x, double const* ticks_y, WebIDL::UnsignedShort modifiers, WebIDL::Promise& promise)
{
    internals.wheel_through_ui_process(x, y, delta_x, delta_y, precise, scroll_gesture_phase, optional_double(ticks_x), optional_double(ticks_y), modifiers, promise);
}

void web_internals_wheel(Internals& internals, double x, double y, double delta_x, double delta_y, bool precise, Bindings::ScrollGesturePhase scroll_gesture_phase, double const* ticks_x, double const* ticks_y, WebIDL::Promise& promise)
{
    internals.wheel(x, y, delta_x, delta_y, precise, scroll_gesture_phase, optional_double(ticks_x), optional_double(ticks_y), promise);
}

void web_internals_deliver_audio_frames(Internals& internals, MediaCapture::MediaStreamTrack& track, u32 sample_rate, ReadonlySpan<float> samples, u32 channels)
{
    internals.deliver_audio_frames(track, sample_rate, samples, channels);
}

void web_internals_deliver_audio_frames_while_main_thread_is_blocked(Internals& internals, MediaCapture::MediaStreamTrack& track, u32 sample_rate, ReadonlySpan<float> samples, u32 channels)
{
    internals.deliver_audio_frames_while_main_thread_is_blocked(track, sample_rate, samples, channels);
}

MediaCapture::MediaStreamTrack* web_internals_create_encoded_video_track(DOM::RustFFI::HookException* exception, Internals& internals, ReadonlyBytes media)
{
    auto result = internals.create_encoded_video_track(media);
    if (!DOM::completed_normally(*exception, result))
        return nullptr;
    return result.release_value().ptr();
}

GC::Cell* web_internals_connect_virtual_gamepad(Internals& internals)
{
    return internals.connect_virtual_gamepad().ptr();
}

static Optional<bool> optional_bool(bool const* value)
{
    if (!value)
        return {};
    return *value;
}

void web_internals_trigger_now_playing_action_for_testing(Internals& internals, Bindings::MediaSessionAction action, double const* seek_offset, double const* seek_time, bool const* fast_seek)
{
    internals.trigger_now_playing_action_for_testing(action, optional_double(seek_offset), optional_double(seek_time), optional_bool(fast_seek));
}

void web_internals_trigger_media_session_action(Internals& internals, Bindings::MediaSessionAction action, double const* seek_offset, double const* seek_time, bool const* fast_seek)
{
    internals.trigger_media_session_action(action, optional_double(seek_offset), optional_double(seek_time), optional_bool(fast_seek));
}

Streams::ReadableStream* web_internals_create_stream_pulling_from_bytes(Internals& internals, ReadonlyBytes bytes, u32 pull_size)
{
    return internals.create_stream_pulling_from_bytes(bytes, pull_size).ptr();
}

}
