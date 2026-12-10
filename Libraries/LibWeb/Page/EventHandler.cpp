/*
 * Copyright (c) 2020-2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, Max Wipfli <mail@maxwipfli.ch>
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2025-2026, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <AK/Debug.h>
#include <AK/Math.h>
#include <AK/TemporaryChange.h>
#include <LibCompositing/DisplayList/DisplayListResources.h>
#include <LibGC/Heap.h>
#include <LibGC/RootHashTable.h>
#include <LibGC/RootVector.h>
#include <LibGfx/Bitmap.h>
#include <LibUnicode/CharacterTypes.h>
#include <LibUnicode/Segmenter.h>
#include <LibWeb/CSS/ComputedValues.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/CSS/VisualViewport.h>
#include <LibWeb/Clipboard/ClipboardEvent.h>
#include <LibWeb/Compositor/NavigablePresenter.h>
#include <LibWeb/DOM/DOMEventListener.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/EventDispatcher.h>
#include <LibWeb/DOM/Range.h>
#include <LibWeb/DOM/StaticRange.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/Editing/EditingHistory.h>
#include <LibWeb/Editing/Internal/Algorithms.h>
#include <LibWeb/Editing/TextReplacement.h>
#include <LibWeb/Editing/WritingSuggestionController.h>
#include <LibWeb/HTML/DragDataStore.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/FormAssociatedElement.h>
#include <LibWeb/HTML/HTMLAnchorElement.h>
#include <LibWeb/HTML/HTMLAreaElement.h>
#include <LibWeb/HTML/HTMLButtonElement.h>
#include <LibWeb/HTML/HTMLCanvasElement.h>
#include <LibWeb/HTML/HTMLEmbedElement.h>
#include <LibWeb/HTML/HTMLHtmlElement.h>
#include <LibWeb/HTML/HTMLIFrameElement.h>
#include <LibWeb/HTML/HTMLImageElement.h>
#include <LibWeb/HTML/HTMLInputElement.h>
#include <LibWeb/HTML/HTMLMediaElement.h>
#include <LibWeb/HTML/HTMLObjectElement.h>
#include <LibWeb/HTML/HTMLSelectElement.h>
#include <LibWeb/HTML/HTMLSummaryElement.h>
#include <LibWeb/HTML/HTMLTextAreaElement.h>
#include <LibWeb/HTML/HTMLVideoElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/HTML/NavigableContainer.h>
#include <LibWeb/HTML/Navigator.h>
#include <LibWeb/HTML/PaintConfig.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/SharedResourceRequest.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Layout/LayoutRustFFI.h>
#include <LibWeb/Layout/TextNode.h>
#include <LibWeb/Layout/Viewport.h>
#include <LibWeb/Page/AutoScrollHandler.h>
#include <LibWeb/Page/EventHandler.h>
#include <LibWeb/Page/MiddleButtonScrollHandler.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/Painting/ChromeWidget.h>
#include <LibWeb/Painting/DocumentPaintState.h>
#include <LibWeb/Painting/ScrollSnap.h>
#include <LibWeb/PointerLock/PointerLock.h>
#include <LibWeb/Selection/Selection.h>
#include <LibWeb/UIEvents/EventNames.h>
#include <LibWeb/UIEvents/InputEvent.h>
#include <LibWeb/UIEvents/InputTypes.h>
#include <LibWeb/UIEvents/KeyboardEvent.h>
#include <LibWeb/UIEvents/MouseEvent.h>
#include <LibWeb/UIEvents/PointerTypes.h>
#include <LibWeb/UIEvents/TextEvent.h>
#include <LibWeb/UIEvents/Touch.h>
#include <LibWebCommon/Clipboard/SystemClipboard.h>
#include <LibWebCommon/Infra/Strings.h>
#include <LibWebCommon/UIEvents/MouseButton.h>

namespace Web {

// The state of the input devices that the DND events of an iteration of the drag-and-drop operation report, with their
// coordinates (Bindings/Rust/src/html/drag_and_drop.rs).
struct DragAndDropInput {
    double screen_x;
    double screen_y;
    double page_x;
    double page_y;
    double client_x;
    double client_y;
    double offset_x;
    double offset_y;
    u32 button;
    u32 buttons;
    u32 modifiers;
};

struct DraggedFile {
    ByteBuffer* contents_owner;
    u8 const* contents;
    size_t contents_length;
    FlatPtr name;
};

enum class DragAndDropResult : u8 {
    Handled,
    Cancelled,
    Skipped,
    Ended,
};

extern "C" {

// Defined in Bindings/Rust/src/html/drag_and_drop.rs.
GC::ForeignCell* web_html_start_drag_and_drop(DOM::Document&, DOM::Node* drag_target, double drag_origin_x, double drag_origin_y, DraggedFile* files, size_t file_count);
DragAndDropResult web_html_continue_drag_and_drop(GC::ForeignCell&, DOM::Document&, DOM::Node&, DragAndDropInput const&);
DragAndDropResult web_html_end_drag_and_drop(GC::ForeignCell&, DOM::Document&, bool dropped, DragAndDropInput const&);
void web_html_abandon_drag_and_drop(GC::ForeignCell&);
DragAndDropResult web_html_fire_drag_start(GC::ForeignCell&, DOM::Document&, DragAndDropInput const&);
}

#define FIRE(expression)                                                          \
    if (auto event_result = (expression); event_result == EventResult::Cancelled) \
        return event_result;

static GC::Ptr<DOM::Node> associated_descendant_editing_host(Layout::BegunRead const& read, DOM::Node& node)
{
    if (node.is_editing_host())
        return node;
    if (node.is_editable()) {
        auto editing_host = node.editing_host();
        return editing_host && editing_host->is_editing_host() ? editing_host : nullptr;
    }

    Optional<CSSPixelRect> hit_node_rect;
    if (auto const* layout_node = node.layout_node(read); layout_node && Painting::has_committed_box(*layout_node))
        hit_node_rect = Painting::absolute_rect(*layout_node);

    for (auto* ancestor = &node; ancestor; ancestor = ancestor->parent_or_shadow_host()) {
        GC::Ptr<DOM::Node> editing_host;
        bool has_multiple_editing_hosts = false;
        ancestor->for_each_in_subtree([&](GC::Ref<DOM::Node> descendant) {
            if (!descendant->is_editing_host())
                return TraversalDecision::Continue;
            if (editing_host) {
                has_multiple_editing_hosts = true;
                return TraversalDecision::Break;
            }
            editing_host = descendant;
            return TraversalDecision::Continue;
        });

        if (editing_host && !has_multiple_editing_hosts) {
            // NB: An editing host inside the hit node is not what the click is on: The click landed on the hit node
            //     around it, as in its padding or below it.
            if (ancestor == &node)
                return nullptr;
            auto const* editing_host_layout_node = editing_host->layout_node(read);
            if (hit_node_rect.has_value() && editing_host_layout_node && Painting::has_committed_box(*editing_host_layout_node)
                && hit_node_rect->intersects(Painting::absolute_rect(*editing_host_layout_node)))
                return editing_host;
        }

        if (ancestor != &node) {
            auto ancestor_is_focusable = ancestor->is_focusable();
            // NB: Asking whether an element is focusable catches up its style, animations included, which can leave
            //     layout stale for what is read of it next.
            node.document().update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseDown);
            if (ancestor_is_focusable)
                break;
        }
    }

    return nullptr;
}

static GC::Ptr<DOM::Node> first_editable_leaf_descendant(DOM::Node& root)
{
    GC::Ptr<DOM::Node> result;
    root.for_each_in_subtree([&](GC::Ref<DOM::Node> descendant) {
        if (descendant->is_uninteresting_whitespace_node())
            return TraversalDecision::Continue;
        if (!descendant->is_editable())
            return TraversalDecision::Continue;

        bool has_editable_descendant = false;
        descendant->for_each_in_subtree([&](GC::Ref<DOM::Node> child) {
            if (child.ptr() == descendant.ptr())
                return TraversalDecision::Continue;
            if (child->is_uninteresting_whitespace_node())
                return TraversalDecision::Continue;
            if (!child->is_editable())
                return TraversalDecision::Continue;
            has_editable_descendant = true;
            return TraversalDecision::Break;
        });
        if (has_editable_descendant)
            return TraversalDecision::Continue;

        result = descendant;
        return TraversalDecision::Break;
    });
    return result;
}

static Optional<Painting::CaretPosition> caret_position_from_editable_hit_node(Layout::BegunRead const& read, DOM::Node& hit_node)
{
    GC::Ptr<DOM::Node> boundary_node;
    if (hit_node.is_editable_or_editing_host())
        boundary_node = hit_node;
    else if (auto editing_host = associated_descendant_editing_host(read, hit_node)) {
        boundary_node = first_editable_leaf_descendant(*editing_host);
        if (!boundary_node)
            boundary_node = editing_host;
    } else {
        return {};
    }

    auto* arena = hit_node.document().layout_node_arena_if_created();
    if (!arena)
        return {};

    auto boundary_identity = DOM::NodeIdentity::of(*boundary_node);
    auto* layout_node = boundary_identity.bound_layout_node(read, *arena);
    if (!layout_node || !Painting::has_committed_box(*layout_node))
        layout_node = DOM::NodeIdentity::of(hit_node).bound_layout_node(read, *arena);
    if (!layout_node || !Painting::has_committed_box(*layout_node))
        return {};

    return Painting::CaretPosition {
        .paintable = Painting::committed_row_slot(*layout_node),
        .arena = *arena,
        .boundary = { boundary_identity, 0 },
    };
}

static bool should_use_caret_position_from_editable_hit_node(Optional<Painting::CaretPosition> const& caret_position, DOM::Node& hit_node, DOM::Node& editing_host)
{
    if (!hit_node.is_inclusive_descendant_of(editing_host))
        return true;
    if (!caret_position.has_value())
        return true;
    auto boundary_node = caret_position->boundary_node();
    if (!boundary_node || !boundary_node->is_inclusive_descendant_of(editing_host))
        return true;
    if (boundary_node.ptr() == &editing_host && first_editable_leaf_descendant(editing_host))
        return true;
    return false;
}

EventHandler::EventHandler(Badge<HTML::LocalNavigable>, HTML::LocalNavigable& navigable)
    : m_navigable(navigable)
{
}

EventHandler::~EventHandler() = default;

Layout::Node* EventHandler::Target::layout_node(Layout::BegunRead const& read) const
{
    return Painting::layout_node_for_committed_slot(read, *arena, hit_node);
}

GC::Ptr<DOM::Node> EventHandler::Target::dom_node() const
{
    auto* document = arena->document();
    if (!document)
        return nullptr;
    return node.resolve(*document);
}

void EventHandler::visit_edges(GC::Cell::Visitor& visitor) const
{
    if (m_mouse_selection_target)
        visitor.visit(m_mouse_selection_target->as_cell());
    visitor.visit(m_selection_origin);
    visitor.visit(m_native_mouse_hover_target);
    visitor.visit(m_removed_legacy_mouse_target_ancestor);
    visitor.visit(m_removed_native_mouse_hover_target_ancestor);
    visitor.visit(m_legacy_mouse_boundary_ancestor_in_dispatch);
    visitor.visit(m_navigable);
    visitor.visit(m_mouse_pointer.touch);
    for (auto const& entry : m_additional_pointers)
        visitor.visit(entry.value->state.touch);
    visitor.visit(m_drag_and_drop_operation);
    if (m_captured_chrome_widget)
        m_captured_chrome_widget->visit_edges(visitor);
    if (m_auto_scroll_handler)
        m_auto_scroll_handler->visit_edges(visitor);
    if (m_middle_button_scroll_handler)
        m_middle_button_scroll_handler->visit_edges(visitor);
}

static CSS::UserSelect user_select_used_value_for_caret_position(Layout::BegunRead const& read, Painting::CaretPosition const& caret_position)
{
    if (auto* layout_node = caret_position.boundary_layout_node(read)) {
        // NB: The position comes from a hit test on up to date layout, which nothing has changed since. Each way the host
        //     can know that layout isn't up to date has an assertion of its own, so that a failure says which one it was.
        auto const& document = layout_node->document();
        auto staleness = document.known_layout_staleness();
        VERIFY(staleness != DOM::KnownLayoutStaleness::FlownStyleUpdate);
        VERIFY(staleness != DOM::KnownLayoutStaleness::NoLayoutNodeArena);
        VERIFY(staleness != DOM::KnownLayoutStaleness::FrameInFlight);
        VERIFY(staleness != DOM::KnownLayoutStaleness::LayoutOutOfDate);
        VERIFY(staleness != DOM::KnownLayoutStaleness::LayoutTreeNeedsBuild);
        VERIFY(document.layout_is_up_to_date());
        return layout_node->user_select_used_value();
    }
    if (auto* layout_node = caret_position.layout_node(read))
        return layout_node->user_select_used_value();
    return CSS::UserSelect::Auto;
}

// An event over content another process hosts is that process's to handle, at the position in the content's viewport.
// It is recorded for a caller that can forward it, and dropped for one that cannot.
static Optional<EventResult> dispatch_event_to_nested_navigable(EventHandler& parent, Layout::Node const& layout_node, GC::Ptr<DOM::Node> node, CSSPixelPoint viewport_position, Optional<RemoteInputEventTarget>* remote_target, Function<EventResult(EventHandler&, CSSPixelPoint)> dispatch)
{
    if (!node)
        return {};

    if (Painting::is_navigable_container_viewport_paintable(layout_node)) {
        auto position = Painting::point_to_local(layout_node, viewport_position, Layout::RustFFI::ViewportSpace::VisualViewport) - Painting::absolute_rect(layout_node).location();
        if (auto content_navigable = as_if<HTML::NavigableContainer>(*node)->content_navigable()) {
            if (auto* local_navigable = as_if<HTML::LocalNavigable>(*content_navigable)) {
                // The nested navigable handles the event as the input event it is, outdated or not.
                auto& event_handler = local_navigable->event_handler();
                event_handler.set_handling_outdated_input(parent.handling_outdated_input());
                event_handler.set_handling_input_event_id(parent.handling_input_event_id());
                ScopeGuard end_input = [&] {
                    event_handler.set_handling_outdated_input(false);
                    event_handler.set_handling_input_event_id(0);
                };
                return dispatch(event_handler, position);
            }
            if (!remote_target)
                return EventResult::Dropped;
            *remote_target = RemoteInputEventTarget { content_navigable->id(), position };
            return EventResult::Handled;
        }
        return EventResult::Dropped;
    }

    return {};
}

template<typename Callback>
Optional<EventResult> EventHandler::dispatch_mouse_event_to_captured_child(Layout::BegunRead const& read, CSSPixelPoint position, Callback&& dispatch)
{
    // NB: A locked pointer goes to the pointer-lock target, not to a captured child.
    if (pointer_lock_target())
        return {};
    auto* container = as_if<HTML::NavigableContainer>(m_mouse_pointer.nested_target.ptr().ptr());
    if (!container)
        return {};
    auto* child = as_if<HTML::LocalNavigable>(container->content_navigable().ptr());
    if (!child)
        return {};

    // NB: A press that began in the child keeps its mouse events there until it ends, even while the pointer is outside
    //     of the child.
    if (!child->event_handler().has_pointer_capture_in_subtree(UIEvents::mouse_pointer_id) && !child->event_handler().mouse_press_began_in_subtree())
        return {};
    auto* layout_node = container->layout_node(read);
    if (!layout_node)
        return {};
    return dispatch_event_to_nested_navigable(*this, *layout_node, container, position, nullptr, forward<Callback>(dispatch));
}

// The same-process nested navigable whose content `layout_node`, a hit of `node`, shows, if it is one.
static GC::Ptr<HTML::LocalNavigable> local_nested_navigable_at(Layout::Node const& layout_node, GC::Ptr<DOM::Node> node)
{
    if (!node || !Painting::is_navigable_container_viewport_paintable(layout_node))
        return {};
    auto* container = as_if<HTML::NavigableContainer>(*node);
    if (!container)
        return {};
    return as_if<HTML::LocalNavigable>(container->content_navigable().ptr());
}

// Whether the identity names an element. The document names itself rather than a style node, and a text node's style
// node says so in its top bit. A row that has gone stale names nothing at all. A shadow root takes an element-kind
// StyleNodeID too, but no row and no hit test result names one.
static bool identity_names_element(DOM::NodeIdentity identity)
{
    auto style_node = identity.style_node();
    return style_node != CSS::StyleNodeID {} && !CSS::style_node_is_text(style_node);
}

static bool parent_element_for_event_dispatch(Layout::Node& target_layout_node, GC::Ptr<DOM::Node>& node, Layout::Node*& layout_node)
{
    auto const& read = target_layout_node.held_read();
    auto& arena = target_layout_node.node_arena();
    auto identity = DOM::NodeIdentity::of(*node);
    layout_node = &target_layout_node;
    if (target_layout_node.is_generated_for_backdrop_pseudo_element()
        || target_layout_node.is_generated_for_after_pseudo_element()
        || target_layout_node.is_generated_for_before_pseudo_element()) {
        identity = target_layout_node.pseudo_element_generator_identity();
        if (auto* generator_layout_node = identity.bound_layout_node(read, arena))
            layout_node = generator_layout_node;
    }

    // NB: The document outlives every live row of its arena.
    VERIFY(arena.document());
    auto& document = *arena.document();

    // NB: Text dispatches to its parent element in the flat tree, which has no box of its own when it is
    //     `display: contents`. The walk below still finds the box the event coordinates are relative to.
    GC::Ptr<DOM::Element> text_parent;
    if (identity && CSS::style_node_is_text(identity.style_node())) {
        if (auto text = identity.resolve(document))
            text_parent = text->flat_tree_parent_element();
    }

    while (layout_node && identity && !identity_names_element(identity)) {
        auto row_identity = layout_node->is_anonymous() ? DOM::NodeIdentity {} : layout_node->dom_node_identity();
        if (row_identity && row_identity != identity) {
            identity = row_identity;
            continue;
        }
        if (!layout_node->parent())
            break;
        layout_node = layout_node->parent();
    }
    if (text_parent)
        node = text_parent;
    else
        node = identity.resolve(document);
    return node && layout_node;
}

// A click goes no further than the first disabled form control on its path, so it activates a link inside that control,
// but not a link the control is in. The walk follows the flat tree, as the click's path and the link lookup do.
static GC::Ptr<DOM::Element const> link_reached_by_click(DOM::Node const& click_target)
{
    auto const* link = click_target.enclosing_link_element();
    if (!link)
        return nullptr;
    auto const& link_element = *link;
    for (DOM::Node const* ancestor = &click_target; ancestor; ancestor = ancestor->flat_tree_parent()) {
        if (ancestor == &link_element)
            return link_element;
        if (auto const* element = as_if<DOM::Element>(*ancestor); element && element->is_disabled_form_control())
            return nullptr;
    }
    return nullptr;
}

static bool press_opens_context_menu(u32 button, [[maybe_unused]] u32 modifiers)
{
    if (button == UIEvents::MouseButton::Secondary)
        return true;
#if defined(AK_OS_MACOS)
    if (button == UIEvents::MouseButton::Primary && (modifiers & UIEvents::KeyModifier::Mod_Ctrl) != 0)
        return true;
#endif
    return false;
}

// NB: Pressing a range input with the primary button starts dragging its thumb, unless the press opens the context
//     menu.
void EventHandler::PointerState::start_slider_drag_for_press(DOM::Node& pressed_node, CSSPixelPoint viewport_position, u32 button, u32 modifiers)
{
    if (button != UIEvents::MouseButton::Primary || press_opens_context_menu(button, modifiers))
        return;
    slider_drag.clear();
    for (auto* ancestor = &pressed_node; ancestor; ancestor = ancestor->parent_or_shadow_host()) {
        if (auto* input = as_if<HTML::HTMLInputElement>(*ancestor)) {
            if (input->type_state() == HTML::HTMLInputElement::TypeAttributeState::Range && input->is_mutable()) {
                slider_drag = SliderDrag { *input, input->value() };
                if (properties.pointer_type == PointerType::Mouse && !pending_capture_target)
                    pending_capture_target = input;
                input->set_slider_value_from_position(viewport_position);
            }
            return;
        }
    }
}

void EventHandler::PointerState::handle_slider_mouse_event(Utf16FlyString const& name, CSSPixelPoint viewport_position, u32 button)
{
    if (!slider_drag.has_value())
        return;
    auto input = slider_drag->input.ptr();
    if (!input || !input->is_connected() || !input->document().is_fully_active() || !input->is_mutable() || input->type_state() != HTML::HTMLInputElement::TypeAttributeState::Range) {
        slider_drag.clear();
        return;
    }
    if (name == UIEvents::EventNames::mousemove) {
        if (!input->has_uncommitted_changes())
            slider_drag->value_before_edit = input->value();
        input->set_slider_value_from_position(viewport_position);
    } else if (name == UIEvents::EventNames::mouseup && (properties.pointer_type == PointerType::Mouse || button == UIEvents::MouseButton::Primary)) {
        input->finish_slider_drag(slider_drag.release_value().value_before_edit);
    }
}

EventResult EventHandler::handle_mousedown(CSSPixelPoint visual_viewport_position, CSSPixelPoint screen_position, u32 button, u32 buttons, u32 modifiers, int click_count, Optional<Web::ScrollbarDraggedByCompositor> const& scrollbar_dragged_by_compositor, Optional<RemoteInputEventTarget>* remote_target)
{
    // NB: A press tells where the pointer is as a move does, also to a lock that its listeners ask for.
    record_last_known_mouse_position(visual_viewport_position, screen_position, buttons, modifiers);

    if (should_ignore_device_input_event())
        return EventResult::Dropped;

    auto document = m_navigable->active_document();
    if (!document)
        return EventResult::Dropped;
    if (!document->is_fully_active())
        return EventResult::Dropped;

    auto viewport_position = document->visual_viewport()->map_to_layout_viewport(visual_viewport_position);

    Layout::ForcedReadScope read { *document };
    document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseDown);

    if (!has_committed_root_box())
        return EventResult::Dropped;

    // NB: Another button pressed during a press that began in a child goes to that child, as its release will.
    if ((buttons & ~button) != 0) {
        if (auto result = dispatch_mouse_event_to_captured_child(read, visual_viewport_position, [&](EventHandler& child, CSSPixelPoint position) {
                return child.handle_mousedown(position, screen_position, button, buttons, modifiers, click_count, {}, remote_target);
            });
            result.has_value())
            return *result;
    }

    Optional<Target> target;
    RefPtr<Painting::ChromeWidget> chrome_widget;
    GC::Ptr<DOM::Node> node;
    if (auto result = target_for_mouse_position(visual_viewport_position); result.has_value()) {
        target = move(*result);
        chrome_widget = target->chrome_widget;
        node = target->dom_node();
    } else {
        // NB: Another button pressed during a press here while the pointer is outside of this document fires its
        //     events at the document element, as the release of that press does.
        if (auto* document_element = document->document_element(); document_element && (buttons & ~button) != 0 && m_mousedown_target) {
            auto coordinates = compute_mouse_event_coordinates(visual_viewport_position, viewport_position, *document->layout_node(read));
            dispatch_a_pointer_event_for_a_device_that_supports_hover(read, PointerEventType::PointerDown, document_element, nullptr, coordinates, screen_position, {}, button, buttons, modifiers, click_count);
            return EventResult::Handled;
        }
        return EventResult::Dropped;
    }

    auto* target_layout_node = target->layout_node(read);
    if (!target_layout_node)
        return EventResult::Dropped;

    if (!node)
        return EventResult::Dropped;

    // The compositor already scrolls for this press, so its scrollbar takes it whatever is hit here by now. A scrollbar
    // of a document nested in this one takes it there, and only the process that owns that document's context can tell
    // which scroller the compositor names.
    auto scrollbar_is_in_this_document = scrollbar_dragged_by_compositor.has_value()
        && m_navigable->has_compositor_context()
        && m_navigable->compositor_context().id() == scrollbar_dragged_by_compositor->context_id;
    if (scrollbar_is_in_this_document) {
        auto* scroller = m_navigable->element_whose_scrollbar_is_dragged_by_compositor(read, *scrollbar_dragged_by_compositor);
        if (!scroller)
            return EventResult::Dropped;
        record_input_routing(InputRoutingDecision::ScrollbarDragDrivenByCompositor, scrollbar_dragged_by_compositor->scroller_stable_node_id);
        // The scrollbar the compositor presents grows wider than the one hit tested here, so the press goes to the
        // scroller whatever is under the pointer.
        if (auto* scroller_layout_node = scroller->layout_node(read)) {
            node = scroller;
            target_layout_node = scroller_layout_node;
        }
    }
    auto pressed_on_chrome = chrome_widget || target->is_scrollbar || scrollbar_is_in_this_document;

    auto press_goes_to_nested_navigable = !next_pointer_event_is_captured() && local_nested_navigable_at(*target_layout_node, node);
    if (!pressed_on_chrome && !scrollbar_dragged_by_compositor.has_value() && !press_goes_to_nested_navigable)
        m_navigable->page().stop_dimming_for_find_in_page();

    // NB: Another button pressed during a press continues that press, whose target clicks are fired at. A primary press
    //     starts its own, as it is what drags, activates and selects from where it is pressed.
    auto continues_press = button != UIEvents::MouseButton::Primary && (buttons & ~button) != 0 && m_mousedown_target;
    if (button == UIEvents::MouseButton::Primary && !continues_press) {
        clear_mousedown_tracking();
        m_mouse_pointer.nested_target = press_goes_to_nested_navigable ? node : nullptr;
        m_navigable->page().set_mouse_event_tracking_navigable({}, *m_navigable);
    }

    if (!continues_press)
        m_mousedown_click_count = click_count;

    if (!scrollbar_is_in_this_document && (scrollbar_dragged_by_compositor.has_value() || !next_pointer_event_is_captured())) {
        auto dispath_result = dispatch_event_to_nested_navigable(*this, *target_layout_node, node, visual_viewport_position, remote_target, [=](EventHandler& event_handler, CSSPixelPoint position) -> EventResult {
            return event_handler.handle_mousedown(position, screen_position, button, buttons, modifiers, click_count, scrollbar_dragged_by_compositor, remote_target);
        });
        if (dispath_result.has_value())
            return *dispath_result;
        if (scrollbar_dragged_by_compositor.has_value())
            return EventResult::Dropped;
    }

    m_navigable->page().set_focused_navigable(m_navigable);

    // NB: Search for the first parent of the hit target that's an element.
    //
    // https://www.w3.org/TR/uievents/#event-type-click
    // The click event type MUST be dispatched on the topmost event target indicated by the pointer.
    //
    // https://www.w3.org/TR/uievents/#topmost-event-target
    // The topmost event target MUST be the element highest in the rendering order which is capable of being an
    // event target.
    Layout::Node* layout_node = nullptr;
    if (!parent_element_for_event_dispatch(*target_layout_node, node, layout_node))
        return EventResult::Dropped;

    // NB: The press of a locked pointer goes to the pointer-lock target, not to what is under where it was locked. It
    //     stays a press of the locked pointer, also if a listener ends the lock.
    GC::Ptr<DOM::Node> mousedown_target = node;
    auto pointer_lock_target = this->pointer_lock_target();
    bool press_is_locked = pointer_lock_target != nullptr;
    m_mousedown_was_locked = press_is_locked;
    if (pointer_lock_target)
        mousedown_target = pointer_lock_target;
    if (!continues_press) {
        m_mousedown_target = mousedown_target;
        m_mousedown_visual_viewport_position = visual_viewport_position;
    }
    if (m_last_mousedown_target.ptr().ptr() != node.ptr() && !document->focused_area())
        document->page().invalidate_compositor_keyboard_scroll_state_for_document(*document);
    m_last_mousedown_target = node;

    auto coordinates = compute_mouse_event_coordinates(visual_viewport_position, viewport_position, *layout_node);
    auto dispatched_pointer_down = dispatch_a_pointer_event_for_a_device_that_supports_hover(read, PointerEventType::PointerDown, *node, chrome_widget, coordinates, screen_position, {}, button, buttons, modifiers, click_count);
    auto dispatch_result = dispatched_pointer_down.result;

    // NB: A press of a locked pointer opens no context menu, as there is no cursor to open it at. Nor does it move the
    //     focus or the caret for one, to what is under where the pointer was locked.
    auto is_context_menu_trigger = press_opens_context_menu(button, modifiers) && !press_is_locked;

    if (is_context_menu_trigger && dispatch_result == PointerEventDispatchResult::RunDefaultActions && !pressed_on_chrome) {
        // Focus the clicked control before dispatching contextmenu so the menu acts on that control.
        if (m_navigable->active_document() != document)
            return EventResult::Accepted;
        document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseDown);
        if (!has_committed_root_box())
            return EventResult::Accepted;

        GC::Ptr<DOM::Node> hit_node;
        if (auto hit = document->hit_test(read, visual_viewport_position); hit.has_value())
            hit_node = hit->dom_node();
        auto editing_host = hit_node ? associated_descendant_editing_host(read, *hit_node) : nullptr;

        document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseDown);
        if (!has_committed_root_box())
            return EventResult::Accepted;
        auto focus_candidate = focus_candidate_for_position(read, visual_viewport_position);
        // A text control inside the editing host takes the press itself.
        if (editing_host && !is<HTML::FormAssociatedTextControlElement>(focus_candidate.ptr()))
            focus_candidate = editing_host;
        if (focus_candidate) {
            DOM::RustFFI::rust_html_run_focusing_steps(focus_candidate.ptr(), nullptr, DOM::RustFFI::FocusTrigger::Click, DOM::RustFFI::ScrollIntoViewOnFocus::Yes, DOM::RustFFI::RequestedFocusVisibility::Unspecified);
        } else {
            // INTEROP: As for a left click, a right click without a focusable target focuses the document's viewport.
            DOM::RustFFI::rust_html_run_focusing_steps(document.ptr(), nullptr, DOM::RustFFI::FocusTrigger::Other, DOM::RustFFI::ScrollIntoViewOnFocus::Yes, DOM::RustFFI::RequestedFocusVisibility::Unspecified);
        }

        // NB: Focusing may have run script that navigated away from the document.
        if (m_navigable->active_document() != document)
            return EventResult::Accepted;

        // NB: Focus and blur listeners may have changed the document, so the press is hit tested again on up to date
        //     layout before the caret moves.
        document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseDown);
        if (!has_committed_root_box())
            return EventResult::Accepted;
        hit_node = nullptr;
        if (auto hit = document->hit_test(read, visual_viewport_position); hit.has_value())
            hit_node = hit->dom_node();
        editing_host = hit_node ? associated_descendant_editing_host(read, *hit_node) : nullptr;

        if (hit_node)
            move_caret_for_context_menu_press(read, *document, visual_viewport_position, *hit_node, editing_host);

        // NB: Moving the caret fires selectstart, which may have disturbed the world.
        if (m_navigable->active_document() != document)
            return EventResult::Accepted;
    }

    // FIXME: The spec allows this to be fired following mousedown or mouseup. The native behavior on Windows is to
    //        do so in mouseup, so we should make this configurable by the UI.
    // NB: The contextmenu event is dispatched even if the page cancelled the pointerdown or mousedown event,
    //     matching other engines. The page can still suppress the native context menu by cancelling the
    //     contextmenu event itself.
    if (is_context_menu_trigger) {
        // NB: A listener may have taken the pressed node out of the document, so the event goes to what is under the
        //     pointer by now.
        if (!node->is_connected()) {
            if (m_navigable->active_document() != document)
                return EventResult::Accepted;
            document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseDown);
            if (!has_committed_root_box())
                return EventResult::Accepted;
            auto current_target = target_for_mouse_position(visual_viewport_position);
            if (!current_target.has_value())
                return EventResult::Accepted;
            node = current_target->dom_node();
            auto* current_target_layout_node = current_target->layout_node(read);
            if (!node || !current_target_layout_node || !parent_element_for_event_dispatch(*current_target_layout_node, node, layout_node))
                return EventResult::Accepted;
            coordinates = compute_mouse_event_coordinates(visual_viewport_position, viewport_position, *layout_node);
        }
        maybe_show_context_menu(*node, coordinates, screen_position, viewport_position, buttons, modifiers);
    }

    if (dispatch_result != PointerEventDispatchResult::RunDefaultActions)
        return EventResult::Cancelled;

    if (!is_context_menu_trigger)
        m_mousedown_target_is_drag_candidate = button == UIEvents::MouseButton::Primary && !((modifiers & UIEvents::KeyModifier::Mod_Alt) && node->enclosing_link_element());

    // NB: Dispatching an event may have disturbed the world.
    if (m_navigable->active_document() != document)
        return EventResult::Accepted;

    // NB: A press of a locked pointer starts no slider drag either.
    if (!pressed_on_chrome && !press_is_locked) {
        auto& pressed_node = dispatched_pointer_down.pointer_capture_target ? *dispatched_pointer_down.pointer_capture_target : *node;
        m_mouse_pointer.start_slider_drag_for_press(pressed_node, coordinates.viewport_position, button, modifiers);
        if (m_navigable->active_document() != document)
            return EventResult::Accepted;
    }

    document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseDown);
    if (!has_committed_root_box())
        return EventResult::Accepted;

    if (!pressed_on_chrome)
        run_mousedown_default_actions(read, *document, visual_viewport_position, screen_position, button, modifiers, click_count, press_is_locked);

    return EventResult::Handled;
}

EventResult EventHandler::handle_mousemove(CSSPixelPoint visual_viewport_position, CSSPixelPoint screen_position, u32 buttons, u32 modifiers, Optional<RemoteInputEventTarget>* remote_target)
{
    record_last_known_mouse_position(visual_viewport_position, screen_position, buttons, modifiers);

    if (should_ignore_device_input_event()) {
        if (m_mousedown_target_is_drag_candidate)
            return handle_drag_and_drop_event(DragEvent::Type::DragMove, visual_viewport_position, screen_position, UIEvents::MouseButton::Primary, buttons, modifiers, {});
        return EventResult::Dropped;
    }

    auto document = m_navigable->active_document();
    if (!document)
        return EventResult::Dropped;
    if (!document->is_fully_active())
        return EventResult::Dropped;

    auto viewport_position = document->visual_viewport()->map_to_layout_viewport(visual_viewport_position);
    Layout::ForcedReadScope read { *document };
    document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseMove);

    if (!has_committed_root_box())
        return EventResult::Dropped;

    if (auto result = dispatch_mouse_event_to_captured_child(read, visual_viewport_position, [&](EventHandler& child, CSSPixelPoint position) {
            return child.handle_mousemove(position, screen_position, buttons, modifiers, remote_target);
        });
        result.has_value())
        return *result;

    ArmedScopeGuard update_caret_hit_test_debug_overlay = [&] {
        if (!m_navigable->should_show_caret_hit_test_debug_overlay())
            return;
        if (m_navigable->active_document() != document)
            return;
        if (!document->is_fully_active())
            return;

        document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseMove);
        if (!has_committed_root_box())
            return;

        auto caret_position = document->caret_position_from_point(read, visual_viewport_position);
        if (caret_position.has_value()) {
            document->set_caret_hit_test_debug_rect(caret_position->debug_rect);
            auto layout_node_description = "(gone)"_string;
            if (auto const* layout_node = caret_position->layout_node(read))
                layout_node_description = layout_node->debug_description();
            auto boundary_description = "(gone)"_utf16;
            if (auto boundary_node = caret_position->boundary_node())
                boundary_description = boundary_node->debug_description();
            dbgln("Caret hit test: point=({}, {}) boundary=({}, {}) layout_node={} debug_rect={}",
                visual_viewport_position.x(),
                visual_viewport_position.y(),
                boundary_description,
                caret_position->boundary.offset,
                layout_node_description,
                caret_position->debug_rect);
        } else {
            document->set_caret_hit_test_debug_rect({});
            dbgln("Caret hit test: point=({}, {}) no caret position", visual_viewport_position.x(), visual_viewport_position.y());
        }
    };

    if (m_mousedown_target_is_drag_candidate) {
        static constexpr CSSPixels DRAG_THRESHOLD = 5;
        auto delta = visual_viewport_position - *m_mousedown_visual_viewport_position;

        if (delta.x().abs() >= DRAG_THRESHOLD || delta.y().abs() >= DRAG_THRESHOLD) {
            auto result = handle_drag_and_drop_event(DragEvent::Type::DragStart, visual_viewport_position, screen_position, UIEvents::MouseButton::Primary, buttons, modifiers, {});
#if defined(AK_OS_MACOS)
            bool should_start_selection_from_preserved_mousedown = m_mousedown_preserved_selection && result != EventResult::Handled;
#endif

            if (result == EventResult::Handled) {
                m_navigable->page().cursor().request(Gfx::StandardCursor::Drag);
                stop_updating_selection();

                return EventResult::Handled;
            }

            if (result == EventResult::Cancelled)
                m_mousedown_target_is_drag_candidate = false;

            // NB: Dispatching an event may have disturbed the world.
            if (m_navigable->active_document() != document)
                return EventResult::Accepted;
            document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseMove);
            if (!has_committed_root_box())
                return EventResult::Accepted;

#if defined(AK_OS_MACOS)
            if (should_start_selection_from_preserved_mousedown) {
                start_selection_from_preserved_mousedown(read, *document);

                // NB: Starting a selection fires selectstart, which may have disturbed the world.
                if (m_navigable->active_document() != document)
                    return EventResult::Accepted;
                document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseMove);
                if (!has_committed_root_box())
                    return EventResult::Accepted;
            }
#endif
        }
    }

    // AD-HOC: A tick of the render clock's lane that took this move hovered an element there, which the screen shows:
    //         the move's events go to it, where a hit test of the host's layout, which has not moved with the lane's
    //         hover, could find another.
    GC::Ptr<DOM::Node> lane_hover_target;
    if (auto* arena = document->layout_node_arena_if_created(); arena && m_handling_input_event_id != 0 && !m_mousedown_target) {
        u32 style_node = 0;
        if (Layout::RustFFI::document_host_lane_hover_target_for(arena->host(), m_handling_input_event_id, &style_node) && style_node != 0)
            lane_hover_target = document->style_computer().node_for_lane_style_node(CSS::StyleNodeID { style_node });
    }

    // The nested navigable the pointer leaves hears of it before anything here does, as its events may disturb the
    // world: the move is hit tested here after them.
    if (m_nested_navigable_under_pointer) {
        auto nested_navigable = [&]() -> GC::Ptr<HTML::LocalNavigable> {
            if (auto* layout_node = lane_hover_target ? lane_hover_target->unsafe_layout_node(read) : nullptr)
                return local_nested_navigable_at(*layout_node, lane_hover_target);
            auto hit = target_for_mouse_position(visual_viewport_position);
            auto* layout_node = hit.has_value() ? hit->layout_node(read) : nullptr;
            return layout_node ? local_nested_navigable_at(*layout_node, hit->dom_node()) : nullptr;
        }();
        if (nested_navigable != m_nested_navigable_under_pointer.ptr()) {
            update_nested_navigable_under_pointer(nullptr);
            if (m_navigable->active_document() != document || !document->is_fully_active())
                return EventResult::Accepted;
            document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseMove);
            if (!has_committed_root_box())
                return EventResult::Accepted;
        }
    }

    Optional<Target> target;
    RefPtr<Painting::ChromeWidget> chrome_widget;
    GC::Ptr<DOM::Node> node;
    Optional<int> start_index;
    bool hit_text_fragment = false;
    bool page_cancelled_move = false;

    if (auto result = target_for_mouse_position(visual_viewport_position); result.has_value()) {
        target = move(*result);
        chrome_widget = target->chrome_widget;
        node = target->dom_node();
        start_index = target->index_in_node;
        hit_text_fragment = target->is_text_fragment;
    }

    ArmedScopeGuard clear_cursor = [&] {
        update_cursor(read, nullptr, nullptr, nullptr, nullptr);
    };

    if (target.has_value()) {
        if (!node)
            return EventResult::Dropped;

        auto* target_layout_node = target->layout_node(read);

        bool goes_to_lane_hover_target = lane_hover_target && lane_hover_target == node;
        if (lane_hover_target && lane_hover_target != node) {
            if (auto* lane_hover_target_layout_node = lane_hover_target->unsafe_layout_node(read)) {
                node = lane_hover_target;
                target_layout_node = lane_hover_target_layout_node;
                chrome_widget = nullptr;
                hit_text_fragment = false;
                goes_to_lane_hover_target = true;
            }
        }
        if (!target_layout_node)
            return EventResult::Dropped;

        // A move the lanes handed to a same-process iframe goes to it, whose lanes hovered what is under the pointer there.
        if ((!goes_to_lane_hover_target || Painting::is_navigable_container_viewport_paintable(*target_layout_node)) && !next_pointer_event_is_captured()) {
            auto nested_navigable = local_nested_navigable_at(*target_layout_node, node);
            auto dispath_result = dispatch_event_to_nested_navigable(*this, *target_layout_node, node, visual_viewport_position, remote_target, [&](EventHandler& event_handler, CSSPixelPoint position) {
                return event_handler.handle_mousemove(position, screen_position, buttons, modifiers, remote_target);
            });
            if (dispath_result.has_value()) {
                update_nested_navigable_under_pointer(nested_navigable);
                clear_cursor.disarm();
                return *dispath_result;
            }
        }
        // NB: The nested navigable the pointer left heard of it before the hit test.
        m_nested_navigable_under_pointer = nullptr;

        // NB: Search for the first parent of the hit target that's an element.
        //
        // https://www.w3.org/TR/uievents/#event-type-click
        // The click event type MUST be dispatched on the topmost event target indicated by the pointer.
        //
        // https://www.w3.org/TR/uievents/#topmost-event-target
        // The topmost event target MUST be the element highest in the rendering order which is capable of being an
        // event target.
        Layout::Node* layout_node = nullptr;
        bool found_parent_element = parent_element_for_event_dispatch(*target_layout_node, node, layout_node);

        if (found_parent_element) {
            update_cursor(read, target_layout_node, *node, layout_node, chrome_widget, hit_text_fragment);
            clear_cursor.disarm();

            auto coordinates = compute_mouse_event_coordinates(visual_viewport_position, viewport_position, *layout_node);
            auto movement = compute_mouse_event_movement(screen_position);
            m_mousemove_previous_screen_position = screen_position;

            page_cancelled_move = dispatch_a_pointer_event_for_a_device_that_supports_hover(read, PointerEventType::PointerMove, *node, chrome_widget, coordinates, screen_position, movement, UIEvents::MouseButton::Primary, buttons, modifiers).result != PointerEventDispatchResult::RunDefaultActions;
        }
    } else if (auto* document_element = document->document_element(); document_element && m_mousedown_target) {
        // NOTE: In some implementation environments, such as a browser, mousemove events can continue to fire if the
        //       user began a drag operation (e.g., a mouse button is pressed) and the pointing device has left the
        //       boundary of the user agent.
        auto coordinates = compute_mouse_event_coordinates(visual_viewport_position, viewport_position, *document->layout_node(read));
        auto movement = compute_mouse_event_movement(screen_position);
        m_mousemove_previous_screen_position = screen_position;

        page_cancelled_move = dispatch_a_pointer_event_for_a_device_that_supports_hover(read, PointerEventType::PointerMove, document_element, nullptr, coordinates, screen_position, movement, UIEvents::MouseButton::Primary, buttons, modifiers).result != PointerEventDispatchResult::RunDefaultActions;
    }

    auto result_of_move = [&](EventResult result) { return page_cancelled_move ? EventResult::Cancelled : result; };

    // NB: Dispatching an event may have disturbed the world.
    if (m_navigable->active_document() != document)
        return result_of_move(EventResult::Accepted);

    if (!is_handling_mouse_selection())
        return result_of_move(EventResult::Handled);

    document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseMove);
    if (!has_committed_root_box())
        return result_of_move(EventResult::Accepted);

    // https://w3c.github.io/uievents/#event-type-mousemove
    // NB: The event has no default action, so a page that cancels it leaves a drag going.
    update_mouse_selection(read, visual_viewport_position);
    return result_of_move(EventResult::Handled);
}

static GC::Ptr<DOM::Node> target_for_click_event(DOM::Node* mouse_down_target, DOM::Node& mouse_up_target, GC::Ptr<DOM::Node> pointer_capture_target)
{
    // INTEROP: Blink and Gecko fire no click once the mousedown target has been removed, not even at the pointer
    //          capture target.
    if (!mouse_down_target || !mouse_down_target->is_connected())
        return nullptr;

    // https://w3c.github.io/pointerevents/#the-click-auxclick-and-contextmenu-events
    // The target of click and auxclick events is the pointer capture target override of the pointerup event, if the
    // pointer was captured as it fired, even though lostpointercapture has fired by now.
    if (pointer_capture_target)
        return pointer_capture_target;

    if (&mouse_down_target->document() != &mouse_up_target.document())
        return nullptr;

    if (mouse_down_target == &mouse_up_target)
        return mouse_down_target;

    // https://www.w3.org/TR/pointerevents3/#event-dispatch
    // INTEROP: Blink, WebKit, and Gecko find the nearest common inclusive ancestor in the flat tree.
    GC::RootHashTable<DOM::Node*> ancestors;
    for (auto* ancestor = mouse_down_target; ancestor; ancestor = ancestor->flat_tree_parent())
        ancestors.set(ancestor);

    for (auto* ancestor = &mouse_up_target; ancestor; ancestor = ancestor->flat_tree_parent()) {
        if (ancestors.contains(ancestor))
            return ancestor;
    }

    return nullptr;
}

EventResult EventHandler::handle_mouseup(CSSPixelPoint visual_viewport_position, CSSPixelPoint screen_position, u32 button, u32 buttons, u32 modifiers, Optional<RemoteInputEventTarget>* remote_target)
{
    auto middle_button_autoscrolled = m_middle_button_scroll_handler && m_middle_button_scroll_handler->mouse_has_moved_beyond_dead_zone();

    ArmedScopeGuard clear_mousedown_tracking_and_stop_selection([&] {
        // NB: A release while another button stays pressed leaves the press going, whose last release ends it. A
        //     selection ends with the release of the primary button that makes it.
        if (buttons == 0)
            clear_mousedown_tracking();
        else if (button == UIEvents::MouseButton::Primary)
            m_mousedown_target_is_drag_candidate = false;
        if (buttons == 0 || button == UIEvents::MouseButton::Primary)
            stop_updating_selection();

        if (middle_button_autoscrolled && button == UIEvents::MouseButton::Middle)
            stop_middle_button_scroll();
    });

    if (should_ignore_device_input_event()) {
        if (m_mousedown_target_is_drag_candidate) {
            auto result = handle_drag_and_drop_event(DragEvent::Type::Drop, visual_viewport_position, screen_position, button, buttons, modifiers, {});
            if (result == EventResult::Dropped && should_ignore_device_input_event())
                result = cancel_drag_and_drop_event(visual_viewport_position, screen_position, button, buttons, modifiers);
            // NB: A release that arrives while an iteration of the operation is running ends it after that iteration,
            //     and the press goes on until then.
            if (should_ignore_device_input_event()) {
                clear_mousedown_tracking_and_stop_selection.disarm();
                return result;
            }
            m_navigable->page().cursor().request(Gfx::StandardCursor::Arrow);
            return result;
        }

        return EventResult::Dropped;
    }

    auto document = m_navigable->active_document();
    if (!document)
        return EventResult::Dropped;
    if (!document->is_fully_active())
        return EventResult::Dropped;

    auto viewport_position = document->visual_viewport()->map_to_layout_viewport(visual_viewport_position);
    Layout::ForcedReadScope read { *document };
    document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseUp);

    if (!has_committed_root_box())
        return EventResult::Dropped;

    if (auto result = dispatch_mouse_event_to_captured_child(read, visual_viewport_position, [&](EventHandler& child, CSSPixelPoint position) {
            return child.handle_mouseup(position, screen_position, button, buttons, modifiers, remote_target);
        });
        result.has_value())
        return *result;

    Optional<Target> target;
    RefPtr<Painting::ChromeWidget> chrome_widget;
    GC::Ptr<DOM::Node> node;
    if (auto result = target_for_mouse_position(visual_viewport_position); result.has_value()) {
        target = move(*result);
        chrome_widget = target->chrome_widget;
        node = target->dom_node();
    }

    auto* target_layout_node = target.has_value() ? target->layout_node(read) : nullptr;

    // NB: A nested navigable gets the release ahead of the check for a press below, as it can know of a press that this
    //     navigable never heard of: the press of a pointer that was locked in it, whose release comes once the lock
    //     ended. It drops a release without a press itself.
    if (target_layout_node && node && !next_pointer_event_is_captured()) {
        auto dispath_result = dispatch_event_to_nested_navigable(*this, *target_layout_node, node, visual_viewport_position, remote_target, [&](EventHandler& event_handler, CSSPixelPoint position) {
            return event_handler.handle_mouseup(position, screen_position, button, buttons, modifiers, remote_target);
        });
        if (dispath_result.has_value())
            return *dispath_result;
    }

    auto click_count = m_mousedown_click_count;
    if (click_count <= 0)
        return EventResult::Dropped;

    if (!target.has_value()) {
        VERIFY(!chrome_widget);

        // NB: Always fire a mouseup event if we've fired a mousedown event. Otherwise, web pages will not have a
        //     chance to end a drag that went outside the window.
        if (auto* document_element = document->document_element(); document_element && m_mousedown_target) {
            auto coordinates = compute_mouse_event_coordinates(visual_viewport_position, viewport_position, *document->layout_node(read));
            dispatch_a_pointer_event_for_a_device_that_supports_hover(read, PointerEventType::PointerUp, document_element, nullptr, coordinates, screen_position, {}, button, buttons, modifiers, click_count);
            return EventResult::Handled;
        }

        return EventResult::Dropped;
    }

    if (!target_layout_node)
        return EventResult::Dropped;

    if (!node)
        return EventResult::Dropped;

    // NB: Search for the first parent of the hit target that's an element.
    //
    // https://www.w3.org/TR/uievents/#event-type-click
    // The click event type MUST be dispatched on the topmost event target indicated by the pointer.
    //
    // https://www.w3.org/TR/uievents/#topmost-event-target
    // The topmost event target MUST be the element highest in the rendering order which is capable of being an
    // event target.
    Layout::Node* layout_node = nullptr;
    if (!parent_element_for_event_dispatch(*target_layout_node, node, layout_node))
        return EventResult::Dropped;

    // NB: A release of a locked pointer stays one, also if a listener ends the lock, and so does the release of a press
    //     of one.
    auto const release_is_locked = pointer_lock_target() != nullptr || m_mousedown_was_locked;
    auto coordinates = compute_mouse_event_coordinates(visual_viewport_position, viewport_position, *layout_node);
    auto dispatched_pointer_up = dispatch_a_pointer_event_for_a_device_that_supports_hover(read, PointerEventType::PointerUp, *node, chrome_widget, coordinates, screen_position, {}, button, buttons, modifiers, click_count);

#if defined(AK_OS_MACOS)
    // INTEROP: Blink, WebKit, and Gecko defer changing a selection clicked for a possible drag until an uncancelled
    //          mouseup. Blink and WebKit clear non-editable selections, while Gecko collapses them to a caret.
    if (m_mousedown_preserved_selection && dispatched_pointer_up.result == PointerEventDispatchResult::RunDefaultActions)
        finish_selection_from_preserved_mousedown(*document, visual_viewport_position);
#endif

    // NB: If the middle button was used to scroll, suppress click and activation behavior.
    auto click_target = target_for_click_event(m_mousedown_target, *node, dispatched_pointer_up.pointer_capture_target);
    if (click_target && !middle_button_autoscrolled) {
        // NB: Mouseup listeners may have invalidated layout. Click offsets are relative to the click target,
        //     which may differ from the mouseup target.
        document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseUp);
        if (auto* click_layout_node = click_target->layout_node(read))
            coordinates = compute_mouse_event_coordinates(visual_viewport_position, viewport_position, *click_layout_node);

        // NB: The link a click can activate is decided before its listeners run, as the click's path is.
        auto const link = link_reached_by_click(*click_target);

        // https://www.w3.org/TR/pointerevents3/#event-dispatch
        // Dispatch event to target following the [UIEVENTS] spec.
        if (fire_click_events(*click_target, coordinates, screen_position, button, buttons, modifiers, click_count)
            && !chrome_widget && !target->is_scrollbar) {
            // NB: Event dispatches above may have run JS that invalidated layout.
            document->update_layout(DOM::UpdateLayoutReason::EventHandlerRunActivationBehavior);

            if (button == UIEvents::MouseButton::Middle && !release_is_locked && maybe_request_paste_for_middle_click(read, *document, visual_viewport_position))
                return EventResult::Handled;

            // FIXME: Currently cannot spawn a new top-level browsing context for new tab operations, because the
            //        new top-level browsing context would be in another process. To fix this, there needs to be
            //        some way to be able to communicate with browsing contexts in remote WebContent processes, and
            //        then step 8 of this algorithm needs to be implemented in LocalNavigable::choose_a_navigable:
            //        https://html.spec.whatwg.org/multipage/document-sequences.html#the-rules-for-choosing-a-navigable
            if (link)
                run_activation_behavior(*link, button, modifiers);
        }
    }

    if (dispatched_pointer_up.result == PointerEventDispatchResult::CancelledByPage)
        return EventResult::Cancelled;
    return EventResult::Handled;
}

struct VisualViewportPanAxes {
    bool x { false };
    bool y { false };

    bool is_empty() const { return !x && !y; }
};

static VisualViewportPanAxes visual_viewport_pan_axes_for_scroll_step(DOM::Document& document, double delta_x, double delta_y)
{
    auto visual_viewport = document.visual_viewport();
    auto maximum_offset_left = document.viewport_rect().width().to_double() - visual_viewport->width();
    auto maximum_offset_top = document.viewport_rect().height().to_double() - visual_viewport->height();
    return {
        .x = (delta_x < 0 && visual_viewport->offset_left() > 0) || (delta_x > 0 && visual_viewport->offset_left() < maximum_offset_left),
        .y = (delta_y < 0 && visual_viewport->offset_top() > 0) || (delta_y > 0 && visual_viewport->offset_top() < maximum_offset_top),
    };
}

// Each box is measured from where its user scroll of the given kind in flight is headed, as the step that continues
// that scroll measures it, so a box already headed for its extent passes the step on to an ancestor. No box around
// `box_ending_scroll_chain` is offered the step.
static Layout::Node* scrolling_box_for_continued_scroll_step(HTML::LocalNavigable& navigable, Layout::Node& target, CSSPixelPoint delta, Compositing::ScrollAnimationKind animation_kind, Layout::Node const* box_ending_scroll_chain)
{
    for (auto* scrolling_box = &target; scrolling_box; scrolling_box = scrolling_box->containing_block()) {
        if (navigable.continued_scroll_step_moves(*scrolling_box, delta, animation_kind)) {
            if (scrolling_box->is_viewport() && !visual_viewport_pan_axes_for_scroll_step(target.document(), delta.x().to_double(), delta.y().to_double()).is_empty())
                return nullptr;
            return scrolling_box;
        }
        if (scrolling_box == box_ending_scroll_chain)
            return nullptr;
    }
    return nullptr;
}

// No box around `box_ending_scroll_chain` is offered the scroll.
static Layout::Node* scroll_containing_block_chain_smoothly(HTML::LocalNavigable& navigable, Layout::Node& node, CSSPixelPoint delta, Painting::ScrollKind scroll_kind, Compositing::ScrollAnimationKind animation_kind, Layout::Node const* box_ending_scroll_chain)
{
    for (auto* scrolling_box = &node; scrolling_box; scrolling_box = scrolling_box->containing_block()) {
        if (navigable.scroll_scrolling_box_by_delta(*scrolling_box, delta, scroll_kind, animation_kind))
            return scrolling_box;
        if (scrolling_box == box_ending_scroll_chain)
            return nullptr;
    }
    return nullptr;
}

static GC::Ptr<HTML::LocalNavigable> local_navigable_with_compositor_context(Page& page, Web::CompositorContextId context_id)
{
    for (auto& navigable : HTML::all_local_navigables()) {
        if (&navigable.page() == &page && navigable.has_compositor_context() && navigable.compositor_context().id() == context_id)
            return navigable;
    }
    return {};
}

void EventHandler::record_input_routing(InputRoutingDecision decision, Optional<AsyncScrollNodeStableID> scroller, GC::Ptr<DOM::Node const> target, InputTraceStage stage)
{
    auto& input_trace = m_navigable->page().input_trace();
    if (!input_trace.is_recording())
        return;
    input_trace.record({
        .input_event_id = handling_input_event_id(),
        .stage = stage,
        .decision = decision,
        .scroller = scroller,
        .dom_target = target ? target->unique_id() : Optional<UniqueNodeID> {},
    });
}

// The scroll containers around the box, innermost first, ending at the viewport.
static Vector<Web::AsyncScrollNodeStableID> wheel_scroll_chain_from(Layout::Node& node)
{
    Vector<Web::AsyncScrollNodeStableID> scroll_chain;
    for (Layout::Node* box = &node; box; box = box->containing_block()) {
        auto const* box_with_style = as_if<Layout::NodeWithStyle>(*box);
        if (!box->is_viewport() && !(box_with_style && box_with_style->is_scroll_container()))
            continue;
        if (auto stable_node_id = Painting::async_scroll_node_stable_id(*box); stable_node_id.has_value())
            scroll_chain.append(*stable_node_id);
    }
    return scroll_chain;
}

EventResult EventHandler::handle_mousewheel(CSSPixelPoint visual_viewport_position, CSSPixelPoint screen_position, u32 button, u32 buttons, u32 modifiers, double wheel_delta_x, double wheel_delta_y, double wheel_tick_120ths_x, double wheel_tick_120ths_y, Web::WheelDeltaPrecision wheel_delta_precision, Web::ScrollGesturePhase scroll_gesture_phase, bool async_scroll_performed_default_action, Optional<AsyncScrollOperation>* async_scroll_operation, Optional<RemoteInputEventTarget>* remote_target, Optional<Web::WheelGestureMark> wheel_gesture_mark)
{
    record_last_known_mouse_position(visual_viewport_position, screen_position, buttons, modifiers);

    if (should_ignore_device_input_event())
        return EventResult::Dropped;

    auto document = m_navigable->active_document();
    if (!document)
        return EventResult::Dropped;
    if (!document->is_fully_active())
        return EventResult::Dropped;

    bool wheel_event_has_delta = wheel_delta_x != 0 || wheel_delta_y != 0;
    auto has_compositor = m_navigable->has_compositor_context();
    auto operation_tracking = async_scroll_operation
        ? Compositing::AsyncScrollOperationTracking::Yes
        : Compositing::AsyncScrollOperationTracking::No;
    auto follow_operation_of = [&](Compositing::WheelEventAnswer const& answer) {
        if (!async_scroll_operation || !answer.operation_id.has_value() || !answer.operation_context_id.has_value())
            return;
        auto navigable = local_navigable_with_compositor_context(m_navigable->page(), *answer.operation_context_id);
        if (!navigable)
            return;
        if (auto const& followed_operation = *async_scroll_operation; followed_operation.has_value() && followed_operation->navigable)
            followed_operation->navigable->forget_expected_wait_for_async_scroll_operation(followed_operation->operation_id);
        // The operation may end, and the navigable adopt its end, before the event is handled.
        navigable->expect_wait_for_async_scroll_operation(*answer.operation_id);
        *async_scroll_operation = AsyncScrollOperation { navigable, *answer.operation_id };
    };

    // NB: Layout reads can remove scrolling boxes before their updated tree reaches the compositor.
    //     Only treat the compositor's display list as outdated when it refers to an older tree structure.
    auto compositor_display_list_is_outdated = [&] {
        auto local_root = m_navigable->local_root();
        if (!local_root->needs_to_record_display_list() && !local_root->has_recording_in_flight())
            return false;
        auto compositor_structural_epoch = local_root->presenter().compositor_display_list_structural_epoch();
        auto root_document = local_root->active_document();
        if (!compositor_structural_epoch.has_value() || !root_document || !root_document->has_paint_state())
            return false;
        Layout::ForcedReadScope root_read { *root_document };
        return *compositor_structural_epoch != root_document->paint_state().visual_context_tree_structural_epoch(root_read);
    };

    // An event that no compositor has seen, such as one a test makes, goes there first, as the UI's events do. The
    // compositor names the gesture of the event, and scrolls by it before the page sees it. A compositor whose display
    // list misses scrollers that this thread removed or added only scrolls once the page lets the event through.
    if (!wheel_gesture_mark.has_value() && has_compositor) {
        bool display_list_is_outdated = compositor_display_list_is_outdated();
        Web::MouseEvent event {
            .type = Web::MouseEvent::Type::MouseWheel,
            .position = m_navigable->page().css_to_device_point(visual_viewport_position),
            .screen_position = m_navigable->page().css_to_device_point(screen_position),
            .button = static_cast<UIEvents::MouseButton>(button),
            .buttons = static_cast<UIEvents::MouseButton>(buttons),
            .modifiers = static_cast<UIEvents::KeyModifier>(modifiers),
            .wheel_delta_x = wheel_delta_x,
            .wheel_delta_y = wheel_delta_y,
            .wheel_tick_120ths_x = wheel_tick_120ths_x,
            .wheel_tick_120ths_y = wheel_tick_120ths_y,
            .wheel_delta_precision = wheel_delta_precision,
            .scroll_gesture_phase = scroll_gesture_phase,
        };
        // NB: The wheel event of a locked pointer goes to the pointer-lock target first, which may cancel its scroll.
        auto routing = display_list_is_outdated || pointer_lock_target() ? Compositing::WheelEventRouting::AfterDispatch : Compositing::WheelEventRouting::BeforeDispatch;
        auto answer = m_navigable->compositor_context().take_wheel_event_from_main_thread(event, operation_tracking, routing);
        if (display_list_is_outdated)
            record_input_routing(InputRoutingDecision::CompositorDisplayListOutdated);
        else
            record_input_routing(answer.routing_decision.value_or(InputRoutingDecision::NoAnswerFromCompositor), answer.routed_scroller, {}, InputTraceStage::CompositorForMainThread);
        wheel_gesture_mark = answer.wheel_gesture_mark;
        async_scroll_performed_default_action = answer.performed_default_action;
        follow_operation_of(answer);
    }

    // The compositor names the gesture of each event, which this navigable follows so that the two route the event
    // alike.
    auto wheel_gesture_id = wheel_gesture_mark.map([](auto const& mark) { return mark.gesture_id; });
    bool continues_latched_gesture = m_wheel_event_target_latch.has_value() && wheel_gesture_id.has_value() && m_wheel_event_target_latch->wheel_gesture_id == wheel_gesture_id;
    if (!continues_latched_gesture)
        m_wheel_event_target_latch.clear();

    bool gesture_lasts_until_fingers_lift = wheel_gesture_mark.has_value() && wheel_gesture_mark->lasts_until_fingers_lift;
    ScopeGuard measure_next_pause_from_end_of_handling = [this, gesture_lasts_until_fingers_lift] {
        m_navigable->did_handle_wheel_event(gesture_lasts_until_fingers_lift);
    };

    // A wheel step is routed against the offsets the compositor holds now, which a step it just took may
    // have moved ahead of any rendering update.
    m_navigable->adopt_pending_async_scroll_offsets(Compositing::AsyncScrollUpdateFreshness::FromCompositor);

    // The end of a gesture settles here once the compositor has had it, so that a snap scroll the compositor starts for
    // it is the scroll the settlement finds in flight rather than one of its own.
    bool gesture_end_awaits_compositor = scroll_gesture_phase == Web::ScrollGesturePhase::Ended && !async_scroll_performed_default_action;
    auto settle_gesture_if_it_ended = [&] {
        if (gesture_end_awaits_compositor)
            m_navigable->note_user_scroll_gesture_phase(Web::ScrollGesturePhase::Ended);
    };
    if (!gesture_end_awaits_compositor)
        m_navigable->note_user_scroll_gesture_phase(scroll_gesture_phase);

    // Wheel activity marks the scroll gesture as still in progress even when it no longer moves any scrolling box. The
    // end of the gesture is not such activity.
    if (scroll_gesture_phase != Web::ScrollGesturePhase::Ended)
        m_navigable->extend_wheel_user_scroll_gesture();
    m_navigable->note_user_scroll_input_intent(wheel_delta_precision == Web::WheelDeltaPrecision::Discrete
            ? Compositing::SnapSelectionStrategy::Type::Direction
            : Compositing::SnapSelectionStrategy::Type::EndPosition);

    Layout::ForcedReadScope read { *document };
    document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseWheel);

    if (!has_committed_root_box()) {
        settle_gesture_if_it_ended();
        return EventResult::Dropped;
    }

    Optional<Target> hit_test_target;
    GC::Ptr<DOM::Node> wheel_event_target_node;
    Layout::Node* wheel_event_target_layout_node = nullptr;
    auto latch_gesture_to_wheel_event_target = [&](Target const& target, Layout::Node* target_layout_node) {
        if (!wheel_event_has_delta || !target.dom_node())
            return;
        m_wheel_event_target_latch = WheelEventTargetLatch {
            .wheel_gesture_id = wheel_gesture_id,
            .wheel_event_target = target.dom_node(),
            .wheel_event_target_pseudo_element = target_layout_node ? target_layout_node->generated_for_pseudo_element() : Optional<CSS::PseudoElement> {},
        };
    };
    if (continues_latched_gesture) {
        wheel_event_target_layout_node = validated_latched_wheel_event_target_layout_node(read, *document);
        if (wheel_event_target_layout_node)
            wheel_event_target_node = m_wheel_event_target_latch->wheel_event_target.ptr();
        else
            continues_latched_gesture = false;
    }
    if (!wheel_event_target_layout_node) {
        hit_test_target = target_for_mouse_position(visual_viewport_position);
        if (hit_test_target.has_value()) {
            wheel_event_target_layout_node = hit_test_target->layout_node(read);
            wheel_event_target_node = hit_test_target->dom_node();
            latch_gesture_to_wheel_event_target(*hit_test_target, wheel_event_target_layout_node);
        }
    }
    // NB: The wheel events of a locked pointer go to the pointer-lock target, as its other events do. A target without
    //     a box of its own gets them by way of the box under the pointer, see dispatch_wheel_event().
    auto pointer_lock_target = this->pointer_lock_target();
    if (pointer_lock_target) {
        wheel_event_target_node = pointer_lock_target;
        if (auto* layout_node = pointer_lock_target->layout_node(read))
            wheel_event_target_layout_node = layout_node;
    }

    if (async_scroll_performed_default_action)
        record_input_routing(InputRoutingDecision::DefaultActionPerformedByCompositor);

    if (!wheel_event_target_layout_node) {
        record_input_routing(InputRoutingDecision::NoWheelTarget);
        settle_gesture_if_it_ended();
        return EventResult::Dropped;
    }

    // A gesture this navigable latched to a target of its own is not offered to a nested navigable again. A nested
    // navigable that has a document takes the event; only the container of one without a document gets it here.
    // NB: Nor is the event of a locked pointer, which goes to the pointer-lock target even if that target, or the box
    //     under the pointer, hosts a navigable.
    bool offer_to_nested_navigable = !pointer_lock_target && (!continues_latched_gesture || m_wheel_event_target_latch->gesture_handed_to_nested_navigable);
    if (wheel_event_target_node && offer_to_nested_navigable) {
        if (auto result = dispatch_event_to_nested_navigable(*this, *wheel_event_target_layout_node, wheel_event_target_node, visual_viewport_position, remote_target, [screen_position, button, buttons, modifiers, wheel_delta_x, wheel_delta_y, wheel_tick_120ths_x, wheel_tick_120ths_y, wheel_delta_precision, scroll_gesture_phase, async_scroll_performed_default_action, async_scroll_operation, remote_target, wheel_gesture_mark](EventHandler& event_handler, CSSPixelPoint position) -> EventResult {
                return event_handler.handle_mousewheel(position, screen_position, button, buttons, modifiers, wheel_delta_x, wheel_delta_y, wheel_tick_120ths_x, wheel_tick_120ths_y, wheel_delta_precision, scroll_gesture_phase, async_scroll_performed_default_action, async_scroll_operation, remote_target, wheel_gesture_mark);
            });
            result.has_value()) {
            record_input_routing(InputRoutingDecision::HandedToNestedNavigable, {}, wheel_event_target_node);
            if (result.value() != EventResult::Dropped) {
                if (result.value() == EventResult::Cancelled)
                    m_wheel_event_target_latch.clear();
                else if (m_wheel_event_target_latch.has_value())
                    m_wheel_event_target_latch->gesture_handed_to_nested_navigable = true;
                return result.value();
            }
            // The listeners of the nested navigable may have changed this document.
            if (continues_latched_gesture) {
                document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseWheel);
                wheel_event_target_layout_node = has_committed_root_box() ? validated_latched_wheel_event_target_layout_node(read, *document) : nullptr;
            } else {
                wheel_event_target_layout_node = hit_test_target->layout_node(read);
            }
            if (!wheel_event_target_layout_node) {
                settle_gesture_if_it_ended();
                return EventResult::Dropped;
            }
        }
    }

    auto dispatch_result = EventResult::Accepted;
    // A step that moves along no axis, as a touchpad sends when fingers come to rest on it or lift off, is no wheel
    // rotation, so no wheel event goes to the page for it. A page could otherwise take one for the start of a scroll,
    // and handle the pinch that follows it as if it were part of that scroll.
    bool moves_along_an_axis = wheel_delta_x != 0 || wheel_delta_y != 0;
    if (wheel_event_target_node && moves_along_an_axis) {
        dispatch_result = dispatch_wheel_event(read, *wheel_event_target_layout_node, visual_viewport_position, screen_position, button, buttons, modifiers, wheel_delta_x, wheel_delta_y, wheel_tick_120ths_x, wheel_tick_120ths_y, !async_scroll_performed_default_action);
        if (dispatch_result == EventResult::Accepted)
            record_input_routing(InputRoutingDecision::DispatchedWheelEvent, {}, wheel_event_target_node);
        else if (dispatch_result == EventResult::Cancelled)
            record_input_routing(InputRoutingDecision::PageCanceledWheelEvent, {}, wheel_event_target_node);
    }
    if (async_scroll_performed_default_action)
        return EventResult::Handled;

    if (dispatch_result == EventResult::Cancelled) {
        // A listener that cancels the event scrolls by itself, so the next event is targeted afresh, by the compositor
        // too.
        m_wheel_event_target_latch.clear();
        if (wheel_gesture_id.has_value() && has_compositor)
            m_navigable->compositor_context().wheel_event_canceled(*wheel_gesture_id);
        settle_gesture_if_it_ended();
        return EventResult::Cancelled;
    }

    // The UI zooms for the step once it learns that the page has not canceled it, so nothing scrolls by it here.
    if (wheel_step_zooms_the_browser(modifiers, wheel_delta_precision)) {
        record_input_routing(InputRoutingDecision::WheelStepZoomsTheBrowser, {}, wheel_event_target_node);
        settle_gesture_if_it_ended();
        return dispatch_result;
    }

    // Without a compositor nothing scrolls by the event.
    if (dispatch_result == EventResult::Dropped || !wheel_gesture_mark.has_value() || !has_compositor || m_navigable->active_document() != document || !document->is_fully_active()) {
        settle_gesture_if_it_ended();
        return dispatch_result;
    }

    // The listeners ran: layout may have changed, and the target may be gone. The compositor scrolls the innermost of
    // the scrollers around the target that it knows.
    document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseWheel);
    Layout::Node* scroll_chain_start = nullptr;
    if (has_committed_root_box()) {
        if (auto pointer_lock_target = this->pointer_lock_target())
            scroll_chain_start = pointer_lock_target->layout_node(read);
        if (!scroll_chain_start)
            scroll_chain_start = validated_latched_wheel_event_target_layout_node(read, *document);
        if (!scroll_chain_start) {
            if (auto fresh_hit_test_target = target_for_mouse_position(visual_viewport_position); fresh_hit_test_target.has_value()) {
                scroll_chain_start = fresh_hit_test_target->layout_node(read);
                latch_gesture_to_wheel_event_target(*fresh_hit_test_target, scroll_chain_start);
            }
        }
        if (!scroll_chain_start)
            scroll_chain_start = document->layout_node(read);
    }

    auto device_position = m_navigable->page().css_to_device_point(visual_viewport_position);
    auto scroll_chain = scroll_chain_start ? wheel_scroll_chain_from(*scroll_chain_start) : Vector<Web::AsyncScrollNodeStableID> {};
    auto last_scroll_request_ids = m_navigable->note_wheel_step_let_through(scroll_chain);
    Compositing::WheelStepLetThrough step {
        .document_id = document->unique_id(),
        .wheel_gesture_mark = *wheel_gesture_mark,
        .position = { static_cast<float>(device_position.x().value()), static_cast<float>(device_position.y().value()) },
        .delta_in_css_pixels = { static_cast<float>(wheel_delta_x), static_cast<float>(wheel_delta_y) },
        .wheel_delta_precision = wheel_delta_precision,
        .scroll_gesture_phase = scroll_gesture_phase,
        .scroll_chain = move(scroll_chain),
        .last_scroll_request_ids = move(last_scroll_request_ids),
    };
    auto answer = m_navigable->compositor_context().wheel_event_let_through(step, operation_tracking);
    record_input_routing(answer.routing_decision.value_or(InputRoutingDecision::NoAnswerFromCompositor), answer.routed_scroller, {}, InputTraceStage::CompositorForMainThread);
    follow_operation_of(answer);
    // The compositor scrolled by the step a moment ago.
    m_navigable->adopt_pending_async_scroll_offsets(Compositing::AsyncScrollUpdateFreshness::FromCompositor);
    settle_gesture_if_it_ended();
    return answer.performed_default_action ? EventResult::Handled : EventResult::Accepted;
}

EventResult EventHandler::dispatch_wheel_event(Layout::BegunRead const& read, Layout::Node& hit_layout_node, CSSPixelPoint visual_viewport_position, CSSPixelPoint screen_position, u32 button, u32 buttons, u32 modifiers, double wheel_delta_x, double wheel_delta_y, double wheel_tick_120ths_x, double wheel_tick_120ths_y, bool is_cancelable)
{
    auto document = m_navigable->active_document();
    if (!document || !document->is_fully_active())
        return EventResult::Dropped;

    GC::Ptr<DOM::Node> node = Painting::node_identity_of(Layout::RustFFI::layout_paintable_event_dispatch_target(
                                                             hit_layout_node.document_host(), &read, Painting::committed_row_slot(hit_layout_node)))
                                  .resolve(*document);
    if (!node)
        return EventResult::Dropped;

    // NB: Search for the first parent of the hit target that's an element.
    Layout::Node* layout_node = nullptr;
    if (!parent_element_for_event_dispatch(hit_layout_node, node, layout_node))
        return EventResult::Dropped;

    // NB: The pointer-lock target gets the wheel events of a locked pointer, also when it has no box that the event
    //     could be aimed at, see handle_mousewheel().
    if (auto pointer_lock_target = this->pointer_lock_target())
        node = pointer_lock_target;

    auto viewport_position = document->visual_viewport()->map_to_layout_viewport(visual_viewport_position);
    auto page_offset = compute_mouse_event_page_offset(viewport_position);
    auto const* offset_layout_node = Painting::has_committed_box(*layout_node) ? layout_node : &hit_layout_node;
    auto offset = Painting::mouse_event_offset(*offset_layout_node, viewport_position);
    auto cancelability = is_cancelable ? UIEvents::WheelEventIsCancelable::Yes : UIEvents::WheelEventIsCancelable::No;
    auto event = UIEvents::create_wheel_event_from_platform_event(HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*node)), m_navigable->active_window_proxy(), UIEvents::EventNames::wheel, screen_position, page_offset, viewport_position, offset, wheel_delta_x, wheel_delta_y, wheel_tick_120ths_x, wheel_tick_120ths_y, button, buttons, modifiers, cancelability);
    return node->dispatch_event(event) ? EventResult::Accepted : EventResult::Cancelled;
}

EventResult EventHandler::dispatch_synthetic_pinch_wheel_event(CSSPixelPoint visual_viewport_position, CSSPixelPoint screen_position, u32 modifiers, double wheel_delta_y, bool is_cancelable, Optional<RemoteInputEventTarget>* remote_target)
{
    auto document = m_navigable->active_document();
    if (!document || !document->is_fully_active())
        return EventResult::Dropped;

    Layout::ForcedReadScope read { *document };
    document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseWheel);

    if (!has_committed_root_box())
        return EventResult::Dropped;

    auto target = target_for_mouse_position(visual_viewport_position);
    if (!target.has_value())
        return EventResult::Dropped;

    auto* target_layout_node = target->layout_node(read);
    auto target_dom_node = target->dom_node();
    if (!target_layout_node || !target_dom_node)
        return EventResult::Dropped;

    if (auto result = dispatch_event_to_nested_navigable(*this, *target_layout_node, target_dom_node, visual_viewport_position, remote_target, [screen_position, modifiers, wheel_delta_y, is_cancelable, remote_target](EventHandler& event_handler, CSSPixelPoint position) -> EventResult {
            return event_handler.dispatch_synthetic_pinch_wheel_event(position, screen_position, modifiers, wheel_delta_y, is_cancelable, remote_target);
        });
        result.has_value()) {
        // A wheel event belongs to the nested document's event path. It does not bubble through the iframe element
        // into this document, and an uncanceled child event must not give the parent another chance to cancel it.
        return result.value();
    }

    modifiers |= UIEvents::KeyModifier::Mod_Ctrl;
    return dispatch_wheel_event(read, *target_layout_node, visual_viewport_position, screen_position, UIEvents::MouseButton::None, UIEvents::MouseButton::None, modifiers, 0, wheel_delta_y, 0, Web::wheel_tick_120ths_from_pixel_delta(wheel_delta_y, Web::WheelDeltaPrecision::Precise), is_cancelable);
}

EventResult EventHandler::handle_mouseleave()
{
    if (should_ignore_device_input_event()) {
        if (m_mousedown_target_is_drag_candidate)
            return cancel_drag_and_drop_event(m_last_known_mouse_visual_viewport_position.value_or({}), m_last_known_mouse_screen_position, UIEvents::MouseButton::Primary, UIEvents::MouseButton::Primary, 0);

        return EventResult::Dropped;
    }

    if (!m_navigable->active_document())
        return EventResult::Dropped;
    if (!m_navigable->active_document()->is_fully_active())
        return EventResult::Dropped;

    Layout::ForcedReadScope read { *m_navigable->active_document() };
    m_navigable->active_document()->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseMove);

    if (!has_committed_root_box())
        return EventResult::Dropped;

    update_cursor(read, nullptr, nullptr, nullptr, nullptr);
    m_last_known_mouse_visual_viewport_position.clear();
    update_nested_navigable_under_pointer(nullptr);

    if (!m_mousedown_target)
        track_the_effective_position_of_the_legacy_mouse_pointer(nullptr);

    return EventResult::Handled;
}

// https://w3c.github.io/pointerevents/#dfn-suppress-a-pointer-event-stream
EventResult EventHandler::handle_mousecancel()
{
    if (should_ignore_device_input_event()) {
        if (m_mousedown_target_is_drag_candidate)
            return cancel_drag_and_drop_event(m_last_known_mouse_visual_viewport_position.value_or({}), m_last_known_mouse_screen_position, UIEvents::MouseButton::Primary, UIEvents::MouseButton::Primary, 0);

        return EventResult::Dropped;
    }

    ScopeGuard clear_mousedown_tracking_and_stop_selection([&] {
        clear_mousedown_tracking();
        stop_updating_selection();
    });

    auto document = m_navigable->active_document();
    if (!document)
        return EventResult::Dropped;
    if (!document->is_fully_active())
        return EventResult::Dropped;

    Layout::ForcedReadScope read { *document };
    document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseCancel);

    if (!has_committed_root_box())
        return EventResult::Dropped;

    // NB: The browser cancels the pointer that presses, so there is a stream to suppress only while a press lasts. The
    //     last pointer event's target is the effective position of the legacy mouse pointer.
    // NB: Once that target is removed, the pointer is over its nearest connected ancestor.
    GC::Ptr<DOM::Node> target = m_effective_legacy_mouse_pointer_position.ptr();
    if (!target)
        target = m_removed_legacy_mouse_target_ancestor;
    if (!m_mousedown_target || !target || !m_mouse_pointer.last_position.has_value())
        return EventResult::Dropped;

    // 1. Fire a pointercancel event.
    // https://w3c.github.io/pointerevents/#dfn-pointercancel
    // The values of the following properties of the pointercancel event MUST match the values of the last dispatched
    // pointer event with the same pointerId: [...] and the coordinates inherited from Mouse Events.
    auto const& last_position = *m_mouse_pointer.last_position;
    dispatch_a_pointer_event_for_a_device_that_supports_hover(read, PointerEventType::PointerCancel, target, nullptr, last_position.coordinates, last_position.screen_position, {}, UIEvents::MouseButton::Primary, m_mouse_pointer.buttons, m_last_known_mouse_modifiers);

    // NB: Dispatching an event may have disturbed the world.
    if (m_navigable->active_document() != document)
        return EventResult::Handled;

    // 2. Fire a pointerout event.
    // 3. Fire a pointerleave event.
    // NB: Moving the legacy mouse pointer out of the window fires both, along with the compatibility mouse events of
    //     a pointerleave event at the window.
    track_the_effective_position_of_the_legacy_mouse_pointer(nullptr);

    // 4. Implicitly release the pointer capture if the pointer is currently captured.
    // NB: Firing the pointercancel event released the capture, and the press is released as this returns.
    // FIXME: Also end a drag that a chrome widget, such as a resize handle, has captured.

    return EventResult::Handled;
}

// The same-process nested navigable the pointer was over last hears that it left, as the pointer moves elsewhere: its
// document hovers nothing more, and fires the boundary events of that.
void EventHandler::update_nested_navigable_under_pointer(GC::Ptr<HTML::LocalNavigable> navigable)
{
    GC::Ptr<HTML::LocalNavigable> previous = m_nested_navigable_under_pointer.ptr();
    m_nested_navigable_under_pointer = navigable;
    if (previous && previous != navigable && !previous->has_been_destroyed())
        (void)previous->event_handler().handle_mouseleave();
}

void EventHandler::update_hover_at_last_known_mouse_position(Optional<i64> visual_animation_sample_time_nanoseconds)
{
    if (!m_last_known_mouse_visual_viewport_position.has_value())
        return;
    // NB: While the mouse pointer is captured, its boundary events and hover follow the capture target rather than
    //     what is under the pointer. A press keeps them where it began, also when it began in a nested document.
    if (mouse_press_began_in_subtree() || m_mouse_pointer.capture_target.ptr() || m_mouse_pointer.pending_capture_target.ptr())
        return;

    update_hover_after_scroll(HoverUpdateCause::PointerRests, *m_last_known_mouse_visual_viewport_position, m_last_known_mouse_screen_position, UIEvents::MouseButton::None, m_last_known_mouse_buttons, m_last_known_mouse_modifiers, {}, visual_animation_sample_time_nanoseconds);
}

// AD-HOC: `hover_target`, where given, is the element the render clock's lane hovered at the position, which the screen
//         shows: the hover goes to it, where a hit test of the host's layout, which has not moved with the lane's
//         hover, could find another.
void EventHandler::update_hover_at(CSSPixelPoint visual_viewport_position, GC::Ptr<DOM::Node> hover_target)
{
    if (m_effective_legacy_mouse_pointer_type != PointerType::Mouse)
        return;
    // https://w3c.github.io/pointerevents/#pointer-capture
    // NB: While the mouse pointer is captured, its boundary events and hover follow the capture target rather than
    //     what is under the pointer.
    if (m_mouse_pointer.capture_target.ptr() || m_mouse_pointer.pending_capture_target.ptr())
        return;
    // NB: A press that began in a nested document keeps the mouse events there until it ends, so this document's hover
    //     waits for it to end too.
    if (!m_mousedown_target && mouse_press_began_in_subtree())
        return;
    // The pointer is where the compositor saw it last, which is as far from where the host last heard of it on screen.
    auto screen_position = visual_viewport_position;
    if (m_last_known_mouse_visual_viewport_position.has_value())
        screen_position = m_last_known_mouse_screen_position + (visual_viewport_position - *m_last_known_mouse_visual_viewport_position);
    record_last_known_mouse_position(visual_viewport_position, screen_position, m_last_known_mouse_buttons, m_last_known_mouse_modifiers);
    // A hit test of the host's own finds what the screen shows where it samples the compositor's animations at the
    // frame time the compositor reported last. The hover the pointer rests on clears the time as it reads it.
    Optional<i64> visual_animation_sample_time_nanoseconds;
    if (!hover_target)
        visual_animation_sample_time_nanoseconds = m_visual_animation_sample_time_nanoseconds;
    update_hover_after_scroll(HoverUpdateCause::PointerMoved, visual_viewport_position, screen_position, UIEvents::MouseButton::None, m_last_known_mouse_buttons, m_last_known_mouse_modifiers, hover_target, visual_animation_sample_time_nanoseconds);
}

// AD-HOC: The hover and the cursor follow what is under the pointer while it rests. A frame may move what is there,
//         and a style a rendering update applies may change the `cursor` of what is there. Blink, WebKit and Gecko
//         hover again after a layout, and Blink resolves the cursor again once a style change moved a box's cursor.
//         The event loop follows the pointer once a frame shows the change, between two tasks or as the next rendering
//         update begins, where it reads the frame's hit-test list.
void EventHandler::update_hover_after_rendering_update()
{
    auto document = m_navigable->active_document();
    if (document && document->take_cursor_may_be_stale())
        note_hover_may_be_stale();
}

void EventHandler::note_frame_landed(FramePlacement frame_placement)
{
    if (frame_placement == FramePlacement::Changed)
        note_hover_may_be_stale();
}

void EventHandler::note_hover_may_be_stale()
{
    // The next move hovers where the pointer is, where none has said yet.
    if (!m_last_known_mouse_visual_viewport_position.has_value())
        return;
    m_hover_may_be_stale = true;
    HTML::main_thread_event_loop().note_hover_may_be_stale(*m_navigable);
}

void EventHandler::note_animated_content_moved_under_pointer(i64 frame_time_nanoseconds)
{
    note_hover_may_be_stale();
    if (m_hover_may_be_stale)
        m_visual_animation_sample_time_nanoseconds = frame_time_nanoseconds;
}

bool EventHandler::update_hover_where_the_pointer_rests(HTML::HoverUpdatePoint hover_update_point)
{
    if (!m_hover_may_be_stale)
        return false;
    // https://w3c.github.io/pointerlock/#dfn-pointer-lock-state
    // There will be no dispatching of events that require the concept of a mouse cursor: namely, mouseenter,
    // mouseleave, mouseover, mouseout, drag, and drop.
    // NB: Nor does a cursor or a hovered link follow what moves under a locked pointer. The hover catches up once the
    //     lock ends, see Page::did_unlock_pointer().
    if (PointerLock::pointer_lock_target(m_navigable->page())) {
        m_hover_may_be_stale = false;
        m_visual_animation_sample_time_nanoseconds.clear();
        return false;
    }
    auto document = m_navigable->active_document();
    if (!document || !m_last_known_mouse_visual_viewport_position.has_value()) {
        m_hover_may_be_stale = false;
        return false;
    }
    // A style or layout the host owes, and a hit-test list that is not current, each come with a frame: the hover
    // follows once it landed. A rendering update brings the style and layout up to date as it begins, which the hover
    // may do ahead of it.
    if (document->layout_is_known_stale()) {
        return true;
    }
    Layout::ForcedReadScope read { *document };
    if (hover_update_point == HTML::HoverUpdatePoint::BetweenTasks && (document->style_computer().style_engine().has_pending_transaction(read) || !document->layout_is_up_to_date())) {
        return true;
    }
    // A layout the host does not know is stale may still be. The update lays the document out, or lets its style
    // update fly.
    if (hover_update_point == HTML::HoverUpdatePoint::RenderingUpdateBegins) {
        document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseMove);
        if (document->layout_is_known_stale())
            return true;
    }
    if (hover_update_point == HTML::HoverUpdatePoint::BetweenTasks && !document->hit_test_items_on_screen_are_current(read)) {
        return true;
    }
    m_hover_may_be_stale = false;
    auto visual_animation_sample_time_nanoseconds = m_visual_animation_sample_time_nanoseconds;
    m_visual_animation_sample_time_nanoseconds.clear();
    if (should_ignore_device_input_event() || !document->is_fully_active() || !has_committed_root_box())
        return false;
    // The hover moves where another node is under the pointer. Where the same node is, only its cursor may have
    // changed, which is shown without the boundary events and the style work of a hover.
    auto target = target_for_mouse_position(*m_last_known_mouse_visual_viewport_position, visual_animation_sample_time_nanoseconds);
    auto node = target.has_value() ? target->dom_node() : nullptr;
    auto* target_layout_node = target.has_value() ? target->layout_node(read) : nullptr;
    if (node && target_layout_node && !Painting::is_navigable_container_viewport_paintable(*target_layout_node)) {
        bool const hit_node_is_hovered = node.ptr() == document->hovered_node();
        Layout::Node* layout_node = nullptr;
        bool const events_go_to_an_element = parent_element_for_event_dispatch(*target_layout_node, node, layout_node);
        if (hit_node_is_hovered) {
            if (events_go_to_an_element)
                update_cursor(read, target_layout_node, *node, layout_node, target->chrome_widget, target->is_text_fragment);
            return false;
        }
        bool const full_update_would_hit_test_and_find_what_the_mouse_hovers_again = events_go_to_an_element
            && m_effective_legacy_mouse_pointer_type == PointerType::Mouse
            && m_effective_legacy_mouse_pointer_position == node
            && m_native_mouse_hover_target == node
            && !m_mousedown_target
            && !m_nested_navigable_under_pointer;
        if (full_update_would_hit_test_and_find_what_the_mouse_hovers_again) {
            if (!m_navigable->leave_hover_update_to_end_of_user_scroll()) {
                update_cursor(read, target_layout_node, *node, layout_node, target->chrome_widget, target->is_text_fragment);
                report_hovered_link_to_client(node);
            }
            return false;
        }
    }
    update_hover_at_last_known_mouse_position(visual_animation_sample_time_nanoseconds);
    return false;
}

void EventHandler::update_hover_after_scroll(HoverUpdateCause cause, CSSPixelPoint visual_viewport_position, CSSPixelPoint screen_position, unsigned button, unsigned buttons, unsigned modifiers, GC::Ptr<DOM::Node> hover_target, Optional<i64> visual_animation_sample_time_nanoseconds)
{
    if (m_effective_legacy_mouse_pointer_type != PointerType::Mouse)
        return;
    if (should_ignore_device_input_event())
        return;
    // https://w3c.github.io/pointerlock/#dfn-pointer-lock-state
    // There will be no dispatching of events that require the concept of a mouse cursor: namely, mouseenter,
    // mouseleave, mouseover, mouseout, drag, and drop.
    if (PointerLock::pointer_lock_target(m_navigable->page()))
        return;
    // NB: A pointer at rest waits for a scroll of the user's to stop moving, here or in the frame the update reached.
    //     The update then starts from this position, of which a nested navigable hears nothing else.
    if (cause == HoverUpdateCause::PointerRests && m_navigable->leave_hover_update_to_end_of_user_scroll()) {
        record_last_known_mouse_position(visual_viewport_position, screen_position, buttons, modifiers);
        return;
    }

    auto document = m_navigable->active_document();
    if (!document || !document->is_fully_active())
        return;

    auto viewport_position = document->visual_viewport()->map_to_layout_viewport(visual_viewport_position);
    Layout::ForcedReadScope read { *document };
    document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseMove);

    if (!has_committed_root_box())
        return;

    // A hover target of a lane's keeps the hover in this document, where it may be the element of the nested navigable
    // the pointer is over.
    auto hover_target_nested_navigable = [&]() -> GC::Ptr<HTML::LocalNavigable> {
        auto* layout_node = hover_target ? hover_target->unsafe_layout_node(read) : nullptr;
        return layout_node ? local_nested_navigable_at(*layout_node, hover_target) : nullptr;
    };

    // The nested navigable the pointer leaves hears of it before anything here does, as its events may disturb the
    // world: the hover is hit tested here after them.
    if (m_nested_navigable_under_pointer) {
        auto nested_navigable = [&]() -> GC::Ptr<HTML::LocalNavigable> {
            if (hover_target)
                return hover_target_nested_navigable();
            auto hit = target_for_mouse_position(visual_viewport_position, visual_animation_sample_time_nanoseconds);
            auto* layout_node = hit.has_value() ? hit->layout_node(read) : nullptr;
            return layout_node ? local_nested_navigable_at(*layout_node, hit->dom_node()) : nullptr;
        }();
        if (nested_navigable != m_nested_navigable_under_pointer.ptr()) {
            update_nested_navigable_under_pointer(nullptr);
            if (m_navigable->active_document() != document || !document->is_fully_active())
                return;
            document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseMove);
            if (!has_committed_root_box())
                return;
        }
    }

    Optional<Target> target;
    RefPtr<Painting::ChromeWidget> chrome_widget;
    GC::Ptr<DOM::Node> node;
    bool hit_text_fragment = false;
    if (auto result = target_for_mouse_position(visual_viewport_position, visual_animation_sample_time_nanoseconds); result.has_value()) {
        target = move(*result);
        chrome_widget = target->chrome_widget;
        node = target->dom_node();
        hit_text_fragment = target->is_text_fragment;
    }

    ArmedScopeGuard clear_hover = [&] {
        update_cursor(read, nullptr, nullptr, nullptr, nullptr);
        track_the_effective_position_of_the_legacy_mouse_pointer(nullptr);
    };

    if (!target.has_value())
        return;

    if (!node)
        return;

    auto* target_layout_node = target->layout_node(read);
    if (hover_target && hover_target != node) {
        if (auto* hover_target_layout_node = hover_target->unsafe_layout_node(read)) {
            node = hover_target;
            target_layout_node = hover_target_layout_node;
            chrome_widget = nullptr;
            hit_text_fragment = false;
        }
    }
    if (!target_layout_node)
        return;

    if (!hover_target) {
        auto nested_navigable = local_nested_navigable_at(*target_layout_node, node);
        auto dispatch_result = dispatch_event_to_nested_navigable(*this, *target_layout_node, node, visual_viewport_position, nullptr, [&](EventHandler& event_handler, CSSPixelPoint position) {
            event_handler.update_hover_after_scroll(cause, position, screen_position, button, buttons, modifiers);
            return EventResult::Handled;
        });
        if (dispatch_result.has_value()) {
            update_nested_navigable_under_pointer(nested_navigable);
            clear_hover.disarm();
            return;
        }
    }
    // NB: The nested navigable the pointer left heard of it before the hit test.
    m_nested_navigable_under_pointer = hover_target ? hover_target_nested_navigable() : nullptr;

    Layout::Node* layout_node = nullptr;
    if (!parent_element_for_event_dispatch(*target_layout_node, node, layout_node))
        return;

    update_cursor(read, target_layout_node, *node, layout_node, chrome_widget, hit_text_fragment);

    auto coordinates = compute_mouse_event_coordinates(visual_viewport_position, viewport_position, *layout_node);
    track_the_effective_position_of_the_legacy_mouse_pointer(node, DOM::HoverEventData {
                                                                       .screen_position = screen_position,
                                                                       .page_offset = coordinates.page_offset,
                                                                       .viewport_position = coordinates.viewport_position,
                                                                       .offset = coordinates.offset,
                                                                       .button = button,
                                                                       .buttons = buttons,
                                                                       .modifiers = modifiers,
                                                                   });
    clear_hover.disarm();
}

// https://github.com/w3c/uievents/issues/183#issuecomment-448091687
static constexpr bool is_enter_key_or_interoperable_enter_key_combo(UIEvents::KeyCode key, u32 modifiers)
{
    if (key != UIEvents::KeyCode::Key_Return)
        return false;
    if (!(modifiers & ~UIEvents::Mod_Keypad))
        return true;
    if (modifiers & (UIEvents::KeyModifier::Mod_Shift | UIEvents::KeyModifier::Mod_Ctrl))
        return true;
    return false;
}

static bool should_ignore_keydown_event(u32 code_point, u32 modifiers, bool should_insert_text)
{
    if (code_point == 0 || code_point == 27)
        return true;

    if (modifiers & UIEvents::KeyModifier::Mod_Super)
        return true;

    if ((modifiers & UIEvents::KeyModifier::Mod_Ctrl) && !(modifiers & UIEvents::KeyModifier::Mod_Alt))
        return true;

    if ((modifiers & UIEvents::KeyModifier::Mod_Alt) && !should_insert_text)
        return true;

    return false;
}

static Optional<Utf16FlyString> input_type_for_delete_key(UIEvents::KeyCode key)
{
    if (key == UIEvents::KeyCode::Key_Backspace)
        return UIEvents::InputTypes::deleteContentBackward;
    if (key == UIEvents::KeyCode::Key_Delete)
        return UIEvents::InputTypes::deleteContentForward;
    return {};
}

GC::Ptr<DOM::Node> EventHandler::scroll_target_for_key_input() const
{
    auto document = m_navigable->active_document();
    if (!document)
        return nullptr;
    if (auto focused_area = document->focused_area())
        return focused_area;
    // Clicking a non-focusable scroll container still makes it the target of subsequent scroll keys.
    auto last_mousedown_target = m_last_mousedown_target.ptr();
    if (last_mousedown_target && last_mousedown_target->is_connected() && &last_mousedown_target->document() == document.ptr())
        return last_mousedown_target;
    return nullptr;
}

// FIXME: Implement scroll by line and by page instead of approximating the behavior of other browsers.
static constexpr int arrow_key_scroll_distance = 100;

int EventHandler::page_scroll_distance_for_key_input() const
{
    auto window = m_navigable->active_document()->window();
    return window->inner_height() - (window->outer_height() - window->inner_height());
}

static bool focused_area_activates_on_space(DOM::Node const* focused_area)
{
    return is<HTML::HTMLButtonElement>(focused_area)
        || is<HTML::HTMLInputElement>(focused_area)
        || is<HTML::HTMLSelectElement>(focused_area)
        || is<HTML::HTMLSummaryElement>(focused_area);
}

EventHandler::KeyboardScrollSnapshot EventHandler::keyboard_scroll_snapshot() const
{
    auto document = m_navigable->active_document();
    if (!document || !document->is_fully_active() || !m_navigable->is_top_level_traversable())
        return {};
    Layout::ForcedReadScope read { *document };

    KeyboardScrollSnapshot snapshot;
    snapshot.scroll_target = scroll_target_for_key_input();
    auto focused_area = document->focused_area();

    // Remember the entire composed path even when scrolling is blocked: removing a listener on it can make the
    // next snapshot eligible. These weak dependencies let mutations elsewhere avoid invalidating keyboard routing.
    auto event = UIEvents::create_keyboard_event_from_platform_event(HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*document)), UIEvents::EventNames::keydown, UIEvents::Key_Space, 0, ' ', false);
    DOM::EventTarget* event_target = focused_area.ptr();
    if (!event_target)
        event_target = document->body() ?: &document->root();
    bool has_blocking_keyboard_listeners = false;
    auto& origin = *event_target;
    for (; event_target; event_target = DOM::get_the_parent(*event_target, *event, origin)) {
        snapshot.event_path.append(event_target);
        // NB: A passive listener can't cancel the key's default action, so the compositor scrolls ahead of it. One that
        //     moves focus or adds a blocking listener only changes what the next key does.
        has_blocking_keyboard_listeners |= event_target->has_blocking_keyboard_event_listener();
    }

    if (document->page().focused_navigable().ptr() != m_navigable.ptr()
        || !document->page().client().has_focus()
        || !document->has_committed_viewport_box() || document->active_input_events_target()
        || should_ignore_device_input_event() || has_blocking_keyboard_listeners
        || focused_area_activates_on_space(focused_area.ptr()) || is<HTML::NavigableContainer>(focused_area.ptr())
        || is<HTML::HTMLMediaElement>(focused_area.ptr()))
        return snapshot;

    Layout::Node* target = document->layout_node(read);
    if (auto scroll_target = snapshot.scroll_target.ptr(); scroll_target && scroll_target->layout_node(read))
        target = scroll_target->layout_node(read);
    if (!target)
        return snapshot;
    Layout::Node* scrolling_box = target;
    if (!target->is_viewport()) {
        // The compositor starts a key scroll at the first box a wheel can scroll. If a box around the target keeps the
        // scrolls of keys to itself, the keys are scrolled by here, where every box in the chain is seen.
        for (auto delta : { Gfx::FloatPoint { 1, 0 }, Gfx::FloatPoint { 0, 1 } }) {
            auto const* box_ending_scroll_chain = Painting::box_ending_scroll_chain(*target, delta.x(), delta.y());
            if (!box_ending_scroll_chain || box_ending_scroll_chain->is_viewport())
                continue;
            auto wheel_scrollable_axes = Painting::wheel_scrollable_axes(*box_ending_scroll_chain);
            if (!wheel_scrollable_axes.horizontal && !wheel_scrollable_axes.vertical)
                return snapshot;
        }
        scrolling_box = Painting::first_wheel_scrollable_box_in_containing_block_chain(*target);
        if (!scrolling_box)
            scrolling_box = document->layout_node(read);
        if (!scrolling_box)
            return snapshot;
    }
    snapshot.state = {
        .target = Painting::async_scroll_node_stable_id(*scrolling_box),
        .page_scroll_distance = static_cast<float>(page_scroll_distance_for_key_input() * document->page().client().device_pixels_per_css_pixel()),
        .arrow_scroll_distance = static_cast<float>(arrow_key_scroll_distance * document->page().client().device_pixels_per_css_pixel()),
    };
    return snapshot;
}

EventResult EventHandler::handle_text_editing_command(TextEditingCommand const& command)
{
    auto document = m_navigable->active_document();
    if (!document || !document->is_fully_active())
        return EventResult::Dropped;
    auto* target = document->active_input_events_target();
    if (!target)
        return EventResult::Accepted;
    auto scope = target->mouse_selection_scope();
    if (!scope || !scope->is_connected())
        return EventResult::Handled;
    auto collapse = command.extend_selection ? InputEventsTarget::CollapseSelection::No : InputEventsTarget::CollapseSelection::Yes;
    using Type = TextEditingCommand::Type;
    switch (command.type) {
    case Type::MoveBackward:
        target->decrement_cursor_position_offset(collapse);
        break;
    case Type::MoveForward:
        target->increment_cursor_position_offset(collapse);
        break;
    case Type::MoveWordBackward:
        target->decrement_cursor_position_to_previous_word(collapse);
        break;
    case Type::MoveWordForward:
        target->increment_cursor_position_to_next_word(collapse);
        break;
    case Type::MoveUp:
        target->decrement_cursor_position_to_previous_line(collapse);
        break;
    case Type::MoveDown:
        target->increment_cursor_position_to_next_line(collapse);
        break;
    case Type::MoveToBeginningOfParagraph:
        target->move_cursor_to_start_of_paragraph(collapse);
        break;
    case Type::MoveToEndOfParagraph:
        target->move_cursor_to_end_of_paragraph(collapse);
        break;
    case Type::MoveToBeginningOfLine:
        target->move_cursor_to_start_of_current_line(collapse);
        break;
    case Type::MoveToEndOfLine:
        target->move_cursor_to_end_of_current_line(collapse);
        break;
    case Type::MoveToLeftEndOfLine:
        target->move_cursor_to_physical_line_boundary(true, collapse);
        break;
    case Type::MoveToRightEndOfLine:
        target->move_cursor_to_physical_line_boundary(false, collapse);
        break;
    case Type::PageUp:
        target->move_cursor_to_previous_page(collapse);
        break;
    case Type::PageDown:
        target->move_cursor_to_next_page(collapse);
        break;
    case Type::DeleteBackward:
    case Type::DeleteForward:
    case Type::DeleteWordBackward:
    case Type::DeleteWordForward:
    case Type::DeleteToEndOfParagraph: {
        auto input_type = UIEvents::InputTypes::deleteContentBackward;
        switch (command.type) {
        case Type::DeleteForward:
            input_type = UIEvents::InputTypes::deleteContentForward;
            break;
        case Type::DeleteWordBackward:
            input_type = UIEvents::InputTypes::deleteWordBackward;
            break;
        case Type::DeleteWordForward:
            input_type = UIEvents::InputTypes::deleteWordForward;
            break;
        case Type::DeleteToEndOfParagraph:
            input_type = UIEvents::InputTypes::deleteHardLineForward;
            break;
        default:
            break;
        }
        GC::Root<DOM::Document> rooted_document { document };
        GC::Root<GC::Cell> rooted_target { target->as_cell() };
        GC::Root<DOM::Node> scope { target->mouse_selection_scope() };
        GC::Root<DOM::StaticRange> range { target->deletion_target_range(input_type) };
        if (!range)
            return EventResult::Handled;
        bool selected = false;
        if (auto* control = document->focused_area() ? as_if<HTML::FormAssociatedTextControlElement>(*document->focused_area()) : nullptr)
            selected = control->selection_start() != control->selection_end();
        else if (auto selection = document->get_selection())
            selected = !selection->is_collapsed();
        if (selected)
            input_type = first_is_one_of(command.type, Type::DeleteBackward, Type::DeleteWordBackward)
                ? UIEvents::InputTypes::deleteContentBackward
                : UIEvents::InputTypes::deleteContentForward;
        auto result = input_event(UIEvents::EventNames::beforeinput, input_type, m_navigable, 0u, range.ptr());
        if (result != EventResult::Accepted)
            return result;
        if (m_navigable->active_document() != document || !document->is_fully_active()
            || document->active_input_events_target() != target || !scope || !scope->is_connected()
            || target->mouse_selection_scope().ptr() != scope.ptr())
            return EventResult::Handled;
        if (!target->deletion_target_range(input_type))
            return EventResult::Handled;
        target->handle_delete(input_type);
        break;
    }
    default:
        return EventResult::Dropped;
    }
    return EventResult::Handled;
}

static bool s_is_handling_user_key_press_or_paste = false;

bool EventHandler::is_handling_user_key_press_or_paste()
{
    return s_is_handling_user_key_press_or_paste;
}

EventResult EventHandler::handle_keydown(UIEvents::KeyCode key, u32 modifiers, u32 code_point, bool repeat, bool should_insert_text, bool async_scroll_performed_default_action, ReadonlySpan<TextEditingCommand> editing_commands, bool native_editing_binding_resolved, UIEvents::KeyCode physical_key)
{
    TemporaryChange handling_user_key_press { s_is_handling_user_key_press_or_paste, true };
    if (!m_navigable->active_document())
        return EventResult::Dropped;
    if (!m_navigable->active_document()->is_fully_active())
        return EventResult::Dropped;

    // Using the keyboard means focus is indicated again, even if a click moved it last. A shortcut, with Ctrl, Alt, or
    // Super held, doesn't count.
    if (!(modifiers & (UIEvents::KeyModifier::Mod_Alt | UIEvents::KeyModifier::Mod_Ctrl | UIEvents::KeyModifier::Mod_Super)))
        m_navigable->active_document()->note_keyboard_interaction();

    if (should_ignore_device_input_event() && m_mousedown_target_is_drag_candidate && key == UIEvents::KeyCode::Key_Escape)
        return cancel_drag_and_drop_event(m_last_known_mouse_visual_viewport_position.value_or({}), m_last_known_mouse_screen_position, UIEvents::MouseButton::Primary, m_last_known_mouse_buttons, modifiers);

    auto handle_delete_key = [&](InputEventsTarget& target) -> Optional<EventResult> {
        // Backspace and Delete with the platform's word modifier delete a word.
        if ((modifiers & UIEvents::Mod_PlatformWordJump) && (key == UIEvents::KeyCode::Key_Backspace || key == UIEvents::KeyCode::Key_Delete)) {
            auto type = key == UIEvents::KeyCode::Key_Backspace ? TextEditingCommand::Type::DeleteWordBackward : TextEditingCommand::Type::DeleteWordForward;
            return handle_text_editing_command({ .type = type });
        }

        auto input_type = input_type_for_delete_key(key);
        if (!input_type.has_value())
            return {};

        auto beforeinput_result = input_event(UIEvents::EventNames::beforeinput, input_type.value(), m_navigable, code_point);
        if (beforeinput_result == EventResult::Cancelled)
            return beforeinput_result;

        target.handle_delete(input_type.value());
        return EventResult::Handled;
    };

    // A plain Tab types in a writing suggestion that's showing, rather than moving focus. The suggestion takes the key
    // ahead of the page, as an input method does — so the page sees the keydown but can't cancel it.
    if (key == UIEvents::KeyCode::Key_Tab && !(modifiers & (UIEvents::KeyModifier::Mod_Alt | UIEvents::KeyModifier::Mod_Ctrl | UIEvents::KeyModifier::Mod_Shift | UIEvents::KeyModifier::Mod_Super))) {
        GC::Ref<DOM::Document> document = *m_navigable->active_document();
        if (auto* controller = document->writing_suggestion_controller_if_exists(); controller && controller->can_accept()) {
            auto* target = document->active_input_events_target();
            if (!target)
                return EventResult::Handled;
            GC::Root<GC::Cell> rooted_target { target->as_cell() };

            // https://w3c.github.io/uievents/#determine-keydown-keyup-keyCode
            // If an Input Method Editor is processing key input and the event is keydown, return 229.
            static constexpr u32 input_method_key_code = 229;
            fire_keyboard_event(UIEvents::EventNames::keydown, m_navigable, key, modifiers, code_point, repeat, input_method_key_code, physical_key);
            if (m_navigable->active_document() != document || !document->is_fully_active() || document->active_input_events_target() != target)
                return EventResult::Handled;

            // A keydown listener that moved the caret or changed the text leaves nothing to accept.
            auto suggestion = controller->accept();
            if (!suggestion.has_value())
                return EventResult::Handled;

            FIRE(input_event(UIEvents::EventNames::beforeinput, UIEvents::InputTypes::insertText, m_navigable, *suggestion));
            FIRE(fire_text_input_event(m_navigable, *suggestion));
            if (m_navigable->active_document() != document || !document->is_fully_active() || document->active_input_events_target() != target)
                return EventResult::Handled;
            target->handle_insert(UIEvents::InputTypes::insertText, *suggestion);
            return EventResult::Handled;
        }
    }

    // https://html.spec.whatwg.org/multipage/interaction.html#close-requests
    // NB: Stopping autoscroll and dismissing a writing suggestion take Escape ahead of fullscreen, below.
    if (key == UIEvents::KeyCode::Key_Escape && !m_middle_button_scroll_handler) {
        GC::Ref<DOM::Document> document = *m_navigable->active_document();
        auto* controller = document->writing_suggestion_controller_if_exists();
        bool suggestion_is_showing = controller && controller->showing().has_value();

        // AD-HOC: The spec checks only the document that the close request targets. But while an ancestor document's
        //         element is fullscreen (one containing this document's iframe, e.g.), this document has no fullscreen
        //         element of its own. So check the topmost ancestor document in this process instead — otherwise a
        //         page that cancels Escape in a focused iframe keeps the user in fullscreen.
        GC::Ref<DOM::Document> topmost_document = document;
        while (auto container_document = topmost_document->container_document())
            topmost_document = *container_document;

        // 1. If document's fullscreen element is not null, then:
        if (!suggestion_is_showing && topmost_document->fullscreen()) {
            // 1. Fully exit fullscreen given document's node navigable's top-level traversable's active document.
            // NB: That document runs the steps in the process holding the top-level traversable, which the chrome
            //     hands the request to.
            m_navigable->page().client().page_did_request_fully_exit_fullscreen();
            // 2. Return.
            // NOTE: This does not fire any relevant event, such as keydown; it only causes fullscreenchange to be
            //       eventually fired.
            return EventResult::Handled;
        }
    }

    GC::Root<DOM::Document> native_command_document;
    if (native_editing_binding_resolved)
        native_command_document = m_navigable->active_document();
    auto document_before_keydown = m_navigable->active_document();
    GC::Ptr<DOM::Node> focused_area_before_keydown = document_before_keydown->focused_area();
    GC::Ptr<HTML::Navigable> focused_navigable_before_keydown = m_navigable->page().focused_navigable();
    auto dispatch_result = fire_keyboard_event(UIEvents::EventNames::keydown, m_navigable, key, modifiers, code_point, repeat, {}, physical_key);
    if (dispatch_result != EventResult::Accepted) {
        // A page that handles Tab or Escape itself gets the key, and the writing suggestion is dropped.
        if (first_is_one_of(key, UIEvents::KeyCode::Key_Tab, UIEvents::KeyCode::Key_Escape)) {
            if (auto document = m_navigable->active_document(); document && document->writing_suggestion_controller_if_exists())
                document->writing_suggestion_controller_if_exists()->dismiss();
        }
        return dispatch_result;
    }

    // INTEROP: When keydown moves focus to another navigable, the key fires no keypress and has no default action.
    if (m_navigable->page().focused_navigable() != focused_navigable_before_keydown)
        return EventResult::Handled;

    if (key == UIEvents::Key_Menu) {
        if (!repeat && m_navigable->active_document() == document_before_keydown && document_before_keydown->is_fully_active())
            show_keyboard_context_menu(*document_before_keydown, modifiers);
        return EventResult::Handled;
    }

    // INTEROP: Space opens the picker of a date or time input on keydown, so it fires no keypress.
    if (key == UIEvents::Key_Space && !(modifiers & (UIEvents::Mod_Ctrl | UIEvents::Mod_Alt | UIEvents::Mod_Super))) {
        if (auto* input = as_if<HTML::HTMLInputElement>(m_navigable->active_document()->focused_area().ptr()); input && input->has_date_picker() && input->is_mutable()) {
            input->show_the_picker_if_applicable();
            return EventResult::Handled;
        }
    }

    // https://w3c.github.io/uievents/#event-type-keypress
    // If supported by a user agent, this event MUST be dispatched when a key is pressed down, if and only if that key
    // normally produces a character value.
    // AD-HOC: The spec's character values cover only letters, numbers, punctuation and symbols. We fire keypress for
    //         any key that produces a non-control character in the BMP, matching other engines.
    // AD-HOC: For web compat and for interop with other engines, we make an exception here for the Enter key. See:
    //         https://github.com/w3c/uievents/issues/183#issuecomment-448091687 and
    //         https://github.com/w3c/uievents/issues/266#issuecomment-1887917756
    if ((UIEvents::produces_keypress(code_point) && !should_ignore_keydown_event(code_point, modifiers, should_insert_text))
        || is_enter_key_or_interoperable_enter_key_combo(key, modifiers)) {
        dispatch_result = fire_keyboard_event(UIEvents::EventNames::keypress, m_navigable, key, modifiers, code_point, repeat, {}, physical_key);
        if (dispatch_result != EventResult::Accepted)
            return dispatch_result;
    }

    if (native_editing_binding_resolved) {
        for (auto const& command : editing_commands) {
            if (m_navigable->active_document().ptr() != native_command_document.ptr() || !native_command_document->is_fully_active())
                return EventResult::Dropped;
            auto navigable = m_navigable->page().hosted_focused_navigable();
            if (!navigable)
                return EventResult::Dropped;
            auto result = navigable->event_handler().handle_text_editing_command(command);
            if (result != EventResult::Handled && result != EventResult::Accepted)
                return result;
        }
        return EventResult::Handled;
    }

    // The compositor already performed this key's default action. Do not scroll twice, or insert text if focus has
    // since moved into an editor. DOM keydown/keypress dispatch above is still required.
    if (async_scroll_performed_default_action)
        return EventResult::Handled;

    GC::Ref<DOM::Document> document = *m_navigable->active_document();

    if (auto* select = as_if<HTML::HTMLSelectElement>(document->focused_area().ptr())) {
        // NB: libweb_rust runs the default action of a key for the select element, see
        //     Rust/src/html/select_rendering.rs. Only these keys, without a modifier key but Shift, move through the
        //     options of a list box.
        auto list_box_modifiers = modifiers & ~UIEvents::Mod_Keypad;
        Optional<DOM::RustFFI::ListBoxKey> list_box_key;
        if (list_box_modifiers == UIEvents::Mod_None || list_box_modifiers == UIEvents::Mod_Shift) {
            switch (key) {
            case UIEvents::KeyCode::Key_Down:
                list_box_key = DOM::RustFFI::ListBoxKey::Down;
                break;
            case UIEvents::KeyCode::Key_Up:
                list_box_key = DOM::RustFFI::ListBoxKey::Up;
                break;
            case UIEvents::KeyCode::Key_Home:
                list_box_key = DOM::RustFFI::ListBoxKey::Home;
                break;
            case UIEvents::KeyCode::Key_End:
                list_box_key = DOM::RustFFI::ListBoxKey::End;
                break;
            default:
                break;
            }
        }
        auto types_a_character = code_point >= ' ' && !(code_point >= 0x7F && code_point <= 0x9F) && !is_unicode_surrogate(code_point)
            && !should_ignore_keydown_event(code_point, modifiers, should_insert_text);
        if ((list_box_key.has_value() || types_a_character)
            && DOM::RustFFI::rust_html_select_handle_key(select, list_box_key.has_value(), list_box_key.value_or(DOM::RustFFI::ListBoxKey::Down), list_box_modifiers == UIEvents::Mod_Shift, types_a_character, code_point))
            return EventResult::Handled;
    }

    // NB: A focused date or time input edits its fields with the keyboard.
    if (auto* input = as_if<HTML::HTMLInputElement>(document->focused_area().ptr()); input && input->has_date_picker()) {
        if (input->handle_date_time_field_key(key, modifiers & ~UIEvents::Mod_Keypad, code_point))
            return EventResult::Handled;
    }

    // AD-HOC: Like in other engines, the arrow and page keys step the value of a range input.
    if (auto* input = as_if<HTML::HTMLInputElement>(document->focused_area().ptr()); input && input == focused_area_before_keydown.ptr() && input->handle_range_key(key, modifiers & ~UIEvents::Mod_Keypad))
        return EventResult::Handled;

    // AD-HOC: The spec leaves keyboard navigation within a radio button group to platform conventions. The arrow keys
    //         move the focus within the group, and check the radio button they move it to.
    if (auto* input = as_if<HTML::HTMLInputElement>(document->focused_area().ptr()); input && input == focused_area_before_keydown.ptr() && input->handle_radio_button_key(key, modifiers & ~UIEvents::Mod_Keypad))
        return EventResult::Handled;

    if (!(modifiers & UIEvents::KeyModifier::Mod_Ctrl)) {
        if (key == UIEvents::KeyCode::Key_Tab)
            return focus_sequentially(modifiers & UIEvents::KeyModifier::Mod_Shift ? DOM::RustFFI::SequentialFocusDirection::Backward : DOM::RustFFI::SequentialFocusDirection::Forward);
    }

    // https://html.spec.whatwg.org/multipage/interaction.html#close-requests
    // FIXME: Close requests should queue a global task on the user interaction task source, given `document`'s relevant global object.
    if (key == UIEvents::KeyCode::Key_Escape) {
        // NB: Exit autoscroll if active before handling other close requests.
        if (m_middle_button_scroll_handler) {
            stop_middle_button_scroll();
            return EventResult::Handled;
        }

        // AD-HOC: The spec treats any Escape keydown that the page doesn't cancel as a close request. But while a
        //         writing suggestion shows, Escape only dismisses it, as it does in native text fields — so dismissing
        //         a suggestion in a modal dialog doesn't also close the dialog.
        if (auto* controller = document->writing_suggestion_controller_if_exists(); controller && controller->showing().has_value()) {
            controller->dismiss();
            return EventResult::Handled;
        }

        // 7. Let closedSomething be the result of processing close watchers on document's relevant global object.
        auto closed_something = DOM::RustFFI::rust_html_process_close_watchers(document->window().ptr());

        // 8. If closedSomething is true, then return.
        if (closed_something)
            return EventResult::Handled;

        // 9. Alternative processing: Otherwise, there was nothing watching for a close request. The user agent may
        //    instead interpret this interaction as some other action, instead of interpreting it as a close request.
        // https://wicg.github.io/scroll-to-text-fragment/#indicating-the-text-match
        // The UA should provide to the user some method of dismissing the match, such that the
        // matched text no longer appears visually indicated.
        if (!document->text_fragment_ranges().is_empty()) {
            document->dismiss_text_fragment_indication();
            document->set_needs_repaint(Badge<EventHandler> {});
            return EventResult::Handled;
        }
    }

    // https://w3c.github.io/clipboard-apis/#clipboard-actions
    // AD-HOC: These editing action shortcut keys are not specified anywhere, but the combinations are universal.
    if ((modifiers & UIEvents::Mod_PlatformCtrl) != 0 && (modifiers & (UIEvents::Mod_Shift | UIEvents::Mod_Alt)) == 0) {
        if (key == UIEvents::KeyCode::Key_A) {
            m_navigable->select_all();
            return EventResult::Handled;
        }
        if (key == UIEvents::KeyCode::Key_C)
            return perform_copy_action();
        if (key == UIEvents::KeyCode::Key_X)
            return perform_cut_action();
        if (key == UIEvents::KeyCode::Key_V)
            return perform_paste_action(Clipboard::PasteMode::AllMimeTypes);
        if (key == UIEvents::KeyCode::Key_Z)
            return Editing::perform_history_action(*document, Editing::HistoryAction::Undo);
#if !defined(AK_OS_MACOS)
        // INTEROP: Chromium redoes on Ctrl+Y on Windows and Linux; on macOS Cmd+Y is not a redo shortcut.
        if (key == UIEvents::KeyCode::Key_Y)
            return Editing::perform_history_action(*document, Editing::HistoryAction::Redo);
#endif
    }
    if ((modifiers & UIEvents::Mod_PlatformCtrl) != 0 && (modifiers & UIEvents::Mod_Shift) != 0 && key == UIEvents::KeyCode::Key_V) {
#if defined(AK_OS_MACOS)
        // INTEROP: On macOS the system-wide Paste and Match Style shortcut also holds Option. Gecko accepts it with and
        //          without Option, and Blink accepts it with Option.
        return perform_paste_action(Clipboard::PasteMode::PlainTextOnly);
#else
        if ((modifiers & UIEvents::Mod_Alt) == 0)
            return perform_paste_action(Clipboard::PasteMode::PlainTextOnly);
#endif
    }
    if ((modifiers & UIEvents::Mod_PlatformCtrl) != 0 && (modifiers & UIEvents::Mod_Shift) != 0 && (modifiers & UIEvents::Mod_Alt) == 0
        && key == UIEvents::KeyCode::Key_Z) {
        return Editing::perform_history_action(*document, Editing::HistoryAction::Redo);
    }

    if (auto* target = document->active_input_events_target()) {
        if (auto delete_result = handle_delete_key(*target); delete_result.has_value())
            return delete_result.value();

#if defined(AK_OS_MACOS)
        if ((modifiers & UIEvents::Mod_Super) != 0) {
            if (key == UIEvents::KeyCode::Key_Left) {
                key = UIEvents::KeyCode::Key_Home;
                modifiers &= ~UIEvents::Mod_Super;
            }
            if (key == UIEvents::KeyCode::Key_Right) {
                key = UIEvents::KeyCode::Key_End;
                modifiers &= ~UIEvents::Mod_Super;
            }
            if (key == UIEvents::KeyCode::Key_Up || key == UIEvents::KeyCode::Key_Down) {
                // On macOS, Command+Up/Down is the editing-host equivalent of document Home/End. Preserve Shift so
                // the same command extends the selection instead of collapsing it.
                auto collapse = modifiers & UIEvents::Mod_Shift ? InputEventsTarget::CollapseSelection::No : InputEventsTarget::CollapseSelection::Yes;
                if (key == UIEvents::KeyCode::Key_Up)
                    target->move_cursor_to_start_of_document(collapse);
                else
                    target->move_cursor_to_end_of_document(collapse);
                return EventResult::Handled;
            }
        }
#endif

        if (key == UIEvents::KeyCode::Key_Left || key == UIEvents::KeyCode::Key_Right) {
            auto collapse = modifiers & UIEvents::Mod_Shift ? InputEventsTarget::CollapseSelection::No : InputEventsTarget::CollapseSelection::Yes;
            if ((modifiers & UIEvents::Mod_PlatformWordJump) == 0) {
                if (key == UIEvents::KeyCode::Key_Left) {
                    target->decrement_cursor_position_offset(collapse);
                } else {
                    target->increment_cursor_position_offset(collapse);
                }
            } else {
                if (key == UIEvents::KeyCode::Key_Left) {
                    target->decrement_cursor_position_to_previous_word(collapse);
                } else {
                    target->increment_cursor_position_to_next_word(collapse);
                }
            }
            return EventResult::Handled;
        }

        // AD-HOC: Like in other engines, the up and down arrow keys step the value of a number input.
        if ((key == UIEvents::KeyCode::Key_Up || key == UIEvents::KeyCode::Key_Down) && (modifiers & ~UIEvents::Mod_Keypad) == UIEvents::Mod_None) {
            if (auto* input_element = as_if<HTML::HTMLInputElement>(document->focused_area().ptr()); input_element && input_element->type_state() == HTML::HTMLInputElement::TypeAttributeState::Number) {
                auto direction = key == UIEvents::KeyCode::Key_Up ? HTML::HTMLInputElement::StepDirection::Up : HTML::HTMLInputElement::StepDirection::Down;
                input_element->step_for_user_interaction(direction, HTML::HTMLInputElement::CommitChange::Yes);
                return EventResult::Handled;
            }
        }

        if (key == UIEvents::KeyCode::Key_Up || key == UIEvents::KeyCode::Key_Down) {
            auto collapse = modifiers & UIEvents::Mod_Shift ? InputEventsTarget::CollapseSelection::No : InputEventsTarget::CollapseSelection::Yes;
            if (key == UIEvents::KeyCode::Key_Up) {
                target->decrement_cursor_position_to_previous_line(collapse);
            } else {
                target->increment_cursor_position_to_next_line(collapse);
            }
            return EventResult::Handled;
        }

        if (key == UIEvents::KeyCode::Key_PageUp || key == UIEvents::KeyCode::Key_PageDown) {
            // Shift+Page Up/Down extends the selection by a page. A plain Page Up/Down moves the cursor by a page too in
            // multi-line text, except on macOS, where it only scrolls, as it does in the platform's own text views. In a
            // single-line input, it scrolls the page as if the input weren't focused.
            Optional<InputEventsTarget::CollapseSelection> collapse;
            if (modifiers & UIEvents::Mod_Shift)
                collapse = InputEventsTarget::CollapseSelection::No;
#if !defined(AK_OS_MACOS)
            else if ((modifiers & ~UIEvents::Mod_Keypad) == UIEvents::Mod_None && !is<HTML::HTMLInputElement>(document->focused_area().ptr()))
                collapse = InputEventsTarget::CollapseSelection::Yes;
#endif
            if (collapse.has_value()) {
                if (key == UIEvents::KeyCode::Key_PageUp)
                    target->move_cursor_to_previous_page(*collapse);
                else
                    target->move_cursor_to_next_page(*collapse);
                return EventResult::Handled;
            }
        }

        if (key == UIEvents::KeyCode::Key_Home) {
            auto collapse = modifiers & UIEvents::Mod_Shift ? InputEventsTarget::CollapseSelection::No : InputEventsTarget::CollapseSelection::Yes;
            auto const modifiers_without_shift_or_keypad = modifiers & ~(UIEvents::Mod_Shift | UIEvents::Mod_Keypad);
            if (modifiers_without_shift_or_keypad == UIEvents::Mod_None) {
                if (auto* textarea_element = as_if<HTML::HTMLTextAreaElement>(document->focused_area().ptr())) {
                    textarea_element->move_cursor_to_start_of_current_line(collapse);
                    return EventResult::Handled;
                }
            }
            if (modifiers_without_shift_or_keypad == UIEvents::Mod_Ctrl) {
                target->move_cursor_to_start_of_document(collapse);
                return EventResult::Handled;
            }
            target->move_cursor_to_start(collapse);
            return EventResult::Handled;
        }

        if (key == UIEvents::KeyCode::Key_End) {
            auto collapse = modifiers & UIEvents::Mod_Shift ? InputEventsTarget::CollapseSelection::No : InputEventsTarget::CollapseSelection::Yes;
            auto const modifiers_without_shift_or_keypad = modifiers & ~(UIEvents::Mod_Shift | UIEvents::Mod_Keypad);
            if (modifiers_without_shift_or_keypad == UIEvents::Mod_None) {
                if (auto* textarea_element = as_if<HTML::HTMLTextAreaElement>(document->focused_area().ptr())) {
                    textarea_element->move_cursor_to_end_of_current_line(collapse);
                    return EventResult::Handled;
                }
            }
            if (modifiers_without_shift_or_keypad == UIEvents::Mod_Ctrl) {
                target->move_cursor_to_end_of_document(collapse);
                return EventResult::Handled;
            }
            target->move_cursor_to_end(collapse);
            return EventResult::Handled;
        }

        // Ignore Mod_Keypad when determining behavior - it only indicates key location (numpad vs standard).
        auto const significant_modifiers = modifiers & ~UIEvents::Mod_Keypad;
        if (key == UIEvents::KeyCode::Key_Return && (significant_modifiers == UIEvents::Mod_None || significant_modifiers == UIEvents::Mod_Shift)) {
            auto input_type = significant_modifiers == UIEvents::Mod_Shift ? UIEvents::InputTypes::insertLineBreak : UIEvents::InputTypes::insertParagraph;

            // Form controls always use insertLineBreak rather than insertParagraph.
            if (is<HTML::FormAssociatedTextControlElement>(target)) {
                input_type = UIEvents::InputTypes::insertLineBreak;
            }
            // If the editing host is contenteditable="plaintext-only", we force a line break.
            // NB: We check the selection's editing host rather than focused_area because with nested
            //     contenteditable elements, the focused element may differ from where the selection is.
            else if (auto selection = document->get_selection(); selection && selection->range()) {
                if (auto editing_host = selection->range()->start_container()->editing_host(); editing_host
                    && as<HTML::HTMLElement>(*editing_host).content_editable_state() == HTML::ContentEditableState::PlaintextOnly) {
                    input_type = UIEvents::InputTypes::insertLineBreak;
                }
            }

            FIRE(input_event(UIEvents::EventNames::beforeinput, input_type, m_navigable, code_point));
            FIRE(fire_text_input_event(m_navigable, "\n"_utf16));
            if (target->handle_return_key(input_type) != EventResult::Handled)
                target->handle_insert(input_type, Utf16String::from_code_point(code_point));
            Editing::replace_word_after_typing(*document, *target, '\n');

            return EventResult::Handled;
        }

        // FIXME: Text editing shortcut keys (copy/paste etc.) should be handled here.
        if (!should_ignore_keydown_event(code_point, modifiers, should_insert_text)) {
            FIRE(input_event(UIEvents::EventNames::beforeinput, UIEvents::InputTypes::insertText, m_navigable, code_point));
            FIRE(fire_text_input_event(m_navigable, Utf16String::from_code_point(code_point)));
            target->handle_insert(UIEvents::InputTypes::insertText, Utf16String::from_code_point(code_point));
            Editing::replace_word_after_typing(*document, *target, code_point);
            return EventResult::Handled;
        }
    } else if (auto selection = document->get_selection(); selection && !selection->is_collapsed()) {
        if (modifiers & UIEvents::Mod_Shift) {
            if (key == UIEvents::KeyCode::Key_Right) {
                if (modifiers & UIEvents::Mod_PlatformWordJump)
                    selection->move_offset_to_next_word(false);
                else
                    selection->move_offset_to_next_character(false);
                return EventResult::Handled;
            }
            if (key == UIEvents::KeyCode::Key_Left) {
                if (modifiers & UIEvents::Mod_PlatformWordJump)
                    selection->move_offset_to_previous_word(false);
                else
                    selection->move_offset_to_previous_character(false);
                return EventResult::Handled;
            }
        }
    }

    auto page_scroll_distance = page_scroll_distance_for_key_input();

    // The held key keeps the gesture of each box it scrolls in progress until it is released.
    auto hold_scroll_gesture_until_key_release = [&](Compositing::SnapSelectionStrategy::Type intent) {
        m_held_scroll_key = key;
        if (!m_scroll_key_gesture_hold)
            m_scroll_key_gesture_hold = make<HTML::UserScrollGestureHold>(*m_navigable, HTML::UserScrollGestureHold::TakesOverMomentum::Yes);
        m_navigable->note_user_scroll_input_intent(intent);
        return m_navigable->hold_boxes_user_input_scrolls_with(*m_scroll_key_gesture_hold);
    };
    // https://drafts.csswg.org/css-overscroll-1/#overscroll-behavior-properties
    // This property must be applied to all scrolling methods supported by the user agent.
    auto box_ending_scroll_chain_from = [](Layout::Node const& node, CSSPixelPoint delta) {
        return Painting::box_ending_scroll_chain(node, delta.x().to_double(), delta.y().to_double());
    };
    auto scroll_container_of_scroll_target_by = [&](CSSPixelPoint delta, Painting::ScrollKind scroll_kind) -> bool {
        auto scroll_target = scroll_target_for_key_input();
        if (!scroll_target)
            return false;
        Layout::ForcedReadScope read { *document };
        document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleKeyDown);
        auto* scroll_target_layout_node = scroll_target->layout_node(read);
        return scroll_target_layout_node && scroll_containing_block_chain_smoothly(*m_navigable, *scroll_target_layout_node, delta, scroll_kind, Compositing::ScrollAnimationKind::SmoothScroll, box_ending_scroll_chain_from(*scroll_target_layout_node, delta));
    };
    auto layout_node_keys_scroll_from = [&](Layout::BegunRead const& read) -> Layout::Node* {
        document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleKeyDown);
        Layout::Node* target = nullptr;
        if (auto scroll_target = scroll_target_for_key_input())
            target = scroll_target->layout_node(read);
        if (!target)
            target = document->layout_node(read);
        return target;
    };
    auto scrolling_box_for_key_input = [&](Layout::BegunRead const& read, CSSPixelPoint delta) -> Layout::Node* {
        auto* target = layout_node_keys_scroll_from(read);
        if (!target)
            return nullptr;
        return scrolling_box_for_continued_scroll_step(*m_navigable, *target, delta, Compositing::ScrollAnimationKind::SmoothScroll, box_ending_scroll_chain_from(*target, delta));
    };
    // The viewport is the last scroller a key scrolls. It is not offered a scroll that a box inside it keeps to itself.
    auto viewport_is_in_scroll_chain_for_key_input = [&](CSSPixelPoint delta) {
        Layout::ForcedReadScope read { *document };
        auto* target = layout_node_keys_scroll_from(read);
        if (!target)
            return true;
        auto const* box_ending_scroll_chain = box_ending_scroll_chain_from(*target, delta);
        return !box_ending_scroll_chain || box_ending_scroll_chain->is_viewport();
    };
    auto perform_scroll_step_for_key_input = [&](CSSPixelPoint delta, Compositing::SnapSelectionStrategy::Type strategy_type) {
        Layout::ForcedReadScope read { *document };
        auto* scrolling_box = scrolling_box_for_key_input(read, delta);
        if (!scrolling_box)
            return false;
        return m_navigable->perform_a_scroll_step_for_key_input(*scrolling_box, delta, strategy_type);
    };
    auto perform_snapped_scroll_to_extent_for_key_input = [&](CSSPixelPoint delta) {
        Layout::ForcedReadScope read { *document };
        auto* scrolling_box = scrolling_box_for_key_input(read, delta);
        if (!scrolling_box)
            return false;
        return m_navigable->perform_a_snapped_relative_user_scroll(*scrolling_box, delta, Compositing::SnapSelectionStrategy::Type::EndPosition, Painting::ScrollKind::Absolute);
    };
    auto scroll_by_for_key_input = [&](CSSPixels delta_x, CSSPixels delta_y, Compositing::SnapSelectionStrategy::Type intent) {
        auto key_holds_boxes_it_scrolls = hold_scroll_gesture_until_key_release(intent);
        if (perform_scroll_step_for_key_input({ delta_x, delta_y }, intent))
            return;
        if (!viewport_is_in_scroll_chain_for_key_input({ delta_x, delta_y }))
            return;
        m_navigable->scroll_viewport_by_delta({ delta_x, delta_y }, Bindings::ScrollBehavior::Smooth, Painting::ScrollKind::Relative);
    };
    auto scroll_to_the_beginning_for_key_input = [&] {
        auto key_holds_boxes_it_scrolls = hold_scroll_gesture_until_key_release(Compositing::SnapSelectionStrategy::Type::EndPosition);
        // https://drafts.csswg.org/css-scroll-snap-1/#scroll-types
        // Scrolling to the beginning or end is an absolute scroll.
        if (perform_snapped_scroll_to_extent_for_key_input({ 0, -CSSPixels::max() }))
            return;
        if (scroll_container_of_scroll_target_by({ 0, -CSSPixels::max() }, Painting::ScrollKind::Absolute))
            return;
        if (!viewport_is_in_scroll_chain_for_key_input({ 0, -CSSPixels::max() }))
            return;
        m_navigable->scroll_viewport_by_delta({ 0, -CSSPixels::max() }, Bindings::ScrollBehavior::Smooth, Painting::ScrollKind::Absolute);
    };
    auto scroll_to_the_end_for_key_input = [&] {
        auto key_holds_boxes_it_scrolls = hold_scroll_gesture_until_key_release(Compositing::SnapSelectionStrategy::Type::EndPosition);
        if (perform_snapped_scroll_to_extent_for_key_input({ 0, CSSPixels::max() }))
            return;
        if (scroll_container_of_scroll_target_by({ 0, CSSPixels::max() }, Painting::ScrollKind::Absolute))
            return;
        if (!viewport_is_in_scroll_chain_for_key_input({ 0, CSSPixels::max() }))
            return;
        m_navigable->scroll_viewport_by_delta({ 0, CSSPixels::max() }, Bindings::ScrollBehavior::Smooth, Painting::ScrollKind::Absolute);
    };
    auto const modifiers_without_keypad = modifiers & ~UIEvents::Mod_Keypad;
    switch (key) {
    case UIEvents::KeyCode::Key_Up:
    case UIEvents::KeyCode::Key_Down:
        if (modifiers_without_keypad && modifiers_without_keypad != UIEvents::KeyModifier::Mod_PlatformCtrl)
            break;
        if (modifiers_without_keypad) {
            if (key == UIEvents::KeyCode::Key_Up) {
                scroll_to_the_beginning_for_key_input();
            } else {
                scroll_to_the_end_for_key_input();
            }
        } else {
            scroll_by_for_key_input(0, key == UIEvents::KeyCode::Key_Up ? -arrow_key_scroll_distance : arrow_key_scroll_distance, Compositing::SnapSelectionStrategy::Type::Direction);
        }
        return EventResult::Handled;
    case UIEvents::KeyCode::Key_Left:
    case UIEvents::KeyCode::Key_Right:
        if (modifiers_without_keypad)
            break;
        scroll_by_for_key_input(key == UIEvents::KeyCode::Key_Left ? -arrow_key_scroll_distance : arrow_key_scroll_distance, 0, Compositing::SnapSelectionStrategy::Type::Direction);
        return EventResult::Handled;
    case UIEvents::KeyCode::Key_PageUp:
    case UIEvents::KeyCode::Key_PageDown:
        if (modifiers_without_keypad != UIEvents::KeyModifier::Mod_None)
            break;
        scroll_by_for_key_input(0, key == UIEvents::KeyCode::Key_PageUp ? -page_scroll_distance : page_scroll_distance, Compositing::SnapSelectionStrategy::Type::EndPositionAndDirection);
        return EventResult::Handled;
    case UIEvents::KeyCode::Key_Space: {
        if ((modifiers_without_keypad & ~UIEvents::KeyModifier::Mod_Shift) != UIEvents::KeyModifier::Mod_None)
            break;
        // NB: Keyboard activation is handled after dispatching the key events.
        if (focused_area_activates_on_space(document->focused_area().ptr()))
            break;
        bool scroll_backward = (modifiers_without_keypad & UIEvents::KeyModifier::Mod_Shift) != UIEvents::KeyModifier::Mod_None;
        scroll_by_for_key_input(0, scroll_backward ? -page_scroll_distance : page_scroll_distance, Compositing::SnapSelectionStrategy::Type::EndPositionAndDirection);
        return EventResult::Handled;
    }
    case UIEvents::KeyCode::Key_Home:
        scroll_to_the_beginning_for_key_input();
        return EventResult::Handled;
    case UIEvents::KeyCode::Key_End:
        scroll_to_the_end_for_key_input();
        return EventResult::Handled;
    default:
        break;
    }

    return EventResult::Accepted;
}

EventResult EventHandler::handle_keyup(UIEvents::KeyCode key, u32 modifiers, u32 code_point, bool repeat, UIEvents::KeyCode physical_key)
{
    TemporaryChange handling_user_key_press { s_is_handling_user_key_press_or_paste, true };
    // Keyup events as a result of auto-repeat are not fired.
    // See: https://w3c.github.io/uievents/#events-keyboard-event-order
    if (repeat)
        return EventResult::Dropped;

    if (m_held_scroll_key == key)
        release_held_scroll_key();

    return fire_keyboard_event(UIEvents::EventNames::keyup, m_navigable, key, modifiers, code_point, false, {}, physical_key);
}

EventResult EventHandler::handle_drag_and_drop_event(DragEvent::Type type, CSSPixelPoint visual_viewport_position, CSSPixelPoint screen_position, u32 button, u32 buttons, u32 modifiers, Vector<HTML::SelectedFile> files)
{
    if (!m_navigable->active_document())
        return EventResult::Dropped;
    if (!m_navigable->active_document()->is_fully_active())
        return EventResult::Dropped;

    auto& document = *m_navigable->active_document();
    auto viewport_position = document.visual_viewport()->map_to_layout_viewport(visual_viewport_position);

    Layout::ForcedReadScope read { document };
    document.update_layout(DOM::UpdateLayoutReason::EventHandlerHandleDragAndDrop);

    if (!has_committed_root_box())
        return EventResult::Dropped;

    Optional<Target> target;
    GC::Ptr<DOM::Node> node;
    if (auto result = target_for_mouse_position(visual_viewport_position); result.has_value()) {
        target = move(*result);
        node = target->dom_node();
    } else {
        return EventResult::Dropped;
    }

    if (!node)
        return EventResult::Dropped;

    auto* target_layout_node = target->layout_node(read);
    if (!target_layout_node)
        return EventResult::Dropped;

    // NB: A drag starts from the press in this document, even when the pointer has since moved over a nested navigable.
    //     A drag that enters from outside the page has no press here, and starts where it enters.
    auto drag_starts_from_press_here = type == DragEvent::Type::DragStart && m_mousedown_target;
    if (!m_drag_and_drop_operation && !drag_starts_from_press_here) {
        auto dispath_result = dispatch_event_to_nested_navigable(*this, *target_layout_node, node, visual_viewport_position, nullptr, [&](EventHandler& event_handler, CSSPixelPoint position) {
            return event_handler.handle_drag_and_drop_event(type, position, screen_position, button, buttons, modifiers, move(files));
        });
        if (dispath_result.has_value())
            return *dispath_result;
    }

    auto page_offset = compute_mouse_event_page_offset(viewport_position);
    auto offset = Painting::mouse_event_offset(*target_layout_node, viewport_position);
    DragAndDropInput input {
        .screen_x = screen_position.x().to_double(),
        .screen_y = screen_position.y().to_double(),
        .page_x = page_offset.x().to_double(),
        .page_y = page_offset.y().to_double(),
        .client_x = viewport_position.x().to_double(),
        .client_y = viewport_position.y().to_double(),
        .offset_x = offset.x().to_double(),
        .offset_y = offset.y().to_double(),
        .button = button,
        .buttons = buttons,
        .modifiers = modifiers,
    };

    auto was_dragging = should_ignore_device_input_event();
    ScopeGuard update_keyboard_routing = [&] {
        if (was_dragging != should_ignore_device_input_event())
            document.page().invalidate_compositor_keyboard_scroll_state_for_document(document);
    };
    // NB: Input that arrives while an iteration of the operation is running is skipped, or deferred until after it, and
    //     changes nothing here.
    auto result_of_iteration = [&](DragAndDropResult result) {
        switch (result) {
        case DragAndDropResult::Handled:
        case DragAndDropResult::Skipped:
            return EventResult::Handled;
        case DragAndDropResult::Cancelled:
            m_drag_and_drop_operation = nullptr;
            return EventResult::Cancelled;
        case DragAndDropResult::Ended:
            // NB: An end that arrived while the iteration was running ended the operation after it, which finishes here
            //     as that end would have finished.
            m_drag_and_drop_operation = nullptr;
            m_navigable->page().cursor().request(Gfx::StandardCursor::Arrow);
            clear_mousedown_tracking();
            stop_updating_selection();
            return EventResult::Cancelled;
        }
        VERIFY_NOT_REACHED();
    };
    auto operation = m_drag_and_drop_operation;
    if (type == DragEvent::Type::DragStart) {
        // NB: A drag that starts while another one goes on would replace it.
        if (operation)
            return EventResult::Dropped;
        auto drag_origin = m_mousedown_visual_viewport_position.has_value() ? document.visual_viewport()->map_to_layout_viewport(*m_mousedown_visual_viewport_position) : viewport_position;
        // NB: The contents of the files pass to the drag data store, and the names are lent for the call.
        Vector<DraggedFile> dragged_files;
        for (auto& file : files) {
            auto contents = file.take_contents();
            if (contents.is_error()) {
                warnln("Unable to read dragged file {}: {}", file.name(), contents.error());
                continue;
            }
            auto* owner = new ByteBuffer(contents.release_value());
            dragged_files.append({ owner, owner->data(), owner->size(), file.name().raw_identity() });
        }
        GC::Ptr<GC::ForeignCell> started_operation = web_html_start_drag_and_drop(document, m_mousedown_target.ptr().ptr(), drag_origin.x().to_double(), drag_origin.y().to_double(), dragged_files.data(), dragged_files.size());
        if (!started_operation)
            return EventResult::Cancelled;
        // NB: The operation is the event handler's while the dragstart event is dispatched, so that the input that
        //     arrives meanwhile goes to it.
        m_drag_and_drop_operation = started_operation;
        return result_of_iteration(web_html_fire_drag_start(*started_operation, document, input));
    }
    if (!operation)
        return EventResult::Cancelled;
    if (type == DragEvent::Type::DragMove)
        return result_of_iteration(web_html_continue_drag_and_drop(*operation, document, *node, input));
    auto result = web_html_end_drag_and_drop(*operation, document, type == DragEvent::Type::Drop, input);
    if (result == DragAndDropResult::Skipped)
        return EventResult::Handled;
    m_drag_and_drop_operation = nullptr;
    return result == DragAndDropResult::Handled ? EventResult::Handled : EventResult::Cancelled;
}

EventResult EventHandler::cancel_drag_and_drop_event(CSSPixelPoint visual_viewport_position, CSSPixelPoint screen_position, u32 button, u32 buttons, u32 modifiers)
{
    auto document = m_navigable->active_document();
    if (!document)
        return EventResult::Dropped;
    if (!document->is_fully_active())
        return EventResult::Dropped;

    auto viewport_position = document->visual_viewport()->map_to_layout_viewport(visual_viewport_position);
    auto page_offset = compute_mouse_event_page_offset(viewport_position);
    auto was_dragging = should_ignore_device_input_event();
    auto result = EventResult::Cancelled;
    if (auto operation = m_drag_and_drop_operation) {
        DragAndDropInput input {
            .screen_x = screen_position.x().to_double(),
            .screen_y = screen_position.y().to_double(),
            .page_x = page_offset.x().to_double(),
            .page_y = page_offset.y().to_double(),
            .client_x = viewport_position.x().to_double(),
            .client_y = viewport_position.y().to_double(),
            .offset_x = 0,
            .offset_y = 0,
            .button = button,
            .buttons = buttons,
            .modifiers = modifiers,
        };
        auto drag_and_drop_result = web_html_end_drag_and_drop(*operation, *document, false, input);
        // NB: A cancelation that arrives while an iteration of the operation is running ends it after that iteration,
        //     and changes nothing here.
        if (drag_and_drop_result == DragAndDropResult::Skipped)
            return EventResult::Handled;
        if (drag_and_drop_result == DragAndDropResult::Handled)
            result = EventResult::Handled;
        m_drag_and_drop_operation = nullptr;
    }
    if (was_dragging != should_ignore_device_input_event())
        document->page().invalidate_compositor_keyboard_scroll_state_for_document(*document);
    m_navigable->page().cursor().request(Gfx::StandardCursor::Arrow);
    clear_mousedown_tracking();
    stop_updating_selection();
    return result;
}

bool EventHandler::should_ignore_device_input_event() const
{
    // From the moment that the user agent is to initiate the drag-and-drop operation, until the end of the drag-and-drop
    // operation, device input events (e.g. mouse and keyboard events) must be suppressed.
    return m_drag_and_drop_operation != nullptr;
}

EventResult EventHandler::handle_pinch_event(CSSPixelPoint point, PinchEvent const& event, Optional<RemoteInputEventTarget>* remote_target)
{
    auto document = m_navigable->active_document();
    if (!document)
        return EventResult::Dropped;
    if (!document->is_fully_active())
        return EventResult::Dropped;

    // Pinch activity keeps the scroll gesture in progress even when it no longer moves the visual viewport. Only the
    // top-level traversable has a visual viewport that a pinch zooms.
    AsyncScrollNodeStableID visual_viewport_stable_node_id { .node_id = document->unique_id(), .kind = AsyncScrollNodeKind::VisualViewport };
    if (m_navigable->is_top_level_traversable())
        m_navigable->extend_user_scroll_gesture_of(visual_viewport_stable_node_id);

    auto scale = 1.0 + event.scale_delta;
    if (scale == 1.0)
        return EventResult::Handled;

    if (!event.wheel_event_was_dispatched) {
        auto wheel_delta_y = -100.0 * AK::log(scale);
        if (dispatch_synthetic_pinch_wheel_event(point, point, event.modifiers, wheel_delta_y, !event.async_zoom_performed_default_action, remote_target) == EventResult::Cancelled)
            return EventResult::Cancelled;
        // A frame another process hosts is under the pinch, and dispatches the event there.
        if (remote_target && remote_target->has_value())
            return EventResult::Handled;
    }

    // The compositor process zoomed without waiting to see whether the page cancels the event, and reported the zoom in
    // the scroll updates it sent ahead of the event.
    if (event.async_zoom_performed_default_action)
        return EventResult::Handled;

    // The pinch zooms the visual viewport of the top-level traversable. A frame hosted apart from it leaves the zoom to
    // the page displaying the tab, which the UI asks once the event is left uncanceled. The page leaves it to the
    // compositor likewise, whose scale may be newer than ours, and zooms only where the compositor could not.
    if (!m_navigable->is_top_level_traversable() || !event.wheel_event_was_dispatched)
        return EventResult::Accepted;

    document = m_navigable->active_document();
    if (!document || !document->is_fully_active())
        return EventResult::Dropped;

    if (m_navigable->zoom_visual_viewport(point, event.scale_delta))
        m_navigable->note_user_scroll_gesture_of(visual_viewport_stable_node_id, {}, HTML::LocalNavigable::UserScrollMovedBox::Yes);
    return EventResult::Handled;
}

// https://w3c.github.io/clipboard-apis/#clipboard-event-target
static GC::Ptr<DOM::EventTarget> clipboard_event_target(DOM::Document& document)
{
    // If the context is editable, the clipboard event target is the element that contains the start of the selection
    // in document order; otherwise it is the focused node, falling back to the body or document element.
    if (auto selection = document.get_selection()) {
        if (auto range = selection->range(); range && range->start_container()->is_editable_or_editing_host())
            return range->start_container();
    }
    if (auto focused_area = document.focused_area())
        return focused_area;
    if (auto* body = document.body())
        return body;
    return document.document_element();
}

// https://w3c.github.io/clipboard-apis/#fire-a-clipboard-event
static bool fire_clipboard_event(DOM::Document& document, Utf16FlyString const& event_name, HTML::DragDataStore const& store)
{
    auto target = clipboard_event_target(document);
    if (!target)
        return true;

    DOM::EventInit event_init {};
    event_init.bubbles = true;
    event_init.cancelable = true;
    event_init.composed = true;

    auto event = Clipboard::create_clipboard_event(HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(document)), event_name, event_init, store);
    return target->dispatch_event(event);
}

// https://w3c.github.io/clipboard-apis/#write-content-to-the-clipboard
static void write_data_transfer_to_clipboard(DOM::Document& document, HTML::DragDataStore const& data_store)
{
    Vector<Clipboard::SystemClipboardRepresentation> representations;
    for (size_t index = 0; index < data_store.size(); ++index) {
        auto item = data_store.item_at(index);
        if (item.is_file)
            continue;
        if (item.type_string != u"text/plain"sv && item.type_string != u"text/html"sv)
            continue;
        auto mime_type = item.type_string == u"text/plain"sv ? "text/plain"_string : "text/html"_string;
        representations.empend(move(mime_type), item.data.to_byte_string());
    }
    if (!representations.is_empty())
        document.page().client().page_did_insert_clipboard_item({ move(representations) }, "unspecified"sv, document.id());
}

EventResult EventHandler::perform_copy_action()
{
    auto document = m_navigable->active_document();
    if (!document || !document->is_fully_active())
        return EventResult::Dropped;
    perform_copy_action(ClipboardActionTrigger::User);
    return EventResult::Handled;
}

// Whether script may write to the clipboard, which it may do while its window has transient activation.
static bool script_may_access_clipboard(DOM::Document& document)
{
    auto window = document.window();
    return window && window->has_transient_activation();
}

static bool has_selected_password_input(DOM::Document& document)
{
    auto focused_area = document.focused_area();
    auto const* input = focused_area ? as_if<HTML::HTMLInputElement>(*focused_area) : nullptr;
    return input && input->type_state() == HTML::HTMLInputElement::TypeAttributeState::Password
        && input->selection_start() != input->selection_end();
}

// https://w3c.github.io/clipboard-apis/#the-copy-action
bool EventHandler::perform_copy_action(ClipboardActionTrigger trigger)
{
    auto document = m_navigable->active_document();
    if (!document || !document->is_fully_active())
        return false;

    // 1. If the script-triggered flag is set, then
    //    1. If the script-may-access-clipboard flag is unset, then
    //       1. Return false from the copy action, terminate this algorithm
    // INTEROP: Browsers fire the copy event before they check whether script may access the clipboard, so that web
    //          apps can implement their own editor. They do not change the clipboard in that case.
    auto may_access_clipboard = trigger == ClipboardActionTrigger::User || script_may_access_clipboard(*document);

    // INTEROP: With clipboard access, a script clipboard command on a selected password input is a successful no-op.
    if (trigger == ClipboardActionTrigger::Script && may_access_clipboard && has_selected_password_input(*document))
        return true;

    auto data_store = HTML::DragDataStore::create();
    data_store->set_mode(HTML::DragDataStore::Mode::ReadWrite);

    // 2. Fire a clipboard event named copy.
    bool event_was_not_canceled = fire_clipboard_event(*document, HTML::EventNames::copy, *data_store);
    data_store->set_mode(HTML::DragDataStore::Mode::Protected);

    // NB: The event listeners can make the document inactive, for example by removing its iframe.
    if (!may_access_clipboard || !document->is_fully_active())
        return false;

    // 3. If the event was not canceled, then:
    if (event_was_not_canceled) {
        // 1. Copy the selected contents, if any, to the clipboard. Implementations should create alternate text/html
        //    and text/plain clipboard formats when content in a web page is selected.
        auto text = m_navigable->selected_text();
        auto html = m_navigable->selected_html_for_clipboard();

        // INTEROP: Browsers return false from a script-triggered copy if nothing is selected.
        if (trigger == ClipboardActionTrigger::Script && text.is_empty() && html.is_empty())
            return false;

        Vector<Clipboard::SystemClipboardRepresentation> representations;
        if (!html.is_empty())
            representations.empend("text/html"_string, html.to_byte_string());
        if (!text.is_empty())
            representations.empend("text/plain"_string, text.to_byte_string());
        if (!representations.is_empty())
            document->page().client().page_did_insert_clipboard_item({ move(representations) }, "unspecified"sv, document->id());

        // FIXME: 2. Fire a clipboard event named clipboardchange.
    }
    // 4. Else, if the event was canceled, then:
    else {
        // 1. Call the write content to the clipboard algorithm, passing on the DataTransferItemList list items, a
        //    clear-was-called flag and a types-to-clear list.
        write_data_transfer_to_clipboard(*document, data_store);
    }

    // 5. Return true from the copy action.
    return true;
}

EventResult EventHandler::perform_cut_action()
{
    auto document = m_navigable->active_document();
    if (!document || !document->is_fully_active())
        return EventResult::Dropped;
    perform_cut_action(ClipboardActionTrigger::User);
    return EventResult::Handled;
}

// https://w3c.github.io/clipboard-apis/#the-cut-action
bool EventHandler::perform_cut_action(ClipboardActionTrigger trigger)
{
    auto document = m_navigable->active_document();
    if (!document || !document->is_fully_active())
        return false;

    // 1. If the script-triggered flag is set, then
    //    1. If the script-may-access-clipboard flag is unset, then
    //       1. Return false from the cut action, terminate this algorithm
    // INTEROP: Browsers fire the cut event before they check whether script may access the clipboard, so that web
    //          apps can implement their own editor. They do not change the clipboard or the document in that case.
    auto may_access_clipboard = trigger == ClipboardActionTrigger::User || script_may_access_clipboard(*document);

    // INTEROP: With clipboard access, a script clipboard command on a selected password input is a successful no-op.
    if (trigger == ClipboardActionTrigger::Script && may_access_clipboard && has_selected_password_input(*document))
        return true;

    auto data_store = HTML::DragDataStore::create();
    data_store->set_mode(HTML::DragDataStore::Mode::ReadWrite);

    // 2. Fire a clipboard event named cut.
    bool event_was_not_canceled = fire_clipboard_event(*document, HTML::EventNames::cut, *data_store);
    data_store->set_mode(HTML::DragDataStore::Mode::Protected);

    // NB: The event listeners can make the document inactive, for example by removing its iframe.
    if (!may_access_clipboard || !document->is_fully_active())
        return false;

    // 3. If the event was not canceled, then:
    if (event_was_not_canceled) {
        // 1. If there is a selection in an editable context where cutting is enabled, then:
        auto* target = document->active_input_events_target();
        if (!target)
            return false;
        auto text = m_navigable->selected_text();
        auto html = m_navigable->selected_html_for_clipboard();
        if (!text.is_empty() || !html.is_empty()) {
            if (auto focused_area = document->focused_area()) {
                if (auto* control = as_if<HTML::FormAssociatedTextControlElement>(*focused_area);
                    control && !as<HTML::FormAssociatedElement>(control->text_control_to_html_element()).is_mutable())
                    return true;
            }
            auto target_cell = target->as_cell();
            auto scope = target->mouse_selection_scope();
            if (trigger == ClipboardActionTrigger::User && (!scope || !scope->is_connected()))
                return false;
            // 1. Copy the selected contents, if any, to the clipboard. Implementations should create alternate
            //    text/html and text/plain clipboard formats when content in a web page is selected.
            Vector<Clipboard::SystemClipboardRepresentation> representations;
            if (!html.is_empty())
                representations.empend("text/html"_string, html.to_byte_string());
            if (!text.is_empty())
                representations.empend("text/plain"_string, text.to_byte_string());
            if (!representations.is_empty())
                document->page().client().page_did_insert_clipboard_item({ move(representations) }, "unspecified"sv, document->id());

            // 2. Remove the contents of the selection from the document and collapse the selection.
            // 4. Queue tasks to fire any events that should fire due to the modification.
            // INTEROP: Browsers do not fire a beforeinput event for a script-triggered cut.
            if (trigger == ClipboardActionTrigger::User) {
                if (input_event(UIEvents::EventNames::beforeinput, UIEvents::InputTypes::deleteByCut, m_navigable, 0) == EventResult::Cancelled)
                    return true;
                if (m_navigable->active_document() != document || !document->is_fully_active())
                    return false;
                auto* current_target = document->active_input_events_target();
                if (!current_target || current_target->as_cell() != target_cell || !scope->is_connected()
                    || current_target->mouse_selection_scope() != scope)
                    return false;
                target = current_target;
            }
            target->handle_delete(UIEvents::InputTypes::deleteByCut);

            // FIXME: 3. Fire a clipboard event named clipboardchange.
        }
        // 2. Else, if there is no selection or the context is not editable, then:
        else {
            // 1. Return false
            return false;
        }
    }
    // 4. Else, if the event was canceled, then:
    else {
        // 1. Call the write content to the clipboard algorithm, passing on the DataTransferItemList list items, a
        //    clear-was-called flag and a types-to-clear list.
        write_data_transfer_to_clipboard(*document, data_store);

        // FIXME: 2. Fire a clipboard event named clipboardchange.
    }

    // 5. Return true from the cut action.
    return true;
}

// https://w3c.github.io/clipboard-apis/#paste-action
EventResult EventHandler::perform_paste_action(Clipboard::PasteMode paste_mode)
{
    auto document = m_navigable->active_document();
    if (!document || !document->is_fully_active())
        return EventResult::Dropped;

    // NB: The system clipboard lives in the UI process. So, retrieve its contents first — and run the rest of the paste
    //     action once the contents arrive.
    document->page().request_clipboard_entries_for_paste(GC::create_function(document->heap(), GC::captures(GC::Ref { *document }, paste_mode), [](auto& document, auto paste_mode, Vector<Clipboard::SystemClipboardItem> system_clipboard_data) {
        for (auto& item : system_clipboard_data)
            Clipboard::apply_paste_mode(item, paste_mode);

        if (auto navigable = document->navigable())
            navigable->event_handler().perform_paste_action(move(system_clipboard_data));
    }));

    return EventResult::Handled;
}

// https://w3c.github.io/clipboard-apis/#paste-action
// This is the paste action from the point where the system clipboard's contents are in hand, either because async
// retrieval of them above finished, or because the UI process handed them over with its own Paste command.
EventResult EventHandler::perform_paste_action(Vector<Clipboard::SystemClipboardItem> system_clipboard_data)
{
    auto data_store = HTML::DragDataStore::create();

    if (!system_clipboard_data.is_empty()) {
        for (auto& representation : system_clipboard_data.first().system_clipboard_representations) {
            auto mime_type = MimeSniff::MimeType::parse(representation.name);
            if (!mime_type.has_value())
                continue;

            auto essence = Utf16FlyString::from_utf8(mime_type->essence());

            representation.data.visit(
                [&](ByteString const& text) {
                    auto data = String::from_utf8_with_replacement_character(text);

                    if (essence.is_one_of("text/plain"sv, "text/html"sv)) {
                        data_store->add_text(essence, Utf16String::from_utf8_with_replacement_character(text));
                    } else if (essence == "image/png"sv) {
                        // AD-HOC: The spec doesn't say what to do here, but other engines add a file named
                        //         image.png for any PNG inserted via navigator.clipboard. Note that only PNG
                        //         images are supported via that API.
                        data_store->add_file(essence, text.to_byte_buffer(), "image.png"_utf16);
                    }
                },
                [&](HTML::SelectedFile& file) {
                    auto contents = file.take_contents();
                    if (contents.is_error()) {
                        warnln("Unable to read clipboard file {}: {}", file.name(), contents.error());
                        return;
                    }
                    data_store->add_file(essence, contents.release_value(), file.name());
                });
        }
    }

    return perform_paste_action(data_store, &system_clipboard_data);
}

// https://w3c.github.io/clipboard-apis/#paste-action
// This is the paste action from the point where the content to paste is in a data store: the system clipboard's contents,
// or content that the UI process hands over in their place through LocalNavigable::paste().
EventResult EventHandler::perform_paste_action(NonnullRefPtr<HTML::DragDataStore> const& data_store, Vector<Clipboard::SystemClipboardItem> const* system_clipboard_data)
{
    auto document = m_navigable->active_document();
    if (!document || !document->is_fully_active())
        return EventResult::Dropped;

    // NB: Only the user pastes, with a key or the UI's Paste command, so an edit the page makes in response is theirs.
    TemporaryChange handling_user_paste { s_is_handling_user_key_press_or_paste, true };

    data_store->set_mode(HTML::DragDataStore::Mode::ReadOnly);

    // NB: Pasting the system clipboard is the user's interaction with the user agent's "Paste" control, so script
    //     running as a result of the paste event may read the data being pasted. A paste of handed-over content lets
    //     the page see only that content.
    GC::Ref window = *document->window();
    auto const* data_being_pasted = window->system_clipboard_data_being_pasted();
    window->set_system_clipboard_data_being_pasted(system_clipboard_data);

    // 2. Fire a clipboard event named paste.
    bool event_was_not_canceled = fire_clipboard_event(*document, HTML::EventNames::paste, *data_store);
    window->set_system_clipboard_data_being_pasted(data_being_pasted);
    data_store->set_mode(HTML::DragDataStore::Mode::Protected);

    // 3. If the event was not canceled, then: if there is a selection or cursor in an editable context where
    //    pasting is enabled, insert the most suitable content found on the clipboard, if any, into the context.
    auto result = EventResult::Handled;
    if (event_was_not_canceled) {
        Optional<Utf16String> html;
        Utf16String plain_text;

        for (size_t index = 0; index < data_store->size(); ++index) {
            auto item = data_store->item_at(index);
            if (item.type_string == "text/html"sv) {
                html = item.data;
            } else if (item.type_string == "text/plain"sv) {
                plain_text = item.data;
            } else if (item.type_string.starts_with("image/"sv)) {
                if (auto base64 = data_store->file_data_as_base64(index); !base64.is_error())
                    html = Utf16String::formatted("<img src=\"data:{};base64,{}\" />", item.type_string, base64.value());
            }
        }

        if (html.has_value() || !plain_text.is_empty())
            result = insert_pasted_content(plain_text, html.map([](auto const& html) -> Utf16View { return html; }));
    }

    // The trigger starting a paste can finish before the paste action does — so any input-method state pushed to the UI
    // when the trigger finishes carries the state from before the paste. Notify the client here — where every paste
    // completes — so it can push fresh state. This also covers a canceled paste event — since the page's paste handler
    // may itself have edited the document.
    document->page().client().page_did_complete_paste_action();

    return result;
}

EventResult EventHandler::insert_pasted_content(Utf16View plain_text, Optional<Utf16View> html)
{
    auto active_document = m_navigable->active_document();
    if (!active_document)
        return EventResult::Dropped;
    if (!active_document->is_fully_active())
        return EventResult::Dropped;

    auto* target = active_document->active_input_events_target();
    if (!target)
        return EventResult::Dropped;

    // Clipboard text can contain CRLF or lone CR line breaks (e.g. from the system clipboard); normalize them to
    // newlines like other browsers, so that no raw carriage returns end up in the document.
    auto normalized_text = Infra::normalize_newlines(plain_text);

    FIRE(input_event(UIEvents::EventNames::beforeinput, UIEvents::InputTypes::insertFromPaste, m_navigable, normalized_text));
    target->handle_insert_from_clipboard(UIEvents::InputTypes::insertFromPaste, normalized_text, html);

    return EventResult::Handled;
}

// https://w3c.github.io/input-events/#interface-InputEvent-Attributes
// "insertReplacementText": insert or replace existing content by means of a spell checker, auto-correct, writing
// suggestions or similar
EventResult EventHandler::insert_replacement_text(Utf16String const& text)
{
    auto active_document = m_navigable->active_document();
    if (!active_document || !active_document->is_fully_active())
        return EventResult::Dropped;

    auto* target = active_document->active_input_events_target();
    if (!target)
        return EventResult::Dropped;

    // FIXME: For an editing host, data should be null and dataTransfer should hold the text, but InputEvent has no
    //        dataTransfer yet.
    FIRE(input_event(UIEvents::EventNames::beforeinput, UIEvents::InputTypes::insertReplacementText, m_navigable, text));
    target->handle_insert(UIEvents::InputTypes::insertReplacementText, text);
    return EventResult::Handled;
}

void EventHandler::handle_gamepad_connected(Gamepad::GamepadDescription const& description)
{
    auto active_document = m_navigable->active_document();
    if (active_document)
        active_document->window()->navigator()->handle_gamepad_connected(description);

    for (auto const& child_navigable : m_navigable->child_navigables())
        child_navigable->event_handler().handle_gamepad_connected(description);
}

void EventHandler::handle_gamepad_updated(Gamepad::GamepadState const& state)
{
    auto active_document = m_navigable->active_document();
    if (active_document)
        active_document->window()->navigator()->handle_gamepad_updated({}, state);

    for (auto const& child_navigable : m_navigable->child_navigables())
        child_navigable->event_handler().handle_gamepad_updated(state);
}

void EventHandler::handle_gamepad_disconnected(Gamepad::GamepadHandle handle)
{
    auto active_document = m_navigable->active_document();
    if (active_document)
        active_document->window()->navigator()->handle_gamepad_disconnected({}, handle);

    for (auto const& child_navigable : m_navigable->child_navigables())
        child_navigable->event_handler().handle_gamepad_disconnected(handle);
}

void EventHandler::process_auto_scroll(double frame_timestamp)
{
    if (m_auto_scroll_handler)
        m_auto_scroll_handler->perform_tick();
    if (m_middle_button_scroll_handler)
        m_middle_button_scroll_handler->perform_tick(frame_timestamp);
}

static GC::Ptr<DOM::StaticRange> collapsed_delete_target_range_for_input_event(DOM::Document const& document, DOM::Range const& range, Utf16FlyString const& input_type)
{
    (void)document;
    if (!range.start_container()->is_editable_or_editing_host())
        return nullptr;

    auto* text_node = as_if<DOM::Text>(*range.start_container());
    if (!text_node)
        return nullptr;

    auto offset = range.start_offset();
    if (input_type == UIEvents::InputTypes::deleteContentBackward && offset > 0) {
        auto start_offset = text_node->grapheme_segmenter().previous_boundary(offset).value_or(offset - 1);
        return GC::Heap::the().allocate<DOM::StaticRange>(*text_node, start_offset, *text_node, offset);
    }

    if (input_type == UIEvents::InputTypes::deleteContentForward && offset < text_node->length()) {
        auto end_offset = text_node->grapheme_segmenter().next_boundary(offset).value_or(offset + 1);
        return GC::Heap::the().allocate<DOM::StaticRange>(*text_node, offset, *text_node, end_offset);
    }

    return nullptr;
}

static GC::RootVector<GC::Ref<DOM::StaticRange>> target_ranges_for_input_event(DOM::Document const& document, Utf16FlyString const& input_type)
{
    GC::RootVector<GC::Ref<DOM::StaticRange>> target_ranges;
    if (auto selection = document.get_selection(); selection) {
        if (auto range = selection->range()) {
            if (selection->is_collapsed()) {
                if (auto delete_target_range = collapsed_delete_target_range_for_input_event(document, *range, input_type)) {
                    target_ranges.append(*delete_target_range);
                    return target_ranges;
                }

                if (input_type != UIEvents::InputTypes::insertText)
                    return target_ranges;
            }

            auto static_range = GC::Heap::the().allocate<DOM::StaticRange>(range->start_container(), range->start_offset(), range->end_container(), range->end_offset());
            target_ranges.append(static_range);
        }
    }
    return target_ranges;
}

static GC::Ptr<DOM::Element> keyboard_activation_target(DOM::Node& target, UIEvents::KeyCode key)
{
    auto* element = as_if<DOM::Element>(target);
    // INTEROP: Like WebKit and Gecko, only activate controls that remain focused after their key event handlers run.
    if (!element || element->document().focused_area().ptr() != element || !element->is_connected() || !element->is_focusable())
        return nullptr;
    // NB: Inertness as focus sees it, where an area of an image map follows its image, which is_focusable() checks.
    if (DOM::RustFFI::rust_html_is_inert_for_focus(element))
        return nullptr;

    if (auto* button = as_if<HTML::HTMLButtonElement>(*element))
        return button->enabled() ? element : nullptr;

    if (auto* input = as_if<HTML::HTMLInputElement>(*element)) {
        if (!input->enabled())
            return nullptr;
        using enum HTML::HTMLInputElement::TypeAttributeState;
        switch (input->type_state()) {
        case Button:
        case SubmitButton:
        case ResetButton:
        case ImageButton:
        case FileUpload:
        case Color:
            return element;
        case Checkbox:
        case RadioButton:
            return key == UIEvents::Key_Space ? element : nullptr;
        default:
            return nullptr;
        }
    }

    if (is<HTML::HTMLSummaryElement>(*element))
        return DOM::RustFFI::rust_html_summary_is_summary_for_its_parent_details(element) ? element : nullptr;

    if (key == UIEvents::Key_Return && element->creates_a_hyperlink())
        return element;

    return nullptr;
}

void EventHandler::cancel_keyboard_activation()
{
    if (m_keyboard_activation_target)
        m_keyboard_activation_target->set_being_activated(false);
    m_keyboard_activation_target = nullptr;
}

// https://html.spec.whatwg.org/multipage/interaction.html#activation-behavior
// When the user triggers an element with a defined activation behavior in a manner other than clicking it,
// the default action of the interaction event must be to fire a click event at the element.
EventResult EventHandler::handle_keyboard_activation(Utf16FlyString const& event_name, UIEvents::KeyCode key, u32 modifiers, DOM::Node& target, bool cancelled, bool repeat)
{
    if (key != UIEvents::Key_Return && key != UIEvents::Key_Space)
        return cancelled ? EventResult::Cancelled : EventResult::Accepted;

    if (key == UIEvents::Key_Return && event_name == UIEvents::EventNames::keyup)
        return cancelled ? EventResult::Cancelled : EventResult::Accepted;

    if (key == UIEvents::Key_Space && event_name == UIEvents::EventNames::keypress) {
        if (cancelled)
            return EventResult::Cancelled;
        // NB: An activation keypress must not also insert text into an input button or checkbox.
        return m_keyboard_activation_target ? EventResult::Handled : EventResult::Accepted;
    }

    if (key == UIEvents::Key_Space && event_name == UIEvents::EventNames::keyup) {
        GC::Ptr<DOM::Element> activation_target = m_keyboard_activation_target.ptr();
        cancel_keyboard_activation();
        if (!cancelled && target.document().is_fully_active() && m_navigable->active_document().ptr() == &target.document() && activation_target && activation_target.ptr() == keyboard_activation_target(target, key).ptr()) {
            HTML::HTMLElement::fire_a_synthetic_pointer_event(HTML::EventNames::click, *activation_target, HTML::HTMLElement::NotTrusted::No, modifiers);
            return EventResult::Handled;
        }
        return cancelled ? EventResult::Cancelled : EventResult::Accepted;
    }

    if (key == UIEvents::Key_Space && event_name == UIEvents::EventNames::keydown && !repeat)
        cancel_keyboard_activation();

    if (cancelled)
        return EventResult::Cancelled;

    if (!target.document().is_fully_active() || m_navigable->active_document().ptr() != &target.document())
        return EventResult::Dropped;

    auto activation_target = keyboard_activation_target(target, key);
    if (!activation_target)
        return EventResult::Accepted;

    // INTEROP: Buttons, checkboxes, radios, and summaries activate on Space release. Remember the press so that a
    //          canceled keydown or a focus change cannot cause a click on release, and key repeat only clicks once.
    if (key == UIEvents::Key_Space && event_name == UIEvents::EventNames::keydown) {
        m_keyboard_activation_target = activation_target;
        activation_target->set_being_activated(true);
    }

    // INTEROP: Like Blink and WebKit, hyperlinks activate on Enter keydown. Other controls activate on keypress,
    //          allowing either keydown or keypress to cancel their click.
    if (key == UIEvents::Key_Return) {
        auto const& activation_event_name = activation_target->creates_a_hyperlink() ? UIEvents::EventNames::keydown : UIEvents::EventNames::keypress;
        if (event_name != activation_event_name)
            return EventResult::Accepted;
        HTML::HTMLElement::fire_a_synthetic_pointer_event(HTML::EventNames::click, *activation_target, HTML::HTMLElement::NotTrusted::No, modifiers);
        return EventResult::Handled;
    }

    return EventResult::Accepted;
}

// An input method's keydown has the keyCode 229 and is part of a composition, so a page's key handling leaves it alone.
// https://w3c.github.io/uievents/#determine-keydown-keyup-keyCode
static void set_input_method_key_code(DOM::Event& event, u32 key_code)
{
    UIEvents::set_keyboard_event_key_code(event, key_code);
    if (key_code == 229)
        UIEvents::set_keyboard_event_is_composing(event, true);
}

EventResult EventHandler::fire_keyboard_event(Utf16FlyString const& event_name, HTML::LocalNavigable& navigable, UIEvents::KeyCode key, u32 modifiers, u32 code_point, bool repeat, Optional<u32> key_code, UIEvents::KeyCode physical_key)
{
    GC::Ptr<DOM::Document> document = navigable.active_document();
    if (!document)
        return EventResult::Dropped;
    if (!document->is_fully_active())
        return EventResult::Dropped;

    if (GC::Ptr focused_area = document->focused_area()) {
        if (is<HTML::NavigableContainer>(*focused_area)) {
            auto& navigable_container = as<HTML::NavigableContainer>(*focused_area);
            if (auto content_navigable = navigable_container.content_navigable()) {
                // FIXME: Route keyboard input to a navigable hosted by another process.
                auto* local_navigable = as_if<HTML::LocalNavigable>(*content_navigable);
                if (!local_navigable)
                    return EventResult::Dropped;
                return fire_keyboard_event(event_name, *local_navigable, key, modifiers, code_point, repeat, key_code, physical_key);
            }
        }

        auto event = UIEvents::create_keyboard_event_from_platform_event(HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*document)), event_name, key, modifiers, code_point, repeat, physical_key);
        if (key_code.has_value())
            set_input_method_key_code(*event, *key_code);
        auto cancelled = !focused_area->dispatch_event(event);
        return navigable.event_handler().handle_keyboard_activation(event_name, key, modifiers, *focused_area, cancelled, repeat);
    }

    // FIXME: De-duplicate this. This is just to prevent wasting a KeyboardEvent allocation when recursing into an (i)frame.
    auto event = UIEvents::create_keyboard_event_from_platform_event(HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*document)), event_name, key, modifiers, code_point, repeat, physical_key);
    if (key_code.has_value())
        set_input_method_key_code(*event, *key_code);

    GC::Ptr target = document->body() ?: &document->root();
    auto cancelled = !target->dispatch_event(event);
    return navigable.event_handler().handle_keyboard_activation(event_name, key, modifiers, *target, cancelled, repeat);
}

// https://w3c.github.io/uievents/#event-type-textInput
// AD-HOC: The legacy textInput event is deprecated, but all major browsers still fire it between beforeinput and the
//         actual text insertion, and cancelling it prevents the insertion. React sources its onBeforeInput synthetic
//         event from textInput whenever the TextEvent interface is exposed, so controlled editors depend on it.
EventResult EventHandler::fire_text_input_event(HTML::LocalNavigable& navigable, Utf16String const& data)
{
    auto document = navigable.active_document();
    if (!document)
        return EventResult::Dropped;
    if (!document->is_fully_active())
        return EventResult::Dropped;

    if (auto focused_area = document->focused_area()) {
        if (is<HTML::NavigableContainer>(*focused_area)) {
            auto& navigable_container = as<HTML::NavigableContainer>(*focused_area);
            if (auto content_navigable = navigable_container.content_navigable()) {
                // FIXME: Route text input to a navigable hosted by another process.
                auto* local_navigable = as_if<HTML::LocalNavigable>(*content_navigable);
                if (!local_navigable)
                    return EventResult::Dropped;
                return fire_text_input_event(*local_navigable, data);
            }
        }

        UIEvents::UIEventInit event_init {};
        event_init.bubbles = true;
        event_init.cancelable = true;
        event_init.composed = true;
        event_init.view = navigable.active_window_proxy();
        auto event = UIEvents::create_text_event(UIEvents::EventNames::textInput, event_init, data, HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*document)));
        event->set_is_trusted(true);
        return focused_area->dispatch_event(event) ? EventResult::Accepted : EventResult::Cancelled;
    }

    return EventResult::Accepted;
}

EventResult EventHandler::input_event(Utf16FlyString const& event_name, Utf16FlyString const& input_type, HTML::LocalNavigable& navigable, Variant<u32, Utf16String> code_point_or_string, GC::Ptr<DOM::StaticRange> deletion_range)
{
    auto document = navigable.active_document();
    if (!document)
        return EventResult::Dropped;
    if (!document->is_fully_active())
        return EventResult::Dropped;

    GC::Root<DOM::StaticRange> rooted_range { deletion_range };
    auto target_ranges = target_ranges_for_input_event(*document, input_type);
    if (deletion_range) {
        target_ranges.clear();
        if (!document->focused_area() || !as_if<HTML::FormAssociatedTextControlElement>(*document->focused_area()))
            target_ranges.append(*deletion_range);
    }
    UIEvents::InputEventOptions input_event_init;

    code_point_or_string.visit(
        [&](u32 code_point) {
            if (!is_unicode_control(code_point))
                input_event_init.data = Utf16String::from_code_point(code_point);
        },
        [&](Utf16String const& string) {
            input_event_init.data = string;
        });

    input_event_init.input_type = input_type;

    if (auto focused_area = document->focused_area()) {
        if (is<HTML::NavigableContainer>(*focused_area)) {
            auto& navigable_container = as<HTML::NavigableContainer>(*focused_area);
            if (auto content_navigable = navigable_container.content_navigable()) {
                // FIXME: Route input to a navigable hosted by another process.
                auto* local_navigable = as_if<HTML::LocalNavigable>(*content_navigable);
                if (!local_navigable)
                    return EventResult::Dropped;
                return input_event(event_name, input_type, *local_navigable, move(code_point_or_string));
            }
        }

        auto event = UIEvents::create_input_event_from_platform_event(event_name, input_event_init, target_ranges, HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*document)));
        return focused_area->dispatch_event(event) ? EventResult::Accepted : EventResult::Cancelled;
    }

    auto event = UIEvents::create_input_event_from_platform_event(event_name, input_event_init, target_ranges, HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*document)));

    if (auto* body = document->body())
        return body->dispatch_event(event) ? EventResult::Accepted : EventResult::Cancelled;

    return document->root().dispatch_event(event) ? EventResult::Accepted : EventResult::Cancelled;
}

// https://html.spec.whatwg.org/multipage/interaction.html#sequential-focus-navigation
EventResult EventHandler::focus_sequentially(DOM::RustFFI::SequentialFocusDirection direction)
{
    auto document = m_navigable->active_document();
    if (!document || !document->is_fully_active())
        return EventResult::Dropped;

    // 1. Let starting point be the currently focused area of a top-level traversable, if the user requested to move
    //    focus sequentially from there, or else the top-level traversable itself, if the user instead requested to
    //    move focus from outside the top-level traversable.
    // NB: Without a focused element, we start from the navigable, which makes us start at the beginning (or end) of
    //     the sequential focus navigation order. A navigable starting point is given to the search as its active
    //     document.
    GC::Ptr<DOM::Node> starting_point = document;
    bool starting_point_is_navigable = true;
    if (auto focused_area = document->focused_area(); focused_area && !is<DOM::Document>(*focused_area)) {
        starting_point = focused_area;
        starting_point_is_navigable = false;
    }

    // 2. If there is a sequential focus navigation starting point defined and it is inside starting point, then let
    //    starting point be the sequential focus navigation starting point instead.
    if (auto sequential_starting_point = document->sequential_focus_navigation_starting_point(); sequential_starting_point && &sequential_starting_point->document() == document.ptr()) {
        if (starting_point_is_navigable || starting_point->is_shadow_including_inclusive_ancestor_of(*sequential_starting_point)) {
            starting_point = sequential_starting_point;
            starting_point_is_navigable = false;
        }
    }

    // 3. Let direction be "forward" if the user requested the next control, and "backward" if the user requested the
    //    previous control.

    // 4. Loop: Let selection mechanism be "sequential" if starting point is a navigable or if starting point is in its
    //    Document's sequential focus navigation order.
    //    Otherwise, starting point is not in its Document's sequential focus navigation order; let selection mechanism
    //    be "DOM".
    auto selection_mechanism = starting_point_is_navigable || DOM::RustFFI::rust_html_is_in_sequential_focus_navigation_order(starting_point.ptr())
        ? DOM::RustFFI::SelectionMechanism::Sequential
        : DOM::RustFFI::SelectionMechanism::Dom;

    // 5. Let candidate be the result of running the sequential navigation search algorithm with starting point,
    //    direction, and selection mechanism.
    GC::Ptr<DOM::Node> candidate = const_cast<DOM::Node*>(DOM::RustFFI::rust_html_sequential_navigation_search(starting_point.ptr(), starting_point_is_navigable, direction, selection_mechanism));

    auto focus_candidate = [&](DOM::Node& candidate) {
        DOM::RustFFI::rust_html_run_focusing_steps(&candidate, nullptr, DOM::RustFFI::FocusTrigger::Key, DOM::RustFFI::ScrollIntoViewOnFocus::Yes, DOM::RustFFI::RequestedFocusVisibility::Unspecified);
        if (direction != DOM::RustFFI::SequentialFocusDirection::Backward)
            return;
        if (auto* input = as_if<HTML::HTMLInputElement>(candidate); input && document->focused_area().ptr() == input)
            input->activate_last_date_time_field();
    };

    // 6. If candidate is not null, then run the focusing steps for candidate and return.
    if (candidate) {
        focus_candidate(*candidate);
        return EventResult::Handled;
    }

    // 7. Otherwise, unset the sequential focus navigation starting point.
    document->move_sequential_focus_navigation_starting_point_to(nullptr);

    // 8. If starting point is a top-level traversable, or a focusable area in the top-level traversable, the user
    //    agent should transfer focus to its own controls appropriately (if any), honouring direction, and then return.
    // FIXME: 9. Otherwise, starting point is a focusable area in a child navigable. Set starting point to that child
    //           navigable's parent and return to the step labeled loop.
    // NB: We do not move focus to the browser's own controls, and keep focus inside a child navigable. In both cases,
    //     we restart these steps with the navigable itself as the starting point, which the spec allows a user agent
    //     without sequentially focusable controls to do.
    if (starting_point_is_navigable)
        return EventResult::Dropped;
    candidate = const_cast<DOM::Node*>(DOM::RustFFI::rust_html_sequential_navigation_search(document.ptr(), true, direction, DOM::RustFFI::SelectionMechanism::Sequential));
    if (!candidate)
        return EventResult::Dropped;
    focus_candidate(*candidate);
    return EventResult::Handled;
}

bool EventHandler::fire_click_events(GC::Ref<DOM::Node> node, MouseEventCoordinates const& coordinates, CSSPixelPoint screen_position, unsigned button, unsigned buttons, unsigned modifiers, int click_count)
{
    bool run_activation_behavior = false;

    if (button == UIEvents::MouseButton::Primary) {
        // https://w3c.github.io/pointerevents/#click
        run_activation_behavior = node->dispatch_event(UIEvents::create_pointer_event_from_platform_event(HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*node)), m_navigable->active_window_proxy(), UIEvents::EventNames::click, screen_position, coordinates.page_offset, coordinates.viewport_position, coordinates.offset, {}, button, buttons, modifiers, click_count));

        // https://w3c.github.io/uievents/#event-type-dblclick
        // This event type MUST be dispatched after the event type click if a click and
        // double click occur simultaneously, and after the event type mouseup otherwise.
        if (click_count == 2)
            node->dispatch_event(UIEvents::create_mouse_event_from_platform_event(HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*node)), m_navigable->active_window_proxy(), UIEvents::EventNames::dblclick, screen_position, coordinates.page_offset, coordinates.viewport_position, coordinates.offset, {}, button, buttons, modifiers, click_count));
    } else {
        // https://w3c.github.io/pointerevents/#auxclick
        run_activation_behavior = node->dispatch_event(UIEvents::create_pointer_event_from_platform_event(HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*node)), m_navigable->active_window_proxy(), UIEvents::EventNames::auxclick, screen_position, coordinates.page_offset, coordinates.viewport_position, coordinates.offset, {}, button, buttons, modifiers, click_count));
    }

    return run_activation_behavior;
}

EventHandler::MouseEventCoordinates EventHandler::compute_mouse_event_coordinates(CSSPixelPoint visual_viewport_position, CSSPixelPoint viewport_position, Layout::Node const& layout_node) const
{
    auto page_offset = compute_mouse_event_page_offset(viewport_position);
    auto offset = Painting::mouse_event_offset(layout_node, viewport_position);
    return { page_offset, visual_viewport_position, viewport_position, offset };
}

CSSPixelPoint EventHandler::compute_mouse_event_page_offset(CSSPixelPoint event_client_offset) const
{
    // https://w3c.github.io/csswg-drafts/cssom-view/#dom-mouseevent-pagex
    // FIXME: 1. If the event’s dispatch flag is set, return the horizontal coordinate of the position where the event occurred
    //           relative to the origin of the initial containing block and terminate these steps.

    // 2. Let offset be the value of the scrollX attribute of the event’s associated Window object, if there is one, or zero otherwise.
    auto scroll_offset = m_navigable->active_document()->navigable()->viewport_scroll_offset();

    // 3. Return the sum of offset and the value of the event’s clientX attribute.
    return event_client_offset.translated(scroll_offset);
}

CSSPixelPoint EventHandler::compute_mouse_event_movement(CSSPixelPoint screen_position) const
{
    // https://w3c.github.io/pointerlock/#dom-mouseevent-movementx
    // The attributes movementX movementY must provide the change in position of the pointer, as if the values of
    // screenX, screenY, were stored between two subsequent mousemove events eNow and ePrevious and the difference taken
    // movementX = eNow.screenX-ePrevious.screenX.

    // But movementX and movementY must continue to provide the change in position of the pointer as when the pointer is
    // unlocked.
    if (PointerLock::pointer_lock_target(m_navigable->page()))
        return m_navigable->page().locked_pointer_movement();

    if (!m_mousemove_previous_screen_position.has_value())
        // When unlocked, the system cursor can exit and re-enter the user agent window. If it does so and the user agent
        // was not the target of operating system mouse move events then the most recent pointer position will be unknown
        // to the user agent and movementX/movementY can not be computed and must be set to zero.
        // FIXME: For this to actually work, m_mousemove_previous_client_offset needs to be cleared when the mouse leaves
        //        the window.
        return { 0, 0 };

    return { screen_position.x() - m_mousemove_previous_screen_position.value().x(), screen_position.y() - m_mousemove_previous_screen_position.value().y() };
}

Layout::Node* EventHandler::validated_latched_wheel_event_target_layout_node(Layout::BegunRead const& read, DOM::Document& document)
{
    if (!m_wheel_event_target_latch.has_value())
        return nullptr;
    auto target = m_wheel_event_target_latch->wheel_event_target.ptr();
    bool target_is_in_document = target && &target->document() == &document && target->is_connected();
    Layout::Node* layout_node = nullptr;
    if (target_is_in_document) {
        auto pseudo_element = m_wheel_event_target_latch->wheel_event_target_pseudo_element;
        if (!pseudo_element.has_value())
            layout_node = target->layout_node(read);
        else if (auto* element = as_if<DOM::Element>(*target))
            layout_node = element->pseudo_element_layout_node(read, *pseudo_element);
    }
    // A hit on text is a hit on the text's parent, which has the paintable row that events are dispatched from.
    if (layout_node && layout_node->is_text_node())
        layout_node = layout_node->parent();
    if (!layout_node)
        m_wheel_event_target_latch.clear();
    return layout_node;
}

Optional<EventHandler::Target> EventHandler::target_for_mouse_position(CSSPixelPoint position, Optional<i64> visual_animation_sample_time_nanoseconds)
{
    auto document = m_navigable->active_document();
    if (!document)
        return {};
    Layout::ForcedReadScope read { *document };

    if (auto result = document->hit_test(read, position, visual_animation_sample_time_nanoseconds); result.has_value()) {
        return Target {
            .hit_node = result->hit_node,
            .arena = result->arena,
            .chrome_widget = result->chrome_widget,
            .is_scrollbar = result->is_scrollbar,
            .node = result->node,
            .index_in_node = result->index_in_node,
            .is_text_fragment = result->is_text_fragment,
        };
    }
    return {};
}

GC::Ptr<DOM::Node> EventHandler::target_node_for_mouse_position(CSSPixelPoint position)
{
    // NB: A hit test records the document again where its display list isn't current, and recording reads layout, so
    //     bring layout up to date first, as the mouse handlers do.
    if (auto document = m_navigable->active_document()) {
        document->update_layout(DOM::UpdateLayoutReason::EventHandlerTargetNodeAtPosition);
        if (!has_committed_root_box())
            return {};
    }

    auto target = target_for_mouse_position(position);
    if (!target.has_value())
        return {};

    auto node = target->dom_node();

    // Over a same-process nested navigable, the node is the one under the position in its content. Content that another
    // process hosts isn't here, so its container stays the node.
    auto document = m_navigable->active_document();
    if (!document)
        return node;
    Layout::ForcedReadScope read { *document };
    if (auto* layout_node = target->layout_node(read)) {
        if (auto nested_navigable = local_nested_navigable_at(*layout_node, node)) {
            auto nested_position = Painting::point_to_local(*layout_node, position, Layout::RustFFI::ViewportSpace::VisualViewport) - Painting::absolute_rect(*layout_node).location();
            if (auto nested_node = nested_navigable->event_handler().target_node_for_mouse_position(nested_position))
                return nested_node;
        }
    }

    return node;
}

GC::Ptr<DOM::Node> EventHandler::focus_candidate_for_position(Layout::BegunRead const& read, CSSPixelPoint visual_viewport_position) const
{
    auto exact_hit = m_navigable->active_document()->hit_test(read, visual_viewport_position);
    if (!exact_hit.has_value())
        return {};

    auto focus_dom_node = exact_hit->dom_node();

    // NB: A shadow host whose shadow root delegates focus is no focusable area, but the focusing steps find one for it,
    //     its focus delegate, or leave the focus where it is while the host contains it. A host for which they find
    //     neither is passed over like any other element.
    //     https://html.spec.whatwg.org/multipage/interaction.html#get-the-focusable-area
    auto delegates_focus = [&](DOM::Node& node) {
        auto const* element = as_if<DOM::Element>(node);
        if (!element || !element->shadow_root() || !element->shadow_root()->delegates_focus())
            return false;
        if (auto focused_area = node.document().focused_area(); focused_area && node.is_shadow_including_inclusive_ancestor_of(*focused_area))
            return true;
        return DOM::RustFFI::rust_html_get_the_focusable_area(&node, DOM::RustFFI::FocusTrigger::Click) != nullptr;
    };
    while (focus_dom_node && !focus_dom_node->is_focusable() && !delegates_focus(*focus_dom_node))
        focus_dom_node = focus_dom_node->parent_or_shadow_host();

    return focus_dom_node;
}

static bool selection_contains_position(DOM::Document&, Painting::CaretPosition const&);

static bool is_inside_button(GC::Ptr<DOM::Node const> node)
{
    for (; node; node = node->parent_or_shadow_host_node()) {
        if (auto const* element = as_if<HTML::HTMLElement>(*node); element && element->uses_button_layout())
            return true;
    }
    return false;
}

static bool is_inside_non_editable_draggable_element(GC::Ptr<DOM::Node> node)
{
    if (!node || node->is_editable_or_editing_host() || is<HTML::HTMLTextAreaElement>(*node))
        return false;
    if (auto const* input_element = as_if<HTML::HTMLInputElement>(*node); input_element && input_element->has_selectable_text())
        return false;
    auto const* draggable_element = DOM::RustFFI::rust_html_first_draggable_inclusive_ancestor(node.ptr());
    return draggable_element && !draggable_element->is_editable_or_editing_host();
}

void EventHandler::run_mousedown_default_actions(Layout::BegunRead const& read, DOM::Document& document, CSSPixelPoint visual_viewport_position, CSSPixelPoint screen_position, unsigned button, unsigned modifiers, int click_count, bool press_is_locked)
{
    // NB: A press that ends a middle button scroll has no default actions, whichever document gets it.
    if (m_middle_button_scroll_handler) {
        stop_middle_button_scroll();
        return;
    }
    if (m_navigable->page().press_ends_a_middle_button_scroll())
        return;
    // NB: A press of a locked pointer scrolls, focuses and selects nothing, as it is not a press of what is under where
    //     the pointer was locked.
    if (press_is_locked)
        return;

    if (button == UIEvents::MouseButton::Middle) {
        if (!m_navigable->page().enable_autoscroll())
            return;

        auto hit = document.hit_test(read, visual_viewport_position);
        if (!hit.has_value())
            return;

        for (GC::Ptr<DOM::Node const> node = hit->dom_node(); node; node = node->parent_or_shadow_host_node()) {
            if (node->is_editable_or_editing_host() || is<HTML::FormAssociatedTextControlElement>(*node))
                return;
            if (auto const* element = as_if<DOM::Element>(*node); element && element->creates_a_hyperlink())
                return;
        }

        if (auto* hit_layout_node = hit->layout_node(read)) {
            if (auto scrollers = MiddleButtonScrollHandler::find_scrollers(document, *hit_layout_node); scrollers.has_value()) {
                m_middle_button_scroll_handler = make<MiddleButtonScrollHandler>(document, *scrollers, visual_viewport_position, screen_position);
                m_navigable->page().set_middle_button_scrolling_navigable({}, m_navigable);
            }
        }

        return;
    }

    if (button != UIEvents::MouseButton::Primary)
        return;
#if defined(AK_OS_MACOS)
    if (modifiers & UIEvents::KeyModifier::Mod_Ctrl)
        return;
#endif

    auto caret_position = prepare_mouse_selection(document, visual_viewport_position);
    if (!caret_position.has_value())
        return;

    // NB: Pressing a button activates it, so a drag that starts on one does not select its label or the page around
    //     it.
    auto hit = document.hit_test(read, visual_viewport_position);
    if (hit.has_value() && is_inside_button(hit->dom_node()))
        return;
    if (hit.has_value() && !(modifiers & UIEvents::KeyModifier::Mod_Alt) && is_inside_non_editable_draggable_element(hit->dom_node()))
        return;

    // https://drafts.csswg.org/css-ui/#valdef-user-select-none
    // Attempting to start a selection in an element where user-select is none, such as by clicking in it or starting a
    // drag in it, must not cause a pre-existing selection to become unselected or to be affected in any way.
    auto user_select = user_select_used_value_for_caret_position(read, *caret_position);
    if (user_select == CSS::UserSelect::None)
        return;

#if defined(AK_OS_MACOS)
    if (m_mousedown_target_is_drag_candidate && click_count == 1 && !(modifiers & UIEvents::KeyModifier::Mod_Shift) && selection_contains_position(document, *caret_position)) {
        m_mousedown_preserved_selection = true;
        return;
    }
#endif

    if (!fire_selectstart_event(read, document, visual_viewport_position, caret_position, user_select))
        return;

    auto selection_started = [&] {
        if (click_count == 3)
            return initiate_paragraph_selection(document, *caret_position, user_select);
        if (click_count == 2)
            return initiate_word_selection(read, document, *caret_position, user_select);

        return initiate_character_selection(document, *caret_position, user_select, modifiers & UIEvents::KeyModifier::Mod_Shift);
    }();
    if (!selection_started)
        return;
    VERIFY(m_selection_mode != SelectionMode::None);

    // NB: Initiating the selection may run script (setting a selection inside an editing host runs the focusing
    //     steps on it), which may have rebuilt the layout tree and invalidated the caret position's box.
    if (auto* caret_layout_node = caret_position->layout_node(read)) {
        if (auto container = AutoScrollHandler::find_scrollable_ancestor(*caret_layout_node))
            m_auto_scroll_handler = make<AutoScrollHandler>(m_navigable, *container);
    }
}

static bool press_may_start_selection(DOM::Node const& hit_node)
{
    for (GC::Ptr<DOM::Node const> node = hit_node; node; node = node->flat_tree_parent()) {
        if (node->is_editable_or_editing_host() || is<HTML::HTMLTextAreaElement>(*node))
            return true;
        if (auto const* input_element = as_if<HTML::HTMLInputElement>(*node))
            return input_element->has_selectable_text();
        if (is<HTML::HTMLImageElement>(*node) || is<HTML::HTMLMediaElement>(*node) || is<HTML::HTMLCanvasElement>(*node) || is<HTML::HTMLSelectElement>(*node) || is<HTML::HTMLEmbedElement>(*node))
            return false;
        if (auto const* object_element = as_if<HTML::HTMLObjectElement>(*node); object_element && !object_element->shows_fallback_content())
            return false;
        if (auto const* html_element = as_if<HTML::HTMLElement>(*node); html_element && html_element->uses_button_layout())
            return false;
        if (auto const* element = as_if<DOM::Element>(*node); element && element->creates_a_hyperlink())
            return false;
    }
    return true;
}

void EventHandler::move_caret_for_context_menu_press(Layout::BegunRead const& read, DOM::Document& document, CSSPixelPoint visual_viewport_position, DOM::Node& hit_node, GC::Ptr<DOM::Node> editing_host)
{
    if (!press_may_start_selection(hit_node))
        return;

    // The caret position may lie in selectable text beside a node that is not selectable itself.
    if (auto const* hit_layout_node = hit_node.layout_node(read); hit_layout_node && !hit_node.is_editable_or_editing_host() && hit_layout_node->user_select_used_value() == CSS::UserSelect::None)
        return;

    auto caret_position = caret_position_for_mouse_selection(read, document, visual_viewport_position, hit_node, editing_host);
    if (!caret_position.has_value() || selection_contains_position(document, *caret_position))
        return;

    auto user_select = user_select_used_value_for_caret_position(read, *caret_position);
    if (user_select == CSS::UserSelect::None)
        return;

    if (!fire_selectstart_event(read, document, visual_viewport_position, caret_position, user_select))
        return;

    if (initiate_character_selection(document, *caret_position, user_select, false))
        stop_updating_selection();
}

// https://w3c.github.io/selection-api/#selectstart-event
bool EventHandler::dispatch_selectstart_event(DOM::Document& document, DOM::Node& target)
{
    // When the user agent is about to associate a new range newRange to the selection in response to a user initiated
    // action, the user agent must fire an event named selectstart, which bubbles and is cancelable, at the node
    // associated with the boundary point of newRange's start prior to changing the selection if the selection was
    // previously empty or the previously associated range was collapsed.
    // INTEROP: Blink and WebKit fire it for any press that starts a selection, whatever the selection was before, which
    //          is what lets a page keep the user from selecting its text at all.
    auto event = DOM::Event::create(HTML::EventNames::selectstart, HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(document)));
    event->set_bubbles(true);
    event->set_cancelable(true);

    // If the event is canceled, the user agent must not change the selection.
    if (!target.dispatch_event(event))
        return false;

    // NB: Dispatching an event may have disturbed the world.
    return m_navigable->active_document().ptr() == &document;
}

bool EventHandler::fire_selectstart_event(Layout::BegunRead const& read, DOM::Document& document, CSSPixelPoint visual_viewport_position, Optional<Painting::CaretPosition>& caret_position, CSS::UserSelect& user_select)
{
    auto target = caret_position->boundary_node();
    if (!target || !dispatch_selectstart_event(document, *target))
        return false;

    // NB: A listener may have changed what the caret position points into, even if it left layout up to date.
    document.update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseDown);
    if (!has_committed_root_box())
        return false;
    GC::Ptr<DOM::Node> hit_node;
    if (auto hit = document.hit_test(read, visual_viewport_position); hit.has_value())
        hit_node = hit->dom_node();
    auto editing_host = hit_node ? associated_descendant_editing_host(read, *hit_node) : nullptr;
    caret_position = caret_position_for_mouse_selection(read, document, visual_viewport_position, hit_node, editing_host);
    if (!caret_position.has_value())
        return false;
    user_select = user_select_used_value_for_caret_position(read, *caret_position);
    return user_select != CSS::UserSelect::None;
}

Optional<Painting::CaretPosition> EventHandler::prepare_mouse_selection(DOM::Document& document, CSSPixelPoint visual_viewport_position)
{
    Layout::ForcedReadScope read { document };
    document.update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseDown);
    if (!has_committed_root_box())
        return {};

    // https://html.spec.whatwg.org/multipage/interaction.html#data-model:click-focusable-5
    // When a user activates a click focusable focusable area, the user agent must run the focusing steps on that
    // focusable area with focus trigger set to "click".
    // NOTE: Note that focusing is not an activation behavior, i.e. calling the click() method on an element or
    //       dispatching a synthetic click event on it won't cause the element to get focused.
    GC::Ptr<DOM::Node> editable_hit_node_before_focus;
    if (auto hit_before_focus = document.hit_test(read, visual_viewport_position); hit_before_focus.has_value()) {
        if (auto* hit_node = hit_before_focus->dom_node())
            editable_hit_node_before_focus = *hit_node;
    }
    auto editing_host_before_focus = editable_hit_node_before_focus ? associated_descendant_editing_host(read, *editable_hit_node_before_focus) : nullptr;

    auto focus_candidate = editing_host_before_focus;
    if (!focus_candidate) {
        // The hit test above may have taken in a frame that was in flight, and a frame that renders SVG images flies
        // again, which leaves layout stale. The hit test below records again if its list isn't current, and recording
        // reads layout, so bring layout up to date first.
        document.update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseDown);
        if (!has_committed_root_box())
            return {};
        focus_candidate = focus_candidate_for_position(read, visual_viewport_position);
    }

    if (focus_candidate) {
        // NB: A press in a control that has the focus already is no new focus, but the user interacts with the control
        //     as much as with one that they move to, which a request with conditional mediation waits for.
        auto was_focused_before = document.focused_area() == focus_candidate;
        DOM::RustFFI::rust_html_run_focusing_steps(focus_candidate.ptr(), nullptr, DOM::RustFFI::FocusTrigger::Click, DOM::RustFFI::ScrollIntoViewOnFocus::Yes, DOM::RustFFI::RequestedFocusVisibility::Unspecified);
        if (auto* input = as_if<HTML::HTMLInputElement>(*focus_candidate); input && was_focused_before)
            input->user_interacted_with_web_authentication_field();
        else if (auto* textarea = as_if<HTML::HTMLTextAreaElement>(*focus_candidate); textarea && was_focused_before)
            textarea->user_interacted_with_web_authentication_field();
    } else {
        // INTEROP: For clicks without a focusable target, focus the clicked document's viewport.
        DOM::RustFFI::rust_html_run_focusing_steps(&document, nullptr, DOM::RustFFI::FocusTrigger::Other, DOM::RustFFI::ScrollIntoViewOnFocus::Yes, DOM::RustFFI::RequestedFocusVisibility::Unspecified);
    }

    // https://html.spec.whatwg.org/multipage/interaction.html#sequential-focus-navigation-starting-point
    // The user agent may set it when the user indicates that it should be moved. For example, the user agent could set
    // it to the position of the user's click if the user clicks on the document contents.
    // INTEROP: Other engines move it to the node under a press that leaves the focus on the viewport, so that sequential
    //          navigation goes on from there. When an area has the focus, sequential navigation goes on from that area.
    // NB: The focus is checked after the focusing steps, since a blur handler may have focused another area.
    auto focused_area = document.focused_area();
    auto focus_is_on_viewport = !focused_area || is<DOM::Document>(*focused_area);
    document.move_sequential_focus_navigation_starting_point_to(focus_is_on_viewport ? editable_hit_node_before_focus : nullptr);

    return caret_position_for_mouse_selection(read, document, visual_viewport_position, editable_hit_node_before_focus, editing_host_before_focus);
}

Optional<Painting::CaretPosition> EventHandler::caret_position_for_mouse_selection(Layout::BegunRead const& read, DOM::Document& document, CSSPixelPoint visual_viewport_position, GC::Ptr<DOM::Node> editable_hit_node_before_focus, GC::Ptr<DOM::Node> editing_host_before_focus)
{
    // NB: Focusing may have invalidated layout.
    document.update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseDown);
    if (!has_committed_root_box())
        return {};

    // NB: Now we can do selection with a caret-position hit test. The pre-focus hit node is only preferred while it
    //     is still connected; focus handlers may have replaced it (e.g. an editor placeholder swapped for the real
    //     editing host), in which case the fresh hit test result points at the replacement.
    // NB: Text control padding belongs to the host element, while the selectable text lives in its user-agent shadow
    //     tree. Constrain the hit test to that text so padding clicks snap to its closest caret position.
    Optional<Painting::CaretPosition> caret_position;
    bool caret_is_in_focused_text_control = false;
    if (auto* text_control = as_if<HTML::FormAssociatedTextControlElement>(document.focused_area().ptr()); text_control && editable_hit_node_before_focus) {
        auto& text_control_element = text_control->text_control_to_html_element();
        if (text_control_element.is_shadow_including_inclusive_ancestor_of(*editable_hit_node_before_focus)) {
            if (auto selection_scope = text_control->mouse_selection_scope()) {
                caret_position = document.caret_position_from_point(read, visual_viewport_position, selection_scope);
                caret_is_in_focused_text_control = caret_position.has_value();
            }
        }
    }
    if (!caret_position.has_value())
        caret_position = document.caret_position_from_point(read, visual_viewport_position);
    // NB: A text control inside an editing host keeps the caret a press on it places in its own text.
    if (!caret_is_in_focused_text_control && editable_hit_node_before_focus && editable_hit_node_before_focus->is_connected() && editing_host_before_focus && should_use_caret_position_from_editable_hit_node(caret_position, *editable_hit_node_before_focus, *editing_host_before_focus)) {
        if (auto caret_position_from_hit_node = caret_position_from_editable_hit_node(read, *editable_hit_node_before_focus); caret_position_from_hit_node.has_value())
            caret_position = caret_position_from_hit_node;
    }
    if (!caret_position.has_value())
        return {};

    // INTEROP: A click outside an editing host that resolves to a position beside it, in content that is not editable,
    //          places no selection.
    if (caret_position->secondary_boundary.has_value()) {
        auto boundary = caret_position->boundary_point();
        auto secondary_boundary = caret_position->secondary_boundary->resolve(document);
        if (boundary.has_value() && secondary_boundary.has_value() && !boundary->node->is_editable_or_editing_host()) {
            auto* beside = boundary->node->child_at_index(min(boundary->offset, secondary_boundary->offset));
            if (beside && beside->is_editing_host())
                return {};
        }
    }

    return caret_position;
}

bool EventHandler::select_word_for_dictionary_lookup(CSSPixelPoint visual_viewport_position)
{
    auto document = m_navigable->active_document();
    if (!document)
        return false;

    Layout::ForcedReadScope read { *document };
    document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseDown);
    if (!has_committed_root_box())
        return false;

    auto result = target_for_mouse_position(visual_viewport_position);
    if (!result.has_value())
        return false;

    auto* target_layout_node = result->layout_node(read);
    if (!target_layout_node)
        return false;

    if (auto dispatch_result = dispatch_event_to_nested_navigable(*this, *target_layout_node, result->dom_node(), visual_viewport_position, nullptr, [](EventHandler& event_handler, CSSPixelPoint position) -> EventResult {
            return event_handler.select_word_for_dictionary_lookup(position) ? EventResult::Handled : EventResult::Dropped;
        });
        dispatch_result.has_value()) {
        return *dispatch_result == EventResult::Handled;
    }

    // NB: A button or file upload control has no words to look up, only labels.
    for (GC::Ptr<DOM::Node const> node = result->dom_node(); node; node = node->parent_or_shadow_host_node()) {
        if (auto const* input = as_if<HTML::HTMLInputElement>(*node); input && input->type_state() == HTML::HTMLInputElement::TypeAttributeState::FileUpload)
            return false;
    }
    if (is_inside_button(result->dom_node()))
        return false;

    return select_word_at_position(read, *document, visual_viewport_position);
}

static bool form_control_selection_contains_position(InputEventsTarget& target, Painting::CaretPosition const& caret_position)
{
    auto cell = target.as_cell();
    if (!is<DOM::Node>(*cell))
        return false;

    auto& node = as<DOM::Node>(*cell);
    auto const* form_control = as_if<HTML::FormAssociatedTextControlElement>(node);
    if (!form_control)
        return false;

    auto selection_start = form_control->selection_start();
    auto selection_end = form_control->selection_end();
    return selection_start != selection_end
        && caret_position.boundary.offset >= selection_start
        && caret_position.boundary.offset <= selection_end;
}

static bool selection_contains_position(DOM::Document& document, Painting::CaretPosition const& caret_position)
{
    auto boundary_node = caret_position.boundary_node();
    if (!boundary_node)
        return false;

    if (auto* target = document.active_input_events_target(boundary_node.ptr())) {
        if (form_control_selection_contains_position(*target, caret_position))
            return true;
    }

    auto selection = document.get_selection();
    if (!selection || selection->is_collapsed())
        return false;

    auto range = selection->range();
    if (!range)
        return false;

    auto contains_position = range->is_point_in_range(*boundary_node, caret_position.boundary.offset);
    if (contains_position.is_error())
        return false;

    return contains_position.value();
}

#if defined(AK_OS_MACOS)
void EventHandler::start_selection_from_preserved_mousedown(Layout::BegunRead const& read, DOM::Document& document)
{
    m_mousedown_preserved_selection = false;

    if (!m_mousedown_visual_viewport_position.has_value())
        return;

    auto caret_position = prepare_mouse_selection(document, *m_mousedown_visual_viewport_position);
    if (!caret_position.has_value())
        return;

    auto user_select = user_select_used_value_for_caret_position(read, *caret_position);
    if (user_select == CSS::UserSelect::None)
        return;

    if (!fire_selectstart_event(read, document, *m_mousedown_visual_viewport_position, caret_position, user_select))
        return;

    if (!initiate_character_selection(document, *caret_position, user_select, false))
        return;

    if (auto* caret_layout_node = caret_position->layout_node(read)) {
        if (auto container = AutoScrollHandler::find_scrollable_ancestor(*caret_layout_node))
            m_auto_scroll_handler = make<AutoScrollHandler>(m_navigable, *container);
    }
}

void EventHandler::finish_selection_from_preserved_mousedown(DOM::Document& document, CSSPixelPoint visual_viewport_position)
{
    m_mousedown_preserved_selection = false;

    if (!m_mousedown_visual_viewport_position.has_value() || *m_mousedown_visual_viewport_position != visual_viewport_position)
        return;

    Layout::ForcedReadScope read { document };
    document.update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseUp);
    if (!has_committed_root_box())
        return;

    auto caret_position = document.caret_position_from_point(read, visual_viewport_position);
    if (!caret_position.has_value())
        return;

    auto boundary_node = caret_position->boundary_node();
    if (!boundary_node)
        return;

    if (auto* target = document.active_input_events_target(boundary_node.ptr())) {
        target->set_selection_anchor(*boundary_node, caret_position->boundary.offset, caret_position->affinity);
    } else if (auto selection = document.get_selection()) {
        selection->remove_all_ranges();
        document.set_needs_repaint(Badge<EventHandler> {}, InvalidateDisplayList::PaintCommands);
    }
}
#endif

void EventHandler::run_activation_behavior(DOM::Node const& node, unsigned button, unsigned modifiers)
{
    if (auto const* link = node.enclosing_link_element()) {
        GC::Ref<DOM::Document> document = *m_navigable->active_document();
        auto href = link->hyperlink_href();

        if (auto url = document->encoding_parse_url(href); url.has_value()) {
            // The UI process opens the link in a new tab, but navigates to it from this document — as following it
            // would, so the request carries the page's origin and referrer.
            auto const& element = *link;
            auto navigation = [&] {
                return HTML::prepare_navigation_from_document(*document, url.release_value(), element.hyperlink_referrer_policy());
            };
            if (button == UIEvents::MouseButton::Primary && (modifiers & UIEvents::Mod_PlatformCtrl) != 0) {
                m_navigable->page().client().page_did_click_link(navigation(), link->get_attribute_value(HTML::AttributeNames::target).to_byte_string(), modifiers);
            } else if (button == UIEvents::MouseButton::Middle) {
                m_navigable->page().client().page_did_middle_click_link(navigation(), link->get_attribute_value(HTML::AttributeNames::target).to_byte_string(), modifiers);
            }
        }
    }
}

static bool range_contains_viewport_position(DOM::Range& range, CSSPixelPoint viewport_position)
{
    return DOM::RustFFI::rust_dom_range_client_rects_contain_point(&range, viewport_position.x().to_double(), viewport_position.y().to_double());
}

static bool node_or_ancestor_listens_for_contextmenu(DOM::Node const& node)
{
    for (auto const* current = &node; current; current = current->parent_or_shadow_host()) {
        if (current->has_event_listener(UIEvents::EventNames::contextmenu))
            return true;
    }
    return false;
}

// Media and editable content have menus of their own, which an image below them must not replace.
static bool has_own_context_menu(DOM::Node const& node)
{
    return is<HTML::HTMLMediaElement>(node) || is<HTML::FormAssociatedTextControlElement>(node) || node.is_editable_or_editing_host();
}

// NB: A background image is not taken to hide anything, as we can't cheaply tell whether it is opaque, and overlays
//     often draw a transparent one, such as a play icon.
static bool box_hides_what_is_below_it(Layout::NodeWithStyle const& box)
{
    return box.opacity() == 1 && box.background_color().alpha() == 255;
}

// Sites often cover an image with a transparent layer, or a caption, so the topmost box at a position may not be what
// the user is pointing at. This looks through such layers for an image, but stops at one that hides what is below it,
// and at one whose page may be handling context menus itself.
static HTML::HTMLImageElement* image_beneath_overlays(Layout::BegunRead const& read, DOM::Document& document, CSSPixelPoint position)
{
    HTML::HTMLImageElement* image = nullptr;
    (void)document.hit_test_all(read, position, [&](Painting::HitTestResult result) {
        auto* layout_node = result.layout_node(read);
        if (!layout_node)
            return TraversalDecision::Continue;
        // NB: A pseudo-element's box has no DOM node, but it can hide what is below it all the same.
        if (auto* node = layout_node->dom_node()) {
            if (node_or_ancestor_listens_for_contextmenu(*node) || has_own_context_menu(*node) || is<HTML::HTMLCanvasElement>(*node) || is<HTML::NavigableContainer>(*node))
                return TraversalDecision::Break;
            if (auto* image_element = as_if<HTML::HTMLImageElement>(*node); image_element && !image_element->current_src().is_empty()) {
                image = image_element;
                return TraversalDecision::Break;
            }
        }
        if (auto const* box = as_if<Layout::NodeWithStyle>(*layout_node); box && box_hides_what_is_below_it(*box))
            return TraversalDecision::Break;
        return TraversalDecision::Continue;
    });
    return image;
}

// https://w3c.github.io/pointerevents/#maybe-show-context-menu
void EventHandler::maybe_show_context_menu(GC::Ref<DOM::Node> node, MouseEventCoordinates const& coordinates, CSSPixelPoint screen_position, CSSPixelPoint viewport_position, unsigned buttons, unsigned modifiers)
{
    // AD-HOC: Allow the user to bypass custom context menus by holding shift, like Firefox.
    if ((modifiers & UIEvents::Mod_Shift) == 0) {
        // 1. Let menuevent = create a PointerEvent with "contextmenu", target
        // 2. If native is valid, then set MouseEvent attributes from native.
        auto menuevent = UIEvents::create_pointer_event_from_platform_event(HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*node)), m_navigable->active_window_proxy(), UIEvents::EventNames::contextmenu, screen_position, coordinates.page_offset, coordinates.viewport_position, coordinates.offset, {}, UIEvents::MouseButton::Secondary, buttons, modifiers);

        // 3. Let result = dispatch menuevent at target.
        bool result = node->dispatch_event(menuevent);

        // 4. If result is true, then show the UA context menu.
        if (!result)
            return;
    }

    // AD-HOC: The context menu will consume our mouseup on macOS, and it seems that Chromium allows the mouseup to be
    //         eaten by the context menu. Doing this prevents us from ignoring the cursor leaving the window when the
    //         context menu is open.
    clear_mousedown_tracking();

    show_context_menu(node, viewport_position, modifiers, coordinates);
}

void EventHandler::show_context_menu(GC::Ref<DOM::Node> target, CSSPixelPoint viewport_position, unsigned modifiers, Optional<MouseEventCoordinates const&> mouse_coordinates)
{
    auto document = m_navigable->active_document();
    if (!document)
        return;

    // NB: Event dispatches above may have run JS that invalidated layout.
    Layout::ForcedReadScope read { *document };
    document->update_layout(DOM::UpdateLayoutReason::EventHandlerShowContextMenu);

    auto context_menu_node = target;

    if (mouse_coordinates.has_value()) {
        // AD-HOC: Retarget the user-agent context menu now that layout has potentially changed.
        //
        //         We also prioritize the layout node's DOM node. This gives us the parent of a text fragment instead of
        //         the containing block. It also gives us the <img> element instead of an associated <map> element that
        //         other events target, matching how Chromium and WebKit behave.
        //
        //         Firefox does not do this retargeting, and also opts not to target an <img> element when the cursor is
        //         above a <map> element.
        auto hit = document->hit_test(read, mouse_coordinates->visual_viewport_position);
        if (!hit.has_value())
            return;
        auto* hit_layout_node = hit->layout_node(read);
        if (!hit_layout_node)
            return;
        target = *hit->dom_node();
        context_menu_node = target;
        if (auto* dom_node = hit_layout_node->dom_node())
            context_menu_node = *dom_node;
        else if (!is<DOM::Element>(*target)) {
            if (auto* parent_element = target->parent_or_shadow_host_element())
                context_menu_node = *parent_element;
        }
    }

    auto local_root_id = m_navigable->local_root()->id();
    auto page_viewport_position = m_navigable->to_page_position(viewport_position);
    auto selected_range_at_context_menu_position = [&]() -> GC::Ptr<DOM::Range> {
        auto selection = document->get_selection();
        if (!selection || selection->is_collapsed())
            return nullptr;

        auto range = selection->range();
        if (!range || (mouse_coordinates.has_value() && !range_contains_viewport_position(*range, mouse_coordinates->viewport_position)))
            return nullptr;
        return range;
    };
    auto selected_text_range_at_context_menu_position = [&]() -> GC::Ptr<DOM::Range> {
        if (!m_navigable->is_top_level_traversable())
            return nullptr;

        auto range = selected_range_at_context_menu_position();
        if (!range || !document->selection_is_eligible_for_text_fragment_generation(*range))
            return nullptr;
        return range->clone_range();
    };

    // AD-HOC: Skip up the tree to the first ancestor that is not a UA shadow DOM node, and use its context menu.
    //         Media elements' controls' shadow DOM nodes should not have their own context menu, but rather
    //         activate their parent media element's menu.
    while (auto shadow_root = context_menu_node->containing_shadow_root()) {
        if (!shadow_root->is_user_agent_internal())
            break;
        VERIFY(shadow_root->host() != nullptr);
        context_menu_node = *shadow_root->host();
    }

    auto const* link = target->enclosing_link_element();
    Optional<URL::URL> link_url;
    if (link)
        link_url = document->encoding_parse_url(link->hyperlink_href());

    // NB: An image without a source has nothing for the image menu to act on.
    auto* image_element = as_if<HTML::HTMLImageElement>(*context_menu_node);
    if (image_element && image_element->current_src().is_empty())
        image_element = nullptr;
    // NB: Selected text keeps its menu too, wherever it is and whatever it spans.
    if (mouse_coordinates.has_value() && !image_element && !has_own_context_menu(*context_menu_node) && !selected_range_at_context_menu_position())
        image_element = image_beneath_overlays(read, *document, mouse_coordinates->visual_viewport_position);

    Optional<URL::URL> image_url;
    if (image_element)
        image_url = image_element->document().encoding_parse_url(image_element->current_src());

    if (image_url.has_value()) {
        bool image_can_be_copied = image_element->decoded_image_data() != nullptr;

        // NB: An image inside a link, or under an image map's link, offers both the image and the link.
        Optional<HTML::PreparedNavigationDescriptor> link_navigation;
        if (link_url.has_value())
            link_navigation = HTML::prepare_navigation_from_document(*document, *link_url, link->hyperlink_referrer_policy());

        Optional<String> image_mime_type;
        if (auto request = image_element->current_shared_resource_request())
            image_mime_type = request->image_mime_type();

        auto navigation = HTML::prepare_navigation_from_document(image_element->document(), image_url.release_value(), ReferrerPolicy::ReferrerPolicy::EmptyString);
        m_navigable->page().record_context_menu_request({}, { .kind = Page::ContextMenuRequest::Kind::Image, .target = *image_element, .position = page_viewport_position, .link_url = move(link_url), .image_mime_type = image_mime_type });
        m_navigable->page().did_request_image_context_menu(image_element->unique_id());
        m_navigable->page().client().page_did_request_image_context_menu(local_root_id, page_viewport_position, move(navigation), "", modifiers, image_can_be_copied, move(link_navigation), move(image_mime_type));
    } else if (link) {
        // A selected range is only offered when the click lands within it.
        if (mouse_coordinates.has_value())
            (void)select_context_menu_text(read, *document, *mouse_coordinates, link);
        if (link_url.has_value()) {
            auto const& element = *link;
            auto navigation = HTML::prepare_navigation_from_document(*document, link_url.release_value(), element.hyperlink_referrer_policy());
            m_navigable->page().record_context_menu_request({}, { .kind = Page::ContextMenuRequest::Kind::Link, .target = const_cast<DOM::Element&>(element), .position = page_viewport_position });
            m_navigable->page().client().page_did_request_link_context_menu(local_root_id, page_viewport_position, move(navigation), link->get_attribute_value(HTML::AttributeNames::target).to_byte_string(), modifiers, selected_text_range_at_context_menu_position());
        }
    } else if (is<HTML::HTMLMediaElement>(*context_menu_node)) {
        auto& media_element = as<HTML::HTMLMediaElement>(*context_menu_node);
        auto* video_element = as_if<HTML::HTMLVideoElement>(*context_menu_node);
        auto is_video = video_element != nullptr;

        // A media element without a source, or one whose source does not resolve against the document's base
        // URL, has no URL to open or copy.
        Optional<URL::URL> media_url;
        if (auto const& current_src = media_element.current_src(); !current_src.is_empty())
            media_url = media_element.document().encoding_parse_url(current_src);

        Page::MediaContextMenu menu {
            .media_url = move(media_url),
            .is_video = is_video,
            .is_playing = media_element.potentially_playing(),
            .is_muted = media_element.muted(),
            .has_user_agent_controls = media_element.has_attribute(HTML::AttributeNames::controls),
            .is_looping = media_element.has_attribute(HTML::AttributeNames::loop),
            .is_showing_statistics = media_element.is_showing_statistics(),
            .is_fullscreen = is_video && media_element.is_fullscreen_element(),
            .is_picture_in_picture = media_element.is_picture_in_picture_element(),
            .can_enter_picture_in_picture = is_video && video_element->can_enter_picture_in_picture(),
            .playback_rate = {},
        };
        if (media_element.can_change_playback_rate())
            menu.playback_rate = media_element.playback_rate();

        auto navigation = menu.media_url.map([&](auto const& url) {
            return HTML::prepare_navigation_from_document(media_element.document(), url, ReferrerPolicy::ReferrerPolicy::EmptyString);
        });
        m_navigable->page().record_context_menu_request({}, { .kind = Page::ContextMenuRequest::Kind::Media, .target = media_element, .position = page_viewport_position, .media = menu });
        m_navigable->page().did_request_media_context_menu(media_element.unique_id(), local_root_id, page_viewport_position, "", modifiers, menu, move(navigation));
    } else {
        Optional<Editing::ContextMenuMisspelling> misspelling;
        if (mouse_coordinates.has_value()) {
            misspelling = select_context_menu_misspelling(read, *document, *mouse_coordinates);
            if (!misspelling.has_value())
                select_context_menu_text(read, *document, *mouse_coordinates);
        }
        Optional<Utf16String> misspelled_word;
        if (misspelling.has_value())
            misspelled_word = misspelling->word;
        m_navigable->page().record_context_menu_misspelling({}, move(misspelling));

        auto for_input_events_target = document->active_input_events_target() ? ContextMenuForInputEventsTarget::Yes : ContextMenuForInputEventsTarget::No;
        m_navigable->page().record_context_menu_request({}, { .kind = Page::ContextMenuRequest::Kind::Page, .target = context_menu_node, .position = page_viewport_position });
        m_navigable->page().client().page_did_request_context_menu(local_root_id, page_viewport_position, for_input_events_target, move(misspelled_word), selected_text_range_at_context_menu_position());
    }
}

void EventHandler::show_keyboard_context_menu(DOM::Document& document, unsigned modifiers)
{
    auto* element = as_if<DOM::Element>(document.focused_area().ptr());
    if (!element)
        element = document.body();
    if (!element)
        element = document.document_element();
    if (!element)
        return;

    // https://w3c.github.io/pointerevents/#maybe-show-context-menu
    if (!HTML::HTMLElement::fire_a_synthetic_pointer_event(UIEvents::EventNames::contextmenu, *element, HTML::HTMLElement::NotTrusted::No, modifiers))
        return;
    if (!element->is_connected() || &element->document() != &document || m_navigable->active_document().ptr() != &document || !document.is_fully_active())
        return;

    auto const& visual_viewport = *document.visual_viewport();
    auto position = visual_viewport.offset();

    if (document.focused_area().ptr() == element) {
        CSSPixelSize viewport_size {
            CSSPixels::nearest_value_for(visual_viewport.width()),
            CSSPixels::nearest_value_for(visual_viewport.height()),
        };

        CSSPixelRect viewport_rect { position, viewport_size };

        CSSPixelRect element_rect;
        DOM::RustFFI::rust_dom_element_bounding_client_rect(element, &element_rect);
        if (auto visible_element_rect = element_rect.intersected(viewport_rect); !visible_element_rect.is_empty())
            position = visible_element_rect.bottom_left();
    }

    show_context_menu(*element, position, modifiers);
}

static bool is_middle_click_paste_target(DOM::Node const& node)
{
    // NB: A disabled input or textarea takes no paste, not even into the editable text inside it.
    auto const* text_control = node.find_in_shadow_including_ancestry([](DOM::Node const& node) {
        return is<HTML::HTMLInputElement>(node) || is<HTML::HTMLTextAreaElement>(node);
    });
    if (text_control && as<DOM::Element>(*text_control).is_disabled_form_control())
        return false;

    if (node.is_editable_or_editing_host())
        return true;

    return node.find_in_shadow_including_ancestry([](DOM::Node const& node) {
        if (auto const* input_element = as_if<HTML::HTMLInputElement>(node))
            return input_element->has_selectable_text();
        return is<HTML::HTMLTextAreaElement>(node);
    }) != nullptr;
}

static Painting::BoundaryIdentity choose_caret_boundary_for_selection_focus(DOM::Document& document, Painting::CaretPosition const& caret_position, DOM::BoundaryPoint anchor)
{
    // Atomic and replaced boxes expose both DOM edges as possible caret positions. When extending a selection,
    // use the edge that keeps the new focus on the side of the box away from the existing anchor.
    if (!caret_position.secondary_boundary.has_value())
        return caret_position.boundary;

    auto primary_boundary = caret_position.boundary.resolve(document);
    auto secondary_boundary = caret_position.secondary_boundary->resolve(document);
    if (!primary_boundary.has_value() || !secondary_boundary.has_value())
        return caret_position.boundary;
    if (&anchor.node->shadow_including_root() != &primary_boundary->node->shadow_including_root()
        || &anchor.node->shadow_including_root() != &secondary_boundary->node->shadow_including_root())
        return caret_position.boundary;

    auto anchor_to_primary = DOM::position_of_boundary_point_relative_to_other_boundary_point(anchor, *primary_boundary);
    auto anchor_to_secondary = DOM::position_of_boundary_point_relative_to_other_boundary_point(anchor, *secondary_boundary);
    auto primary_to_secondary = DOM::position_of_boundary_point_relative_to_other_boundary_point(*primary_boundary, *secondary_boundary);

    if (anchor_to_primary == DOM::RelativeBoundaryPointPosition::Before && anchor_to_secondary == DOM::RelativeBoundaryPointPosition::Before)
        return primary_to_secondary == DOM::RelativeBoundaryPointPosition::Before ? *caret_position.secondary_boundary : caret_position.boundary;

    if (anchor_to_primary == DOM::RelativeBoundaryPointPosition::After && anchor_to_secondary == DOM::RelativeBoundaryPointPosition::After)
        return primary_to_secondary == DOM::RelativeBoundaryPointPosition::Before ? caret_position.boundary : *caret_position.secondary_boundary;

    return caret_position.boundary;
}

bool EventHandler::maybe_request_paste_for_middle_click(Layout::BegunRead const& read, DOM::Document& document, CSSPixelPoint visual_viewport_position)
{
    auto& page = m_navigable->page();
    if (!page.enable_primary_paste())
        return false;

    auto caret_position = document.caret_position_from_point(read, visual_viewport_position);
    if (!caret_position.has_value())
        return false;

    auto hit_node = caret_position->boundary_node();
    if (!hit_node || !is_middle_click_paste_target(*hit_node))
        return false;

    if (auto focus_candidate = focus_candidate_for_position(read, visual_viewport_position))
        DOM::RustFFI::rust_html_run_focusing_steps(focus_candidate.ptr(), nullptr, DOM::RustFFI::FocusTrigger::Click, DOM::RustFFI::ScrollIntoViewOnFocus::Yes, DOM::RustFFI::RequestedFocusVisibility::Unspecified);
    else if (auto editing_host = hit_node->editing_host())
        DOM::RustFFI::rust_html_run_focusing_steps(editing_host.ptr(), nullptr, DOM::RustFFI::FocusTrigger::Click, DOM::RustFFI::ScrollIntoViewOnFocus::Yes, DOM::RustFFI::RequestedFocusVisibility::Unspecified);

    auto* target = document.active_input_events_target(hit_node.ptr());
    if (!target)
        return false;

    target->set_selection_anchor(*hit_node, caret_position->boundary.offset);
    page.client().page_did_request_primary_paste();
    return true;
}

// https://drafts.csswg.org/css-ui/#propdef-user-select
static void set_user_selection(GC::Ptr<DOM::Node> anchor_node, size_t anchor_offset, GC::Ptr<DOM::Node> focus_node, size_t focus_offset, GC::Ptr<Selection::Selection> selection, CSS::UserSelect user_select)
{
    auto move_focus_before_node = [&](GC::Ref<DOM::Node> node) -> bool {
        if (!node->parent())
            return false;
        focus_node = *node->parent();
        focus_offset = node->index();
        return true;
    };

    auto move_focus_after_node = [&](GC::Ref<DOM::Node> node) -> bool {
        if (!node->parent())
            return false;
        focus_node = *node->parent();
        focus_offset = node->index() + 1;
        return true;
    };

    // https://drafts.csswg.org/css-ui/#valdef-user-select-contain
    // NB: This is clamping the focus node to any node with user-select: contain that stands between it and the anchor node.
    if (focus_node != anchor_node) {
        // UAs must not allow a selection which is started in this element to be extended outside of this element.
        auto potential_contain_node = anchor_node;

        // NB: The way we do this is searching up the tree from the anchor, to find 'this element', i.e. its nearest
        //     contain ancestor. We stop the search early when we reach an element that contains both the anchor and the
        //     focus node, as this means they are inside the same contain element, or not in a contain element at all.
        //     This takes care of the "selection trying to escape from a contain" case.
        while (
            (!potential_contain_node->is_element() || potential_contain_node->user_select_used_value() != CSS::UserSelect::Contain) && potential_contain_node->parent() && !potential_contain_node->is_inclusive_ancestor_of(*focus_node)) {
            potential_contain_node = potential_contain_node->parent();
        }

        if (
            potential_contain_node->is_element() && potential_contain_node->user_select_used_value() == CSS::UserSelect::Contain && !potential_contain_node->is_inclusive_ancestor_of(*focus_node)) {
            if (focus_node->is_before(*potential_contain_node)) {
                focus_offset = 0;
            } else {
                focus_offset = potential_contain_node->length();
            }
            focus_node = potential_contain_node;
            // NB: Prevents this from being handled again further down
            user_select = CSS::UserSelect::Contain;
        } else {
            // A selection started outside of this element must not end in this element. If the user attempts to create
            // such a selection, the UA must instead end the selection range at the element boundary.

            // NB: This branch takes care of the "selection trying to intrude into a contain" case. This is done by
            //     searching up the tree from the focus node, to see if there is a contain element between it and the
            //     common ancestor that also includes the anchor. We stop once reaching target_node, which is the common
            //     ancestor identified in step 1. If target_node wasn't a common ancestor, we would not be here.
            auto target_node = potential_contain_node;
            potential_contain_node = focus_node;
            while (
                (!potential_contain_node->is_element() || potential_contain_node->user_select_used_value() != CSS::UserSelect::Contain) && potential_contain_node->parent() && potential_contain_node != target_node) {
                potential_contain_node = potential_contain_node->parent();
            }
            if (
                potential_contain_node->is_element() && potential_contain_node->user_select_used_value() == CSS::UserSelect::Contain && !potential_contain_node->is_inclusive_ancestor_of(*anchor_node)) {
                if (potential_contain_node->is_before(*anchor_node)) {
                    if (!move_focus_after_node(*potential_contain_node))
                        return;
                } else {
                    if (!move_focus_before_node(*potential_contain_node))
                        return;
                }
                // NB: Prevents this from being handled again further down
                user_select = CSS::UserSelect::Contain;
            }
        }
    }

    switch (user_select) {
    case CSS::UserSelect::None:
        // https://drafts.csswg.org/css-ui/#valdef-user-select-none

        // The UA must not allow selections to be started in this element.
        if (anchor_node == focus_node) {
            return;
        }

        // A selection started outside of this element must not end in this element. If the user attempts to create such
        // a selection, the UA must instead end the selection range at the element boundary.
        while (focus_node->parent() && focus_node->parent()->user_select_used_value() == CSS::UserSelect::None) {
            focus_node = focus_node->parent();
        }
        if (focus_node->is_before(*anchor_node)) {
            auto none_element = focus_node;
            if (!move_focus_after_node(*none_element))
                return;
        } else {
            if (!move_focus_before_node(*focus_node))
                return;
        }
        break;
    case CSS::UserSelect::All:
        // https://drafts.csswg.org/css-ui/#valdef-user-select-all

        // The content of the element must be selected atomically: If a selection would contain part of the element,
        // then the selection must contain the entire element including all its descendants. If the element is selected
        // and the used value of 'user-select' on its parent is 'all', then the parent must be included in the selection,
        // recursively.
        while (focus_node->parent() && focus_node->parent()->user_select_used_value() == CSS::UserSelect::All) {
            if (anchor_node == focus_node) {
                anchor_node = focus_node->parent();
            }
            focus_node = focus_node->parent();
        }

        if (focus_node == anchor_node) {
            if (anchor_offset > focus_offset) {
                anchor_offset = focus_node->length();
                focus_offset = 0;
            } else {
                anchor_offset = 0;
                focus_offset = focus_node->length();
            }
        } else if (focus_node->is_before(*anchor_node)) {
            focus_offset = 0;
        } else {
            focus_offset = focus_node->length();
        }
        break;
    case CSS::UserSelect::Contain:
        // NB: This is handled at the start of this function
        break;
    case CSS::UserSelect::Text:
        // https://drafts.csswg.org/css-ui/#valdef-user-select-text
        // The element imposes no constraint on the selection.
        break;
    case CSS::UserSelect::Auto:
        VERIFY_NOT_REACHED();
        break;
    }

    (void)selection->set_base_and_extent(*anchor_node, anchor_offset, *focus_node, focus_offset);
}

bool EventHandler::initiate_character_selection(DOM::Document& document, Painting::CaretPosition const& caret_position, CSS::UserSelect user_select, bool shift_held)
{
    auto hit_node = caret_position.boundary_node();
    if (!hit_node)
        return false;

    size_t index = caret_position.boundary.offset;
    if (InputEventsTarget* active_target = document.active_input_events_target(hit_node.ptr())) {
        m_mouse_selection_target = active_target;

        if (shift_held)
            active_target->set_selection_focus(*hit_node, index, caret_position.affinity);
        else
            active_target->set_selection_anchor(*hit_node, index, caret_position.affinity);
    } else {
        m_mouse_selection_target = nullptr;

        if (auto selection = document.get_selection()) {
            if (auto anchor_node = selection->anchor_node(); anchor_node && shift_held)
                set_user_selection(*anchor_node, selection->anchor_offset(), *hit_node, index, selection, user_select);
            else
                set_user_selection(*hit_node, index, *hit_node, index, selection, user_select);
        }
    }

    m_selection_mode = SelectionMode::Character;
    return true;
}

// A right-click on a misspelled word selects exactly the misspelling, so the menu's guesses replace just that.
Optional<Editing::ContextMenuMisspelling> EventHandler::select_context_menu_misspelling(Layout::BegunRead const& read, DOM::Document& document, MouseEventCoordinates const& coordinates)
{
    if (!document.has_spelling_markers())
        return {};
    auto caret_position = document.caret_position_from_point(read, coordinates.visual_viewport_position);
    if (!caret_position.has_value())
        return {};
    auto* text = as_if<DOM::Text>(caret_position->boundary_node().ptr());
    if (!text)
        return {};
    auto marker = document.spelling_markers().marker_containing(*text, caret_position->boundary.offset);
    if (!marker.has_value() || !range_contains_viewport_position(DOM::Range::create(*text, marker->start, *text, marker->end), coordinates.viewport_position))
        return {};

    // A field that didn't take focus has nowhere for a guess to go.
    auto* target = document.active_input_events_target(text);
    if (!target)
        return {};
    target->set_selection_anchor(*text, marker->start);
    target->set_selection_focus(*text, marker->end);
    stop_updating_selection();

    auto word = Utf16String::from_utf16(text->data().utf16_view().substring_view(marker->start, marker->end - marker->start));
    return Editing::ContextMenuMisspelling { *text, marker->start, marker->end, move(word) };
}

// The word at `offset` in `hit_node`, whose layout node is `layout_text_node`. A word runs on through inline elements
// into the text of other text nodes, as in super<span>cali</span>fragilistic.
struct WordBoundaries {
    GC::Ref<DOM::Text> start_node;
    size_t start_offset;
    GC::Ref<DOM::Text> end_node;
    size_t end_offset;
};

static WordBoundaries word_boundaries_at(DOM::Document& document, DOM::Text& hit_node, Layout::TextNode const& layout_text_node, size_t offset)
{
    Layout::RustFFI::FfiDomTextRange range {};
    if (Layout::RustFFI::layout_text_inline_word_range(layout_text_node.document_host(), Layout::Node::slot_id(&layout_text_node), offset, &range)) {
        auto text_node = [&](u32 identity) {
            return as_if<DOM::Text>(document.style_computer().node_for_style_node(CSS::StyleNodeID { identity }).ptr());
        };
        auto* start = text_node(range.start_text_node);
        auto* end = text_node(range.end_text_node);
        if (start && end && &start->root() == &end->root() && start->is_connected() && end->is_connected()
            && range.start_offset <= start->length() && range.end_offset <= end->length() && end->is_following(*start))
            return { *start, range.start_offset, *end, range.end_offset };
    }
    auto word_range = layout_text_node.word_range_at(offset);
    return { hit_node, word_range.start, hit_node, word_range.start + word_range.length };
}

bool EventHandler::initiate_word_selection(Layout::BegunRead const& read, DOM::Document& document, Painting::CaretPosition const& caret_position, CSS::UserSelect user_select)
{
    auto* boundary_node = as_if<DOM::Text>(caret_position.boundary_node().ptr());
    if (!boundary_node)
        return false;

    auto& hit_node = *boundary_node;
    auto hit_index = caret_position.boundary.offset;
    auto const* hit_layout_text_node = as_if<Layout::TextNode>(caret_position.boundary_layout_node(read));
    if (!hit_layout_text_node)
        return false;

    auto word = word_boundaries_at(document, hit_node, *hit_layout_text_node, hit_index);

    m_selection_mode = SelectionMode::Word;
    m_selection_origin = DOM::Range::create(word.start_node, word.start_offset, word.end_node, word.end_offset);

    if (auto* target = document.active_input_events_target(&hit_node)) {
        m_mouse_selection_target = target;
        target->set_selection_anchor(word.start_node, word.start_offset);
        target->set_selection_focus(word.end_node, word.end_offset);
    } else if (auto selection = document.get_selection()) {
        m_mouse_selection_target = nullptr;
        set_user_selection(word.start_node, word.start_offset, word.end_node, word.end_offset, selection, user_select);
    }

    m_selection_mode = SelectionMode::Word;
    return true;
}

bool EventHandler::select_word_at_position(Layout::BegunRead const& read, DOM::Document& document, CSSPixelPoint visual_viewport_position)
{
    auto caret_position = prepare_mouse_selection(document, visual_viewport_position);
    if (!caret_position.has_value())
        return false;

    if (selection_contains_position(document, *caret_position))
        return true;

    auto user_select = user_select_used_value_for_caret_position(read, *caret_position);
    if (user_select == CSS::UserSelect::None)
        return false;

    if (!fire_selectstart_event(read, document, visual_viewport_position, caret_position, user_select))
        return false;

    // NB: The caret position is merely the boundary closest to the pointer. Over the right half of a word's last
    //     character, that is the end of the word, where the space after it starts. So select the word that ends there
    //     if the pointer is on it.
    auto word_position = *caret_position;
    auto* text = as_if<DOM::Text>(word_position.boundary_node().ptr());
    auto const* layout_text_node = as_if<Layout::TextNode>(word_position.boundary_layout_node(read));
    if (text && layout_text_node && word_position.boundary.offset > 0) {
        auto viewport_position = document.visual_viewport()->map_to_layout_viewport(visual_viewport_position);
        auto word_contains_pointer = [&](size_t offset) {
            auto word = word_boundaries_at(document, *text, *layout_text_node, offset);
            auto range = DOM::Range::create(word.start_node, word.start_offset, word.end_node, word.end_offset);
            return range_contains_viewport_position(*range, viewport_position);
        };
        if (!word_contains_pointer(word_position.boundary.offset) && word_contains_pointer(word_position.boundary.offset - 1))
            --word_position.boundary.offset;
    }

    if (initiate_word_selection(read, document, word_position, user_select)) {
        stop_updating_selection();
        return true;
    }
    return false;
}

static size_t find_line_start(Utf16View const& view, size_t offset)
{
    while (offset != 0 && view.code_unit_at(offset - 1) != '\n')
        --offset;
    return offset;
}

static size_t find_line_end(Utf16View const& view, size_t offset)
{
    auto length = view.length_in_code_units();
    while (offset < length && view.code_unit_at(offset) != '\n')
        ++offset;
    return offset;
}

bool EventHandler::initiate_paragraph_selection(DOM::Document& document, Painting::CaretPosition const& caret_position, CSS::UserSelect user_select)
{
    auto* boundary_node = as_if<DOM::Text>(caret_position.boundary_node().ptr());
    if (!boundary_node)
        return false;

    auto& hit_node = *boundary_node;
    size_t hit_index = caret_position.boundary.offset;

    // For input/textarea elements, select the current line (delimited by newlines).
    if (auto* target = document.active_input_events_target(&hit_node)) {
        auto text = hit_node.data().utf16_view();
        auto line_start = find_line_start(text, hit_index);
        auto line_end = find_line_end(text, hit_index);

        m_selection_mode = SelectionMode::Paragraph;
        m_selection_origin = DOM::Range::create(hit_node, line_start, hit_node, line_end);
        m_mouse_selection_target = target;
        target->set_selection_anchor(hit_node, line_start);
        target->set_selection_focus(hit_node, line_end);
    } else if (auto selection = document.get_selection()) {
        // For regular content, find paragraph boundaries within the containing block.
        m_selection_origin = as<DOM::Range>(*DOM::RustFFI::rust_editing_paragraph_range_containing(&hit_node, hit_index));

        m_selection_mode = SelectionMode::Paragraph;
        m_mouse_selection_target = nullptr;

        set_user_selection(m_selection_origin->start_container(), m_selection_origin->start_offset(), *m_selection_origin->end_container(), m_selection_origin->end_offset(), selection, user_select);
    }

    m_selection_mode = SelectionMode::Paragraph;
    return true;
}

static constexpr bool context_menu_press_selects_text()
{
#if defined(AK_OS_MACOS)
    return true;
#else
    return false;
#endif
}

bool EventHandler::select_context_menu_text(Layout::BegunRead const& read, DOM::Document& document, MouseEventCoordinates const& coordinates, DOM::Element const* link)
{
    if (!context_menu_press_selects_text())
        return false;

    auto caret_position = document.caret_position_from_point(read, coordinates.visual_viewport_position);
    if (!caret_position.has_value() || selection_contains_position(document, *caret_position))
        return false;

    auto user_select = user_select_used_value_for_caret_position(read, *caret_position);
    auto* hit_node = as_if<DOM::Text>(caret_position->boundary_node().ptr());
    auto const* hit_layout_text_node = as_if<Layout::TextNode>(caret_position->boundary_layout_node(read));
    if (user_select == CSS::UserSelect::None || !hit_node || !hit_layout_text_node)
        return false;

    // A link's text selects the whole link, unless the link is editable. Text that reaches the link through a shadow tree
    // is not among the link's descendants, so it selects as a word.
    GC::Ptr<DOM::Element> link_element = const_cast<DOM::Element*>(link);
    if (link_element && hit_node->is_descendant_of(*link_element) && !hit_node->is_editable_or_editing_host()) {
        if (!range_contains_viewport_position(DOM::Range::create(*hit_node, 0, *hit_node, hit_node->length()), coordinates.viewport_position))
            return false;

        if (!dispatch_selectstart_event(document, *hit_node) || !hit_node->is_descendant_of(*link_element))
            return false;

        if (auto selection = document.get_selection())
            set_user_selection(link_element, 0, link_element, link_element->child_count(), selection, user_select);
        stop_updating_selection();
        return true;
    }

    // The caret position is merely the boundary closest to the pointer, so only select text if the pointer is on it,
    // which can also be the word ending at that boundary.
    auto range = context_menu_url_token_range(*hit_node, caret_position->boundary.offset);
    if (!range) {
        for (auto offset : { caret_position->boundary.offset, max(caret_position->boundary.offset, 1u) - 1 }) {
            auto word_range = hit_layout_text_node->word_range_at(offset);
            range = DOM::Range::create(*hit_node, word_range.start, *hit_node, word_range.start + word_range.length);
            if (range_contains_viewport_position(*range, coordinates.viewport_position))
                break;
        }
    }
    if (all_of(range->to_string(), Unicode::code_point_has_white_space_property) || !range_contains_viewport_position(*range, coordinates.viewport_position))
        return false;

    // NB: The range follows what a listener changes, unless the listener takes the text away.
    if (!dispatch_selectstart_event(document, *hit_node) || range->start_container().ptr() != hit_node || range->end_container().ptr() != hit_node)
        return false;

    if (auto* target = document.active_input_events_target(hit_node)) {
        target->set_selection_anchor(*hit_node, range->start_offset());
        target->set_selection_focus(*hit_node, range->end_offset());
    } else if (auto selection = document.get_selection()) {
        set_user_selection(hit_node, range->start_offset(), hit_node, range->end_offset(), selection, user_select);
    }
    stop_updating_selection();
    return true;
}

GC::Ptr<DOM::Range> EventHandler::context_menu_url_token_range(DOM::Text& hit_node, size_t offset)
{
    if (hit_node.is_password_input())
        return {};

    auto const& text = hit_node.data();
    auto length = text.length_in_code_units();
    auto hit_index = min(offset, length);

    auto is_url_code_unit = [](char16_t code_unit) {
        if (code_unit > 0x7f)
            return false;
        if (is_ascii_space(code_unit))
            return false;
        return !first_is_one_of(code_unit, '"', '\'', '`', '<', '>');
    };

    auto is_url_leading_punctuation = [](char16_t code_unit) {
        return first_is_one_of(code_unit, '"', '\'', '`', '(', '[', '{', '<');
    };

    auto is_url_trailing_punctuation = [](char16_t code_unit) {
        return first_is_one_of(code_unit, '"', '\'', '`', '.', ',', ';', ':', '!', '?', ')', ']', '}', '>');
    };

    size_t token_start = hit_index;
    while (token_start > 0 && is_url_code_unit(text.code_unit_at(token_start - 1)))
        --token_start;

    size_t token_end = hit_index;
    while (token_end < length && is_url_code_unit(text.code_unit_at(token_end)))
        ++token_end;

    while (token_start < token_end && is_url_leading_punctuation(text.code_unit_at(token_start)))
        ++token_start;
    while (token_end > token_start && is_url_trailing_punctuation(text.code_unit_at(token_end - 1)))
        --token_end;

    if (token_start == token_end)
        return {};

    constexpr auto url_punctuation = Array<u32, 4> { '.', ':', '/', '@' };
    if (!text.substring_view(token_start, token_end - token_start).contains_any_of(url_punctuation))
        return {};

    return DOM::Range::create(hit_node, token_start, hit_node, token_end);
}

static CSS::StyleNodeID style_node_of_text_or_element(DOM::Node const& node)
{
    if (auto const* text = as_if<DOM::Text>(node))
        return text->style_node_id();
    if (auto const* element = as_if<DOM::Element>(node))
        return element->style_node_id();
    return {};
}

Optional<EventHandler::SelectionDragForLanes> EventHandler::selection_drag_for_lanes(Layout::BegunRead const& read) const
{
    if (m_selection_mode != SelectionMode::Character || m_mouse_selection_target)
        return {};
    // NB: A press on something draggable drags it once the pointer leaves the drag threshold, which ends the selection.
    if (auto mousedown_target = m_mousedown_target.ptr(); m_mousedown_target_is_drag_candidate && mousedown_target
        && DOM::RustFFI::rust_html_first_draggable_inclusive_ancestor(mousedown_target.ptr()))
        return {};
    auto document = m_navigable->active_document();
    if (!document)
        return {};
    auto selection = document->get_selection();
    if (!selection)
        return {};
    auto anchor = selection->anchor_node();
    if (!anchor || !anchor->is_connected())
        return {};
    auto anchor_style_node = style_node_of_text_or_element(*anchor);
    if (!anchor_style_node)
        return {};
    SelectionDragForLanes drag { .anchor = anchor_style_node, .anchor_offset = selection->anchor_offset(), .anchor_child = {}, .scrollport = {} };
    for (auto* child = anchor->child_at_index(selection->anchor_offset()); child && !drag.anchor_child; child = child->next_sibling())
        drag.anchor_child = style_node_of_text_or_element(*child);
    if (m_auto_scroll_handler)
        drag.scrollport = m_auto_scroll_handler->scrollport_in_viewport(read);
    return drag;
}

void EventHandler::update_mouse_selection(Layout::BegunRead const& read, CSSPixelPoint visual_viewport_position)
{
    if (m_selection_mode == SelectionMode::None)
        return;

    auto clamped_position = m_auto_scroll_handler
        ? m_auto_scroll_handler->process(visual_viewport_position)
        : visual_viewport_position;
    apply_mouse_selection(read, clamped_position);
}

void EventHandler::apply_mouse_selection(Layout::BegunRead const& read, CSSPixelPoint visual_viewport_position)
{
    auto& document = *m_navigable->active_document();

    // Selection driven through an input events target (a text control or editing host) is constrained to that
    // target's scope, so the selection keeps tracking the mouse after it leaves the target.
    GC::Ptr<DOM::Node const> constraint_scope;
    if (m_mouse_selection_target)
        constraint_scope = m_mouse_selection_target->mouse_selection_scope();

    // AD-HOC: The spec ends a selection that a user drags into a user-select: none element at that element's boundary.
    //         But over the empty part of an absolutely positioned user-select: none box, the selection stays as it is:
    //         Such a box can cover text that it comes after in the tree, as an overlay, and its boundary would then
    //         take the selection over all of that text.
    //         A selection scoped to a text control or editing host keeps tracking the mouse over such a box.
    //         https://drafts.csswg.org/css-ui/#valdef-user-select-none
    if (!constraint_scope) {
        if (auto hit = document.hit_test(read, visual_viewport_position); hit.has_value() && !hit->is_text_fragment) {
            if (auto const* hit_box = as_if<Layout::NodeWithStyle>(hit->layout_node(read)); hit_box && (hit_box->is_absolutely_positioned() || hit_box->is_fixed_position()) && hit_box->user_select_used_value() == CSS::UserSelect::None)
                return;
        }
    }

    auto caret_position = document.caret_position_from_point(read, visual_viewport_position, constraint_scope);
    if (!caret_position.has_value())
        return;

    auto focus_boundary = caret_position->boundary;
    GC::Ptr<DOM::Node> anchor_node;
    Optional<size_t> anchor_offset;

    if (auto selection = document.get_selection(); selection && selection->anchor_node()) {
        focus_boundary = choose_caret_boundary_for_selection_focus(document, *caret_position, { *selection->anchor_node(), selection->anchor_offset() });
    }

    auto focus_boundary_point = focus_boundary.resolve(document);
    if (!focus_boundary_point.has_value())
        return;

    GC::Ref<DOM::Node> focus_node = focus_boundary_point->node;
    size_t focus_index = focus_boundary_point->offset;

    // In word selection mode, extend selection by whole words.
    if (m_selection_mode == SelectionMode::Word && m_selection_origin && is<DOM::Text>(*focus_node)) {
        auto const* text_layout_node = as_if<Layout::TextNode>(focus_boundary.node.bound_layout_node(read, *caret_position->arena));
        if (!text_layout_node)
            return;
        auto word = word_boundaries_at(document, as<DOM::Text>(*focus_node), *text_layout_node, focus_index);

        // Determine cursor position relative to anchor.
        auto position = m_selection_origin->compare_point(*focus_node, focus_index);
        if (!position.is_error()) {
            if (position.value() < 0) {
                // Cursor is before anchor: select from anchor end to current word start.
                anchor_node = m_selection_origin->end_container();
                anchor_offset = m_selection_origin->end_offset();
                focus_node = word.start_node;
                focus_index = word.start_offset;
            } else if (position.value() > 0) {
                // Cursor is after anchor: select from anchor start to current word end.
                anchor_node = m_selection_origin->start_container();
                anchor_offset = m_selection_origin->start_offset();
                focus_node = word.end_node;
                focus_index = word.end_offset;
            } else {
                // Cursor is within anchor: keep original word selected.
                anchor_node = m_selection_origin->start_container();
                anchor_offset = m_selection_origin->start_offset();
                focus_index = m_selection_origin->end_offset();
            }
        }
    }

    // In paragraph selection mode, extend selection by whole lines/paragraphs.
    if (m_selection_mode == SelectionMode::Paragraph && m_selection_origin && is<DOM::Text>(*focus_node)) {
        auto& focus_text_node = as<DOM::Text>(*focus_node);

        // For input/textarea, find line boundaries using newline characters.
        // For regular content, find paragraph boundaries using block elements.
        GC::Ref<DOM::Range> paragraph_range = m_mouse_selection_target
            ? DOM::Range::create(focus_text_node, find_line_start(focus_text_node.data().utf16_view(), focus_index),
                  focus_text_node, find_line_end(focus_text_node.data().utf16_view(), focus_index))
            : GC::Ref { as<DOM::Range>(*DOM::RustFFI::rust_editing_paragraph_range_containing(&focus_text_node, focus_index)) };

        // Determine cursor position relative to origin.
        auto position = m_selection_origin->compare_point(*focus_node, focus_index);
        if (!position.is_error()) {
            if (position.value() < 0) {
                // Cursor is before origin: select from origin end to current paragraph start.
                anchor_node = m_selection_origin->end_container();
                anchor_offset = m_selection_origin->end_offset();
                focus_node = *paragraph_range->start_container();
                focus_index = paragraph_range->start_offset();
            } else if (position.value() > 0) {
                // Cursor is after origin: select from origin start to current paragraph end.
                anchor_node = m_selection_origin->start_container();
                anchor_offset = m_selection_origin->start_offset();
                focus_node = *paragraph_range->end_container();
                focus_index = paragraph_range->end_offset();
            } else {
                // Cursor is within origin: keep original paragraph selected.
                anchor_node = m_selection_origin->start_container();
                anchor_offset = m_selection_origin->start_offset();
                focus_node = *m_selection_origin->end_container();
                focus_index = m_selection_origin->end_offset();
            }
        }
    }

    if (m_mouse_selection_target) {
        if (anchor_offset.has_value())
            m_mouse_selection_target->set_selection_anchor(anchor_node ? *anchor_node : *focus_node, anchor_offset.value());
        // The hit test affinity only applies when the focus is exactly the hit position; word and paragraph selection
        // modes override the focus with segment boundaries.
        auto focus_affinity = m_selection_mode == SelectionMode::Character
                && focus_boundary.node == caret_position->boundary.node && focus_index == caret_position->boundary.offset
            ? caret_position->affinity
            : TextAffinity::Downstream;
        m_mouse_selection_target->set_selection_focus(*focus_node, focus_index, focus_affinity);
    } else {
        if (auto selection = document.get_selection()) {
            auto selection_anchor_node = anchor_node ? anchor_node : selection->anchor_node();
            if (selection_anchor_node) {
                if (&selection_anchor_node->root() == &focus_node->root()) {
                    auto selection_anchor_offset = anchor_offset.has_value() ? anchor_offset.value() : selection->anchor_offset();
                    set_user_selection(*selection_anchor_node, selection_anchor_offset, *focus_node, focus_index, selection, user_select_used_value_for_caret_position(read, *caret_position));
                }
            } else {
                set_user_selection(*focus_node, focus_index, *focus_node, focus_index, selection, user_select_used_value_for_caret_position(read, *caret_position));
            }

            document.set_needs_repaint(Badge<EventHandler> {}, InvalidateDisplayList::PaintCommands);
        }
    }
}

static void set_node_and_ancestors_being_activated(GC::Ptr<DOM::Node>, bool);

void EventHandler::clear_mousedown_tracking()
{
    if (m_mousedown_target)
        set_node_and_ancestors_being_activated(m_mousedown_target.ptr(), false);

    m_mousedown_target = nullptr;
    m_mousedown_visual_viewport_position = {};
    m_mousedown_click_count = 0;
    m_mousedown_target_is_drag_candidate = false;
#if defined(AK_OS_MACOS)
    m_mousedown_preserved_selection = false;
#endif
}

void EventHandler::stop_updating_selection()
{
    m_selection_mode = SelectionMode::None;
    m_selection_origin = {};
    m_mouse_selection_target = nullptr;

    m_auto_scroll_handler = nullptr;
}

GC::Ref<DOM::Event> EventHandler::create_pointer_event(PointerState& pointer, DOM::Node& target, Utf16FlyString const& name, MouseEventCoordinates const& coordinates, CSSPixelPoint screen_position, i16 button, CSSPixelPoint movement) const
{
    UIEvents::PointerEventOptions options;
    options.view = m_navigable->active_window_proxy();
    options.detail = name == UIEvents::EventNames::click ? 1 : 0;
    options.screen_x = screen_position.x().to_double();
    options.screen_y = screen_position.y().to_double();
    options.client_x = coordinates.viewport_position.x().to_double();
    options.client_y = coordinates.viewport_position.y().to_double();
    options.movement_x = movement.x().to_double();
    options.movement_y = movement.y().to_double();
    options.button = button;
    options.buttons = pointer.buttons;
    options.ctrl_key = pointer.modifiers & UIEvents::Mod_Ctrl;
    options.shift_key = pointer.modifiers & UIEvents::Mod_Shift;
    options.alt_key = pointer.modifiers & UIEvents::Mod_Alt;
    options.meta_key = pointer.modifiers & UIEvents::Mod_Super;
    auto const& properties = pointer.properties;
    options.pointer_id = properties.pointer_id;
    options.pointer_type = properties.pointer_type == PointerType::Touch ? UIEvents::PointerTypes::Touch : UIEvents::PointerTypes::Pen;
    options.is_primary = pointer.is_primary;
    options.width = properties.width;
    options.height = properties.height;
    options.pressure = properties.pressure;
    options.tangential_pressure = properties.tangential_pressure;
    options.tilt_x = properties.tilt_x;
    options.tilt_y = properties.tilt_y;
    options.twist = properties.twist;
    options.altitude_angle = properties.altitude_angle;
    options.azimuth_angle = properties.azimuth_angle;
    options.bubbles = true;
    options.cancelable = true;
    options.composed = true;
    auto event = UIEvents::create_pointer_event_with_coalesced_events(name, options, coordinates.page_offset.x().to_double(), coordinates.page_offset.y().to_double(), coordinates.offset.x().to_double(), coordinates.offset.y().to_double(), HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(target)));
    pointer.last_event = PointerEventSnapshot {
        .position = { coordinates, screen_position },
        .properties = pointer.properties,
        .is_primary = pointer.is_primary,
        .target = GC::Weak<DOM::Node> { target },
    };
    return event;
}

// https://w3c.github.io/pointerevents/#the-pointerover-event
// https://w3c.github.io/pointerevents/#the-pointerout-event
void EventHandler::update_pointer_hover(Layout::BegunRead const& read, PointerState& pointer, GC::Ptr<DOM::Node> target, MouseEventCoordinates const& coordinates, CSSPixelPoint screen_position)
{
    GC::Ptr<DOM::Node> previous = pointer.hovered_node.ptr();
    // NB: A removed hovered node leaves the pointer over its nearest connected ancestor, which gets no out event, and
    //     whose ancestors get no enter events, see did_remove_nodes_from().
    GC::Ptr<DOM::Node> removed_previous_ancestor = pointer.removed_hovered_node_ancestor.ptr();
    if (previous == target && !removed_previous_ancestor)
        return;
    // NB: The target of a hit test from before the listeners of the pointer event removed it is gone.
    if (target && !target->is_connected())
        return;
    pointer.hovered_node = target;
    pointer.removed_hovered_node_ancestor = nullptr;
    if (target)
        target->document().note_pointer_boundary_target();
    auto left_node = previous ? previous : removed_previous_ancestor;

    // INTEROP: Traverse the flat tree like Blink and Gecko do for mouse boundary events.
    GC::RootHashTable<DOM::Node*> previous_ancestors;
    for (auto* node = left_node.ptr(); node; node = node->flat_tree_parent())
        previous_ancestors.set(node);
    DOM::Node* common_ancestor = nullptr;
    for (auto* node = target.ptr(); node; node = node->flat_tree_parent()) {
        if (previous_ancestors.contains(node)) {
            common_ancestor = node;
            break;
        }
    }
    struct BoundaryTarget {
        GC::Ref<DOM::Node> node;
        MouseEventCoordinates coordinates;

        void visit_edges(GC::Cell::Visitor& visitor) { visitor.visit(node); }
    };
    auto make_target = [&](DOM::Node& node) {
        auto target_coordinates = coordinates;
        if (auto* layout_node = node.layout_node(read))
            target_coordinates = compute_mouse_event_coordinates(coordinates.visual_viewport_position, coordinates.viewport_position, *layout_node);
        return BoundaryTarget { node, target_coordinates };
    };
    GC::RootVector<BoundaryTarget> left;
    GC::RootVector<BoundaryTarget> entered;
    for (auto* node = left_node.ptr(); node && node != common_ancestor; node = node->flat_tree_parent())
        left.append(make_target(*node));
    for (auto* node = target.ptr(); node && node != common_ancestor; node = node->flat_tree_parent())
        entered.append(make_target(*node));

    auto dispatch = [&](BoundaryTarget const& boundary, Utf16FlyString const& name, GC::Ptr<DOM::Node> related_target, bool bubbles) {
        auto event = create_pointer_event(pointer, boundary.node, name, boundary.coordinates, screen_position, pointer.properties.pointer_type == PointerType::Touch && (!pointer.last_position.has_value() || pointer.buttons == 0) ? 0 : -1);
        event->set_related_target(related_target);
        event->set_bubbles(bubbles);
        event->set_cancelable(bubbles);
        event->set_composed(bubbles);
        boundary.node->dispatch_event(event);
    };
    if (previous && previous != target)
        dispatch(left.is_empty() ? make_target(*previous) : left.first(), UIEvents::EventNames::pointerout, target, true);
    for (auto const& boundary : left)
        dispatch(boundary, UIEvents::EventNames::pointerleave, target, false);
    if (target && target != previous)
        dispatch(make_target(*target), UIEvents::EventNames::pointerover, previous, true);
    for (auto const& boundary : entered.in_reverse())
        dispatch(boundary, UIEvents::EventNames::pointerenter, previous, false);
}

// https://w3c.github.io/touch-events/#touchevent-interface
bool EventHandler::dispatch_touch_event(PointerState& pointer, DOM::Node& target, Utf16FlyString const& name, MouseEventCoordinates const& coordinates, CSSPixelPoint screen_position)
{
    auto original_target = GC::Ref<DOM::EventTarget> { target };
    UIEvents::TouchData data { .identifier = pointer.properties.pointer_id };
    data.client_x = coordinates.viewport_position.x().to_double();
    data.client_y = coordinates.viewport_position.y().to_double();
    data.page_x = coordinates.page_offset.x().to_double();
    data.page_y = coordinates.page_offset.y().to_double();
    data.screen_x = screen_position.x().to_double();
    data.screen_y = screen_position.y().to_double();
    if (name == UIEvents::EventNames::touchcancel && pointer.touch) {
        auto previous = pointer.touch->data();
        data.client_x = previous.client_x;
        data.client_y = previous.client_y;
        data.page_x = previous.page_x;
        data.page_y = previous.page_y;
        data.screen_x = previous.screen_x;
        data.screen_y = previous.screen_y;
    }
    data.radius_x = pointer.properties.width / 2;
    data.radius_y = pointer.properties.height / 2;
    data.force = pointer.properties.pressure;
    pointer.touch = UIEvents::Touch::create(original_target, data);

    GC::RootVector<GC::Ref<UIEvents::Touch>> touches;
    GC::RootVector<GC::Ref<UIEvents::Touch>> target_touches;
    for (auto const& entry : m_additional_pointers) {
        auto const& contact = entry.value->state;
        if (!contact.touch || !contact.buttons)
            continue;
        touches.append(*contact.touch);
        if (contact.touch->target() == original_target)
            target_touches.append(*contact.touch);
    }
    GC::Ref<UIEvents::Touch> changed_touch = *pointer.touch;
    auto event = UIEvents::create_touch_event(name, name != UIEvents::EventNames::touchcancel, m_navigable->active_window_proxy(), pointer.modifiers, touches, target_touches, { &changed_touch, 1 }, HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(target)));

    // https://w3c.github.io/touch-events/#cancelability
    // In particular, a user agent should generate only uncancelable touch events when it observes that there are no
    // non-passive listeners for the event.
    if (name.is_one_of(UIEvents::EventNames::touchstart, UIEvents::EventNames::touchmove)) {
        bool has_non_passive_listener = false;
        for (auto* event_target = static_cast<DOM::EventTarget*>(&target); event_target; event_target = DOM::get_the_parent(*event_target, *event, target)) {
            for (auto const& listener : event_target->event_listener_list_matching(name)) {
                if (!listener->removed() && listener->passive() != true) {
                    has_non_passive_listener = true;
                    break;
                }
            }
            if (has_non_passive_listener)
                break;
        }
        event->set_cancelable(has_non_passive_listener);
    }

    return original_target->dispatch_event(event);
}

// Whether a mouse press is going on in this document or in a same-process document nested in it.
bool EventHandler::mouse_press_began_in_subtree() const
{
    if (m_mousedown_target)
        return true;
    auto* container = as_if<HTML::NavigableContainer>(m_mouse_pointer.nested_target.ptr().ptr());
    auto* child = container ? as_if<HTML::LocalNavigable>(container->content_navigable().ptr()) : nullptr;
    return child && child->event_handler().mouse_press_began_in_subtree();
}

bool EventHandler::has_pointer_capture_in_subtree(i32 pointer_id) const
{
    auto const* state = pointer_state(pointer_id);
    if (!state)
        return false;
    if (state->pending_capture_target || state->capture_target)
        return true;
    auto* container = as_if<HTML::NavigableContainer>(state->nested_target.ptr().ptr());
    if (!container)
        return false;
    auto* child = as_if<HTML::LocalNavigable>(container->content_navigable().ptr());
    return child && child->event_handler().has_pointer_capture_in_subtree(pointer_id);
}

// https://w3c.github.io/pointerevents/#firing-events-using-the-pointerevent-interface
EventResult EventHandler::handle_pointer_event(Web::MouseEvent const& input, CSSPixelPoint visual_viewport_position, CSSPixelPoint screen_position, Optional<RemoteInputEventTarget>* remote_target)
{
    auto const* properties = input.pointer_data.ptr();
    VERIFY(properties && properties->pointer_type != PointerType::Mouse);
    if (input.type == Web::MouseEvent::Type::MouseWheel)
        return EventResult::Dropped;
    if (properties->pointer_id <= UIEvents::mouse_pointer_id || should_ignore_device_input_event())
        return EventResult::Dropped;
    auto document = m_navigable->active_document();
    if (!document || !document->is_fully_active())
        return EventResult::Dropped;

    auto it = m_additional_pointers.find(properties->pointer_id);
    if (it == m_additional_pointers.end()) {
        if (input.type != Web::MouseEvent::Type::MouseDown && (properties->pointer_type != PointerType::Pen || input.type != Web::MouseEvent::Type::MouseMove))
            return EventResult::Handled;
        auto pointer = make_ref_counted<AdditionalPointerState>();
        pointer->state.properties = *properties;
        m_additional_pointers.set(properties->pointer_id, move(pointer));
        it = m_additional_pointers.find(properties->pointer_id);
    }
    // NB: Event listeners can replace the document and clear the pointer map while this input is being dispatched.
    auto pointer_ref = it->value;
    auto& pointer = pointer_ref->state;
    // NB: Retain the touch's original target before listeners can clear the pointer map.
    GC::Ptr<DOM::Node> original_touch_target = pointer.touch ? &as<DOM::Node>(*pointer.touch->target()) : nullptr;
    if (!pointer.active) {
        pointer.is_primary = true;
        for (auto const& navigable : m_navigable->page().hosted_navigables()) {
            for (auto const& entry : navigable->event_handler().m_additional_pointers) {
                if (entry.key != properties->pointer_id && entry.value->state.active && entry.value->state.properties.pointer_type == properties->pointer_type) {
                    pointer.is_primary = false;
                    break;
                }
            }
        }
    }
    auto previous_buttons = pointer.buttons;
    auto previous_position = pointer.last_position;
    bool cancelled = input.type == Web::MouseEvent::Type::MouseCancel;
    if (!cancelled)
        pointer.properties = *properties;
    pointer.modifiers = input.modifiers;
    pointer.buttons = to_underlying(input.buttons);
    if (cancelled)
        pointer.buttons = 0;
    else if (input.type == Web::MouseEvent::Type::MouseLeave)
        pointer.buttons = previous_buttons;
    pointer.active = true;
    if (input.type == Web::MouseEvent::Type::MouseUp && pointer.buttons == 0)
        pointer.properties.pressure = 0;

    bool is_touch = pointer.properties.pointer_type == PointerType::Touch;
    if (is_touch && previous_buttons == 0 && pointer.buttons == 0)
        return EventResult::Handled;

    Layout::ForcedReadScope read { *document };
    document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseMove);
    if (!has_committed_root_box() && !(is_touch && cancelled))
        return EventResult::Dropped;
    auto viewport_position = document->visual_viewport()->map_to_layout_viewport(visual_viewport_position);
    auto hit = target_for_mouse_position(visual_viewport_position);
    GC::Ptr<DOM::Node> hit_target = hit.has_value() ? hit->dom_node() : nullptr;
    auto* layout_node = hit.has_value() ? hit->layout_node(read) : nullptr;

    // FIXME: Route capture acquired in another navigable outside this local descendant chain, including capture
    //        held in another WebContent process, to its owning EventHandler.
    if (auto* container = as_if<HTML::NavigableContainer>(pointer.nested_target.ptr().ptr())) {
        auto* child = as_if<HTML::LocalNavigable>(container->content_navigable().ptr());
        if (child && (is_touch || child->event_handler().has_pointer_capture_in_subtree(properties->pointer_id))) {
            if (auto* container_layout = container->layout_node(read)) {
                auto result = dispatch_event_to_nested_navigable(*this, *container_layout, container, visual_viewport_position, remote_target, [&](EventHandler& handler, CSSPixelPoint position) {
                    return handler.handle_pointer_event(input, position, screen_position, remote_target);
                });
                if (result.has_value()) {
                    pointer.active = false;
                    if (cancelled || (input.type == Web::MouseEvent::Type::MouseUp && pointer.buttons == 0))
                        m_additional_pointers.remove(properties->pointer_id);
                    return *result;
                }
            } else if (is_touch) {
                // NB: An unrendered frame can no longer map input into its document. Cancel its existing contact
                //     at the last delivered position, then suppress the parent proxy until the physical release.
                pointer.nested_target = nullptr;
                auto cleanup = input.clone_without_browser_data();
                cleanup.type = Web::MouseEvent::Type::MouseCancel;
                auto& child_handler = child->event_handler();
                child_handler.set_handling_outdated_input(handling_outdated_input());
                child_handler.set_handling_input_event_id(handling_input_event_id());
                ScopeGuard end_input = [&] {
                    child_handler.set_handling_outdated_input(false);
                    child_handler.set_handling_input_event_id(0);
                };
                (void)child_handler.handle_pointer_event(cleanup, {}, screen_position, nullptr);
                pointer.active = false;
                if (cancelled || (input.type == Web::MouseEvent::Type::MouseUp && pointer.buttons == 0))
                    m_additional_pointers.remove(properties->pointer_id);
                return EventResult::Handled;
            }
        }
    }
    // NB: A touch forwarded to a child belongs to that document until it ends. If that document is no longer
    //     reachable, do not start a continuation in this document.
    if (is_touch && !original_touch_target && previous_buttons != 0) {
        pointer.active = false;
        if (cancelled || (input.type == Web::MouseEvent::Type::MouseUp && pointer.buttons == 0))
            m_additional_pointers.remove(properties->pointer_id);
        return EventResult::Handled;
    }
    GC::Ptr<DOM::Node> nested_target = !pointer.pending_capture_target && layout_node && Painting::is_navigable_container_viewport_paintable(*layout_node) ? hit_target : nullptr;
    if (auto previous_nested_target = pointer.nested_target.ptr(); previous_nested_target && previous_nested_target != nested_target) {
        pointer.nested_target = nullptr;
        if (auto* previous_layout = previous_nested_target->layout_node(read)) {
            (void)dispatch_event_to_nested_navigable(*this, *previous_layout, previous_nested_target, visual_viewport_position, nullptr, [&](EventHandler& child, CSSPixelPoint position) {
                auto const* child_pointer = child.pointer_state(properties->pointer_id);
                if (!child_pointer)
                    return EventResult::Handled;
                auto cleanup = input.clone_without_browser_data();
                // NB: The parent has already updated its buttons for this event, but the child may still hold a press.
                cleanup.type = child_pointer->buttons ? Web::MouseEvent::Type::MouseCancel : Web::MouseEvent::Type::MouseLeave;
                return child.handle_pointer_event(cleanup, position, screen_position, nullptr);
            });
            if (m_navigable->active_document() != document)
                return EventResult::Handled;
            document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseMove);
            if (!has_committed_root_box())
                return EventResult::Dropped;
            viewport_position = document->visual_viewport()->map_to_layout_viewport(visual_viewport_position);
            hit = target_for_mouse_position(visual_viewport_position);
            hit_target = hit.has_value() ? hit->dom_node() : nullptr;
            layout_node = hit.has_value() ? hit->layout_node(read) : nullptr;
        }
    }
    if ((!is_touch || (input.type == Web::MouseEvent::Type::MouseDown && previous_buttons == 0)) && !pointer.pending_capture_target && layout_node) {
        auto result = dispatch_event_to_nested_navigable(*this, *layout_node, hit_target, visual_viewport_position, remote_target, [&](EventHandler& child, CSSPixelPoint position) {
            return child.handle_pointer_event(input, position, screen_position, remote_target);
        });
        if (result.has_value()) {
            pointer.nested_target = hit_target;
            pointer.active = false;
            if (cancelled || (input.type == Web::MouseEvent::Type::MouseUp && pointer.buttons == 0))
                m_additional_pointers.remove(properties->pointer_id);
            return *result;
        }
    }
    if (layout_node && hit_target && !parent_element_for_event_dispatch(*layout_node, hit_target, layout_node))
        hit_target = nullptr;
    MouseEventCoordinates coordinates {
        .page_offset = compute_mouse_event_page_offset(viewport_position),
        .visual_viewport_position = visual_viewport_position,
        .viewport_position = viewport_position,
        .offset = {},
    };
    if (layout_node)
        coordinates = compute_mouse_event_coordinates(visual_viewport_position, viewport_position, *layout_node);
    if (cancelled && previous_position.has_value()) {
        coordinates = previous_position->coordinates;
        screen_position = previous_position->screen_position;
    }

    process_pending_pointer_capture(read, pointer);
    if (m_navigable->active_document() != document)
        return EventResult::Handled;
    document->update_layout(DOM::UpdateLayoutReason::EventHandlerPointerCaptureEvents);
    GC::Ptr<DOM::Node> capture_target = pointer.capture_target.ptr();
    GC::Ptr<DOM::Node> target = capture_target ? capture_target : hit_target;
    if (cancelled) {
        // NB: Once the hovered node is removed, the pointer is over its nearest connected ancestor.
        target = capture_target ? capture_target : pointer.hovered_node.ptr();
        if (!target)
            target = pointer.removed_hovered_node_ancestor.ptr();
    }
    if (input.type == Web::MouseEvent::Type::MouseLeave && !capture_target)
        target = nullptr;
    if (target && !cancelled) {
        if (auto* target_layout = target->layout_node(read))
            coordinates = compute_mouse_event_coordinates(coordinates.visual_viewport_position, coordinates.viewport_position, *target_layout);
    }
    if (!original_touch_target)
        original_touch_target = target;
    if (pointer.pointer_event_stream_suppressed)
        target = nullptr;
    bool suppressing_pointer_event_stream = false;
    if (is_touch && !target && pointer.touch && !pointer.pointer_event_stream_suppressed && pointer.last_event.has_value()) {
        // https://www.w3.org/TR/pointerevents3/#suppressing-a-pointer-event-stream
        // NB: Touch events keep their starting document, but uncaptured PointerEvents cannot continue outside it.
        //     End that stream before its exit events, while retaining the independent Touch contact until release.
        auto snapshot = *pointer.last_event;
        GC::Ptr<DOM::Node> cancel_target = snapshot.target.ptr();
        if (!cancel_target || !cancel_target->is_connected())
            cancel_target = document;
        PointerState cancelled_pointer;
        cancelled_pointer.properties = snapshot.properties;
        cancelled_pointer.is_primary = snapshot.is_primary;
        cancelled_pointer.modifiers = pointer.modifiers;
        pointer.pointer_event_stream_suppressed = true;
        pointer.prevent_mouse_event = true;
        pointer.suppress_click = true;
        suppressing_pointer_event_stream = true;
        auto event = create_pointer_event(cancelled_pointer, *cancel_target, UIEvents::EventNames::pointercancel,
            snapshot.position.coordinates, snapshot.position.screen_position, -1);
        event->set_cancelable(false);
        cancel_target->dispatch_event(event);
        if (m_navigable->active_document() != document || !document->is_fully_active())
            return EventResult::Handled;
    }
    update_pointer_hover(read, pointer, target, coordinates, screen_position);
    if (m_navigable->active_document() != document)
        return EventResult::Handled;
    if (suppressing_pointer_event_stream) {
        release_pointer_capture_implicitly(read, pointer);
        if (m_navigable->active_document() != document)
            return EventResult::Handled;
    }
    if (!target || input.type == Web::MouseEvent::Type::MouseLeave) {
        if (!target && pointer.is_primary && pointer.properties.pointer_type == PointerType::Pen) {
            DOM::HoverEventData hover_data {
                .screen_position = screen_position,
                .page_offset = coordinates.page_offset,
                .viewport_position = coordinates.viewport_position,
                .offset = coordinates.offset,
                .buttons = pointer.buttons,
                .modifiers = pointer.modifiers,
            };
            m_effective_legacy_mouse_pointer_type = pointer.properties.pointer_type;
            move_effective_legacy_mouse_pointer_position(*document, nullptr, hover_data);
            if (m_navigable->active_document() != document)
                return EventResult::Handled;
        }
        if (is_touch && original_touch_target && input.type != Web::MouseEvent::Type::MouseLeave) {
            auto touch_name = cancelled                                                ? UIEvents::EventNames::touchcancel
                : input.type == Web::MouseEvent::Type::MouseUp && pointer.buttons == 0 ? UIEvents::EventNames::touchend
                                                                                       : UIEvents::EventNames::touchmove;
            if (!dispatch_touch_event(pointer, *original_touch_target, touch_name, coordinates, screen_position)) {
                pointer.prevent_mouse_event = true;
                pointer.suppress_click = true;
            }
            if (m_navigable->active_document() != document)
                return EventResult::Handled;
        }
        if (cancelled || (input.type == Web::MouseEvent::Type::MouseUp && pointer.buttons == 0)) {
            release_pointer_capture_implicitly(read, pointer);
            pointer.active = false;
            m_additional_pointers.remove(properties->pointer_id);
        } else if (!target) {
            pointer.active = pointer.buttons != 0;
        }
        return EventResult::Handled;
    }
    if (m_navigable->active_document() != document)
        return EventResult::Handled;

    auto name = UIEvents::EventNames::pointermove;
    if (cancelled)
        name = UIEvents::EventNames::pointercancel;
    else if (input.type == Web::MouseEvent::Type::MouseDown && previous_buttons == 0) {
        // https://w3c.github.io/pointerevents/#the-pointerdown-event
        // The user agent MUST fire a pointer event named pointerdown when a pointer enters the active buttons state.
        name = UIEvents::EventNames::pointerdown;
    } else if (input.type == Web::MouseEvent::Type::MouseUp && pointer.buttons == 0)
        name = UIEvents::EventNames::pointerup;
    auto button = input.type == Web::MouseEvent::Type::MouseMove ? i16 { -1 } : UIEvents::mouse_button_to_button_code(input.button);
    auto movement = name == UIEvents::EventNames::pointermove && previous_position.has_value() ? screen_position - previous_position->screen_position : CSSPixelPoint {};
    pointer.last_position = PointerEventPosition { coordinates, screen_position };
    if (name == UIEvents::EventNames::pointerdown) {
        pointer.down_target = target;
        if (pointer.properties.pointer_type == PointerType::Touch && is<DOM::Element>(*target))
            pointer.pending_capture_target = as<DOM::Element>(*target);
        if (pointer.properties.pointer_type == PointerType::Touch) {
            for (auto const& navigable : m_navigable->page().hosted_navigables()) {
                for (auto const& entry : navigable->event_handler().m_additional_pointers) {
                    auto& other = entry.value->state;
                    if (entry.key == properties->pointer_id || !other.active || !other.buttons || other.properties.pointer_type != PointerType::Touch)
                        continue;
                    pointer.prevent_mouse_event = other.prevent_mouse_event = true;
                    pointer.suppress_click = other.suppress_click = true;
                }
            }
        }
    }
    if (pointer.is_primary && !cancelled && pointer.properties.pointer_type != PointerType::Touch) {
        DOM::HoverEventData hover_data {
            .screen_position = screen_position,
            .page_offset = coordinates.page_offset,
            .viewport_position = coordinates.viewport_position,
            .offset = coordinates.offset,
            .buttons = pointer.buttons,
            .modifiers = pointer.modifiers,
        };
        m_effective_legacy_mouse_pointer_type = pointer.properties.pointer_type;
        // NB: A listener of the boundary events may have removed the target, which leaves the pointer over the ancestor
        //     it was removed from, see did_remove_nodes_from().
        GC::Ptr<DOM::Node> legacy_mouse_target = target;
        if (!target->is_connected() && pointer.removed_hovered_node_ancestor)
            legacy_mouse_target = pointer.removed_hovered_node_ancestor.ptr();
        move_effective_legacy_mouse_pointer_position(*document, legacy_mouse_target, hover_data);
        if (m_navigable->active_document() != document)
            return EventResult::Handled;
    }
    auto event = create_pointer_event(pointer, *target, name, coordinates, screen_position, button, movement);
    if (cancelled)
        event->set_cancelable(false);
    bool pointer_event_cancelled = !target->dispatch_event(event);
    if (name == UIEvents::EventNames::pointerdown && pointer_event_cancelled)
        pointer.prevent_mouse_event = true;
    if (m_navigable->active_document() != document)
        return EventResult::Handled;

    if (name == UIEvents::EventNames::pointerup || cancelled) {
        // https://w3c.github.io/pointerevents/#implicit-release-of-pointer-capture
        release_pointer_capture_implicitly(read, pointer);
        if (m_navigable->active_document() != document)
            return EventResult::Handled;
        document->update_layout(DOM::UpdateLayoutReason::EventHandlerPointerCaptureEvents);
        auto hover_target = pointer.properties.pointer_type == PointerType::Touch || cancelled ? nullptr : hit_target;
        update_pointer_hover(read, pointer, hover_target, coordinates, screen_position);
        if (m_navigable->active_document() != document)
            return EventResult::Handled;
    }

    // https://w3c.github.io/pointerevents/#mapping-for-devices-that-support-hover
    // pointercancel, then fire a mouseup event at the window.
    if (cancelled && pointer.is_primary && pointer.properties.pointer_type == PointerType::Pen && !pointer.prevent_mouse_event) {
        auto mouse_event = UIEvents::create_mouse_event_from_platform_event(HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*document)), m_navigable->active_window_proxy(), UIEvents::EventNames::mouseup,
            screen_position, coordinates.page_offset, coordinates.viewport_position, coordinates.offset, {},
            UIEvents::MouseButton::Primary, 0, pointer.modifiers, 1);
        document->window()->dispatch_event(mouse_event);
        if (m_navigable->active_document() != document)
            return EventResult::Handled;
        pointer.handle_slider_mouse_event(UIEvents::EventNames::mouseup, coordinates.viewport_position, UIEvents::MouseButton::Primary);
        if (m_navigable->active_document() != document)
            return EventResult::Handled;
    }

    if (is_touch) {
        auto touch_name = cancelled                     ? UIEvents::EventNames::touchcancel
            : name == UIEvents::EventNames::pointerdown ? UIEvents::EventNames::touchstart
            : name == UIEvents::EventNames::pointerup   ? UIEvents::EventNames::touchend
                                                        : UIEvents::EventNames::touchmove;
        auto allowed = dispatch_touch_event(pointer, *original_touch_target, touch_name, coordinates, screen_position);
        if (!allowed && touch_name != UIEvents::EventNames::touchcancel) {
            pointer.prevent_mouse_event = true;
            pointer.suppress_click = true;
        }
        if (m_navigable->active_document() != document)
            return EventResult::Handled;
    }

    // https://w3c.github.io/pointerevents/#compatibility-mapping-with-mouse-events
    if (pointer.is_primary && !cancelled) {
        GC::Ptr<DOM::Node> mouse_target = target;
        auto mouse_coordinates = coordinates;
        // NB: The offsets of a mouse event are relative to its target.
        auto update_mouse_coordinates_for_new_target = [&] {
            document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseMove);
            if (auto* mouse_layout = mouse_target->layout_node(read))
                mouse_coordinates = compute_mouse_event_coordinates(visual_viewport_position, viewport_position, *mouse_layout);
        };
        if (is_touch && name == UIEvents::EventNames::pointerup && !pointer.suppress_click) {
            // INTEROP: Touch compatibility mouse events use the element at the contact position, independent of
            //          pointer capture. The PointerEvent click below still follows the captured pointerup target.
            document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseUp);
            auto mouse_hit = target_for_mouse_position(visual_viewport_position);
            mouse_target = mouse_hit.has_value() ? mouse_hit->dom_node() : nullptr;
            auto* mouse_layout = mouse_hit.has_value() ? mouse_hit->layout_node(read) : nullptr;
            if (mouse_target && mouse_layout) {
                if (parent_element_for_event_dispatch(*mouse_layout, mouse_target, mouse_layout))
                    mouse_coordinates = compute_mouse_event_coordinates(visual_viewport_position, viewport_position, *mouse_layout);
                else
                    mouse_target = nullptr;
            }
        }
        auto fire_mouse = [&](Utf16FlyString const& mouse_name, unsigned buttons, int detail) {
            // NB: A removed target leaves the mouse event to its nearest connected ancestor, see dispatch_pointer_event(),
            //     which the mouse moves over first. The listeners of those boundary events may remove the ancestor as well,
            //     so this goes up until it settles, a few times at most.
            static constexpr size_t MAX_REMOVED_MOUSE_TARGET_FALLBACKS = 4;
            for (size_t fallback = 0; fallback < MAX_REMOVED_MOUSE_TARGET_FALLBACKS && mouse_target && !mouse_target->is_connected(); ++fallback) {
                // NB: The legacy mouse pointer may have been over the removed target, or the pointer's own boundary
                //     events may have moved it to the ancestor already, see dispatch_pointer_event().
                GC::Ptr<DOM::Node> ancestor = m_removed_legacy_mouse_target_ancestor ? m_removed_legacy_mouse_target_ancestor.ptr() : pointer.removed_hovered_node_ancestor.ptr();
                if (!ancestor)
                    break;
                // NB: The rest of the sequence goes there as well.
                mouse_target = ancestor;
                update_mouse_coordinates_for_new_target();
                if (m_effective_legacy_mouse_pointer_position.ptr() == mouse_target)
                    continue;
                move_effective_legacy_mouse_pointer_position(*document, mouse_target, DOM::HoverEventData {
                                                                                          .screen_position = screen_position,
                                                                                          .page_offset = mouse_coordinates.page_offset,
                                                                                          .viewport_position = mouse_coordinates.viewport_position,
                                                                                          .offset = mouse_coordinates.offset,
                                                                                          .buttons = buttons,
                                                                                          .modifiers = pointer.modifiers,
                                                                                      });
                if (m_navigable->active_document() != document)
                    return false;
            }
            auto mouse_event = UIEvents::create_mouse_event_from_platform_event(HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*document)), m_navigable->active_window_proxy(), mouse_name,
                screen_position, mouse_coordinates.page_offset, mouse_coordinates.viewport_position, mouse_coordinates.offset, {},
                to_underlying(input.button), buttons, pointer.modifiers, detail);
            auto allowed = mouse_target && mouse_target->dispatch_event(mouse_event);
            if (mouse_target && m_navigable->active_document() == document)
                pointer.handle_slider_mouse_event(mouse_name, mouse_coordinates.viewport_position, input.button);
            return allowed;
        };
        // https://w3c.github.io/touch-events/#mouse-events
        // INTEROP: Defer a touch's compatibility mouse events until touchend, as Blink and Gecko do, so that canceling
        //          touchstart, touchmove or touchend can suppress the whole fallback sequence.
        if (is_touch && name == UIEvents::EventNames::pointerup && !pointer.suppress_click && mouse_target) {
            DOM::HoverEventData hover_data {
                .screen_position = screen_position,
                .page_offset = mouse_coordinates.page_offset,
                .viewport_position = mouse_coordinates.viewport_position,
                .offset = mouse_coordinates.offset,
                .buttons = 0,
                .modifiers = pointer.modifiers,
            };
            m_effective_legacy_mouse_pointer_type = pointer.properties.pointer_type;
            move_effective_legacy_mouse_pointer_position(*document, mouse_target, hover_data);
            if (m_navigable->active_document() != document)
                return EventResult::Handled;
            if (!pointer.prevent_mouse_event) {
                fire_mouse(UIEvents::EventNames::mousemove, 0, 0);
                if (m_navigable->active_document() != document)
                    return EventResult::Handled;
                auto allowed = fire_mouse(UIEvents::EventNames::mousedown, UIEvents::MouseButton::Primary, 1);
                if (m_navigable->active_document() != document)
                    return EventResult::Handled;
                if (allowed) {
                    pointer.start_slider_drag_for_press(*mouse_target, mouse_coordinates.viewport_position, UIEvents::MouseButton::Primary, pointer.modifiers);
                    if (m_navigable->active_document() != document)
                        return EventResult::Handled;
                    document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseDown);
                    if (auto focus_target = focus_candidate_for_position(read, visual_viewport_position))
                        DOM::RustFFI::rust_html_run_focusing_steps(focus_target.ptr(), nullptr, DOM::RustFFI::FocusTrigger::Click, DOM::RustFFI::ScrollIntoViewOnFocus::Yes, DOM::RustFFI::RequestedFocusVisibility::Unspecified);
                }
                if (m_navigable->active_document() != document)
                    return EventResult::Handled;
                fire_mouse(UIEvents::EventNames::mouseup, 0, 1);
            }
        } else if (!is_touch && !pointer.prevent_mouse_event) {
            auto mouse_name = input.type == Web::MouseEvent::Type::MouseDown ? UIEvents::EventNames::mousedown
                : input.type == Web::MouseEvent::Type::MouseUp               ? UIEvents::EventNames::mouseup
                                                                             : UIEvents::EventNames::mousemove;
            auto allowed = fire_mouse(mouse_name, pointer.buttons, mouse_name == UIEvents::EventNames::mousemove ? 0 : 1);
            if (m_navigable->active_document() != document)
                return EventResult::Handled;
            if (allowed && mouse_name == UIEvents::EventNames::mousedown) {
                pointer.start_slider_drag_for_press(*mouse_target, mouse_coordinates.viewport_position, input.button, pointer.modifiers);
                if (m_navigable->active_document() != document)
                    return EventResult::Handled;
                document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseDown);
                if (auto focus_target = focus_candidate_for_position(read, visual_viewport_position))
                    DOM::RustFFI::rust_html_run_focusing_steps(focus_target.ptr(), nullptr, DOM::RustFFI::FocusTrigger::Click, DOM::RustFFI::ScrollIntoViewOnFocus::Yes, DOM::RustFFI::RequestedFocusVisibility::Unspecified);
            }
        }
        if (m_navigable->active_document() != document)
            return EventResult::Handled;
        if (name == UIEvents::EventNames::pointerup && input.button == UIEvents::MouseButton::Primary && !pointer.suppress_click) {
            auto click_target = target_for_click_event(pointer.down_target.ptr().ptr(), *target, capture_target);
            if (click_target) {
                document->update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseUp);
                auto click_coordinates = coordinates;
                if (auto* click_layout = click_target->layout_node(read))
                    click_coordinates = compute_mouse_event_coordinates(visual_viewport_position, viewport_position, *click_layout);
                GC::RootVector<GC::Ref<DOM::Node>> touch_hover_ancestors;
                if (is_touch) {
                    for (auto* ancestor = mouse_target.ptr(); ancestor; ancestor = ancestor->parent_or_shadow_host())
                        touch_hover_ancestors.append(*ancestor);
                }
                // NB: The link a click can activate is decided before its listeners run, as the click's path is.
                auto const link = link_reached_by_click(*click_target);
                auto click = create_pointer_event(pointer, *click_target, UIEvents::EventNames::click, click_coordinates, screen_position, 0);
                auto allowed = click_target->dispatch_event(click);
                if (m_navigable->active_document() != document)
                    return EventResult::Handled;
                if (is_touch && mouse_target && !mouse_target->is_connected()) {
                    for (auto ancestor : touch_hover_ancestors) {
                        if (!ancestor->is_connected())
                            continue;
                        document->dispatch_boundary_events(ancestor, ancestor, {}, DOM::Document::BoundaryEventTypes::Mouse);
                        m_effective_legacy_mouse_pointer_position = ancestor;
                        m_removed_legacy_mouse_target_ancestor = nullptr;
                        break;
                    }
                }
                if (allowed && link)
                    run_activation_behavior(*link, to_underlying(input.button), pointer.modifiers);
            }
        }
    }
    if (m_navigable->active_document() != document)
        return EventResult::Handled;
    if (name == UIEvents::EventNames::pointerup || cancelled) {
        pointer.down_target = nullptr;
        pointer.prevent_mouse_event = false;
        if (pointer.properties.pointer_type == PointerType::Touch || cancelled) {
            pointer.active = false;
            m_additional_pointers.remove(properties->pointer_id);
        }
    }
    return EventResult::Handled;
}

// NB: The primary button was released during a chorded press, maybe where its mouseup could not reach this document.
//     What only the primary button does ends, while the press goes on for the buttons still held.
void EventHandler::end_primary_press(Badge<Page>)
{
    m_mousedown_target_is_drag_candidate = false;
    stop_updating_selection();
}

void EventHandler::reset_mouse_input_tracking(Badge<Page>)
{
    m_mouse_pointer.slider_drag.clear();
    m_mouse_pointer.nested_target = nullptr;
    clear_mousedown_tracking();
    stop_updating_selection();
    m_wheel_event_target_latch.clear();

    // The press ended in another document, so no pointerup here releases a capture it set, and the mouse holds no
    // button that a capture needs.
    m_mouse_pointer.buttons = 0;
    if (auto document = m_navigable->active_document(); document && (m_mouse_pointer.pending_capture_target.ptr() || m_mouse_pointer.capture_target.ptr())) {
        Layout::ForcedReadScope read { *document };
        release_pointer_capture_implicitly(read, m_mouse_pointer);
    }
}

EventHandler::PointerState const* EventHandler::pointer_state(i32 pointer_id) const
{
    if (pointer_id == UIEvents::mouse_pointer_id)
        return &m_mouse_pointer;
    auto it = m_additional_pointers.find(pointer_id);
    return it == m_additional_pointers.end() ? nullptr : &it->value->state;
}

EventHandler::PointerState* EventHandler::pointer_state(i32 pointer_id)
{
    return const_cast<PointerState*>(static_cast<EventHandler const&>(*this).pointer_state(pointer_id));
}

bool EventHandler::is_active_pointer(i32 pointer_id) const
{
    if (pointer_id == UIEvents::mouse_pointer_id)
        return true;
    auto const* pointer = pointer_state(pointer_id);
    return pointer && pointer->active && !pointer->pointer_event_stream_suppressed;
}

bool EventHandler::is_pointer_in_active_buttons_state(i32 pointer_id) const
{
    auto const* pointer = pointer_state(pointer_id);
    return pointer && !pointer->pointer_event_stream_suppressed && (pointer_id == UIEvents::mouse_pointer_id || pointer->active) && pointer->buttons != 0;
}

GC::Ptr<DOM::Element> EventHandler::pending_pointer_capture_target_override(i32 pointer_id) const
{
    auto const* pointer = pointer_state(pointer_id);
    return pointer ? pointer->pending_capture_target.ptr() : nullptr;
}

void EventHandler::set_pending_pointer_capture_target_override(Badge<DOM::Element>, i32 pointer_id, DOM::Element& element)
{
    if (auto* pointer = pointer_state(pointer_id))
        pointer->pending_capture_target = element;
}

void EventHandler::clear_pending_pointer_capture_target_override(Badge<DOM::Element>, i32 pointer_id)
{
    if (auto* pointer = pointer_state(pointer_id))
        pointer->pending_capture_target = nullptr;
}

bool EventHandler::next_pointer_event_is_captured() const
{
    // Processing the pending pointer capture before the event makes the pending override the override, or clears the
    // override, and drops a pending override that is no longer connected.
    auto pending_pointer_capture_target_override = m_mouse_pointer.pending_capture_target.ptr();
    return (pending_pointer_capture_target_override && pending_pointer_capture_target_override->is_connected()) || pointer_lock_target();
}

GC::Ptr<DOM::Element> EventHandler::pointer_lock_target() const
{
    auto target = PointerLock::pointer_lock_target(m_navigable->page());
    if (!target || &target->document() != m_navigable->active_document().ptr())
        return nullptr;
    return target;
}

// https://w3c.github.io/pointerevents/#process-pending-pointer-capture
EventHandler::PointerCaptureEventsFired EventHandler::process_pending_pointer_capture(Layout::BegunRead const& read, PointerState& pointer)
{
    // https://w3c.github.io/pointerevents/#implicit-release-of-pointer-capture
    // When the pointer capture target override is no longer connected, the pointer capture target override SHOULD be
    // set to the document. When the pending pointer capture target override is no longer connected, the pending
    // pointer capture target override node SHOULD be cleared.
    if (auto pending_pointer_capture_target_override = pointer.pending_capture_target.ptr(); pending_pointer_capture_target_override && !pending_pointer_capture_target_override->is_connected())
        pointer.pending_capture_target = nullptr;
    if (auto pointer_capture_target_override = pointer.capture_target.ptr(); pointer_capture_target_override && !pointer_capture_target_override->is_connected())
        pointer.capture_target = GC::Ptr<DOM::Node> { &pointer_capture_target_override->document() };

    GC::Ptr<DOM::Node> pointer_capture_target_override = pointer.capture_target.ptr();
    GC::Ptr<DOM::Node> pending_pointer_capture_target_override = pointer.pending_capture_target.ptr();
    auto events_fired = PointerCaptureEventsFired::No;

    // 1. If the pointer capture target override for this pointer is set and is not equal to the pending pointer
    //    capture target override, then fire a pointer event named lostpointercapture at the pointer capture target
    //    override node.
    if (pointer_capture_target_override && pointer_capture_target_override != pending_pointer_capture_target_override) {
        fire_pointer_capture_event(read, pointer, UIEvents::EventNames::lostpointercapture, *pointer_capture_target_override);
        events_fired = PointerCaptureEventsFired::Yes;

        // NB: A listener of the event may have removed the pending pointer capture target override, which is then
        //     cleared, as above.
        if (pending_pointer_capture_target_override && !pending_pointer_capture_target_override->is_connected()) {
            if (pointer.pending_capture_target.ptr() == pending_pointer_capture_target_override)
                pointer.pending_capture_target = nullptr;
            pending_pointer_capture_target_override = nullptr;
        }
    }

    // 2. If the pending pointer capture target override for this pointer is set and is not equal to the pointer
    //    capture target override, then fire a pointer event named gotpointercapture at the pending pointer capture
    //    target override.
    if (pending_pointer_capture_target_override && pending_pointer_capture_target_override != pointer_capture_target_override) {
        fire_pointer_capture_event(read, pointer, UIEvents::EventNames::gotpointercapture, *pending_pointer_capture_target_override);
        events_fired = PointerCaptureEventsFired::Yes;
    }

    // 3. Set the pointer capture target override to the pending pointer capture target override, if set. Otherwise,
    //    clear the pointer capture target override.
    // NB: A listener of the events above may have set or released the capture again, which the override follows.
    pointer.capture_target = GC::Ptr<DOM::Node> { pointer.pending_capture_target.ptr() };

    // NB: A listener of the events above may have removed the capturing element as well. Its document then holds the
    //     capture, and loses it before the pointer event these steps precede rather than at the one after.
    if (auto pointer_capture_target_override = pointer.capture_target.ptr(); pointer_capture_target_override && !pointer_capture_target_override->is_connected()) {
        pointer.pending_capture_target = nullptr;
        pointer.capture_target = nullptr;
        fire_pointer_capture_event(read, pointer, UIEvents::EventNames::lostpointercapture, pointer_capture_target_override->document());
        events_fired = PointerCaptureEventsFired::Yes;
    }
    return events_fired;
}

// https://w3c.github.io/pointerevents/#the-gotpointercapture-event
// https://w3c.github.io/pointerevents/#the-lostpointercapture-event
void EventHandler::fire_pointer_capture_event(Layout::BegunRead const& read, PointerState& pointer, Utf16FlyString const& event_name, DOM::Node& target)
{
    // The event tells where the pointer is, which is where its last pointer event went.
    MouseEventCoordinates coordinates;
    CSSPixelPoint screen_position;
    if (pointer.last_position.has_value()) {
        coordinates = pointer.last_position->coordinates;
        screen_position = pointer.last_position->screen_position;
        // NB: The listeners of the events fired before this one may have invalidated layout.
        target.document().update_layout(DOM::UpdateLayoutReason::EventHandlerPointerCaptureEvents);
        if (auto* target_layout_node = target.layout_node(read))
            coordinates = compute_mouse_event_coordinates(coordinates.visual_viewport_position, coordinates.viewport_position, *target_layout_node);
    }
    auto event = pointer.properties.pointer_type == PointerType::Mouse
        ? UIEvents::create_pointer_event_from_platform_event(HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(target)), m_navigable->active_window_proxy(), event_name, screen_position, coordinates.page_offset, coordinates.viewport_position, coordinates.offset, {}, UIEvents::MouseButton::None, pointer.buttons, m_last_known_mouse_modifiers)
        : create_pointer_event(pointer, target, event_name, coordinates, screen_position, -1);
    // Bubbles: Yes. Cancelable: No. Composed: Yes.
    event->set_cancelable(false);
    target.dispatch_event(event);
}

// https://w3c.github.io/pointerevents/#implicit-release-of-pointer-capture
void EventHandler::release_pointer_capture_implicitly(Layout::BegunRead const& read, PointerState& pointer)
{
    // Immediately after firing the pointerup or pointercancel events, the user agent MUST clear the pending pointer
    // capture target override for the pointerId of the pointerup or pointercancel event that was just dispatched, and
    // then run process pending pointer capture steps to fire lostpointercapture if necessary.
    pointer.pending_capture_target = nullptr;
    process_pending_pointer_capture(read, pointer);
}

// https://html.spec.whatwg.org/multipage/interactive-elements.html#run-light-dismiss-activities
static void light_dismiss_activities(DOM::Event const& event, CSSPixelPoint client, GC::Ref<DOM::Node> const target)
{
    // NB: libweb_rust runs light dismiss activities, see Rust/src/html/dialog.rs. The event's target is not set yet, so
    //     it is passed instead.
    VERIFY(event.is_trusted());
    auto event_type = DOM::RustFFI::LightDismissEventType::Other;
    if (event.type() == UIEvents::EventNames::pointerdown)
        event_type = DOM::RustFFI::LightDismissEventType::PointerDown;
    else if (event.type() == UIEvents::EventNames::pointerup)
        event_type = DOM::RustFFI::LightDismissEventType::PointerUp;
    // NB: The clientX and clientY of a trusted pointer event are its client coordinates.
    DOM::RustFFI::rust_html_run_light_dismiss_activities(target.ptr(), event_type, client.x().to_double(), client.y().to_double());
}

static void set_node_and_ancestors_being_activated(GC::Ptr<DOM::Node> node, bool activated)
{
    // https://drafts.csswg.org/selectors-4/#useraction-pseudos
    for (auto ancestor = node; ancestor; ancestor = ancestor->flat_tree_parent()) {
        if (auto* element = as_if<DOM::Element>(*ancestor)) {
            element->set_being_activated(activated);
            if (element->rendered_in_top_layer())
                break;
        }
    }
}

// https://w3c.github.io/pointerevents/#mapping-for-devices-that-support-hover
EventHandler::DispatchedPointerEvent EventHandler::dispatch_a_pointer_event_for_a_device_that_supports_hover(Layout::BegunRead const& read, PointerEventType type, GC::Ptr<DOM::Node> hit_test_target, RefPtr<Painting::ChromeWidget> chrome_widget, MouseEventCoordinates coordinates, CSSPixelPoint screen_position, CSSPixelPoint movement, unsigned button, unsigned buttons, unsigned modifiers, int click_count)
{
    auto& document = *m_navigable->active_document();
    auto& relevant_settings_object = HTML::relevant_settings_object(document);

    // INTEROP: Other engines fire lostpointercapture at an element that loses the capture to another before the pointer
    //          moves onto the other, so a listener of the event can still take the capture away from it.
    if (GC::Ptr<DOM::Node> capture_target = m_mouse_pointer.capture_target.ptr(); capture_target && capture_target->is_connected() && capture_target != m_mouse_pointer.pending_capture_target.ptr()) {
        m_mouse_pointer.capture_target = nullptr;
        fire_pointer_capture_event(read, m_mouse_pointer, UIEvents::EventNames::lostpointercapture, *capture_target);
        // NB: Dispatching an event may have disturbed the world.
        if (m_navigable->active_document().ptr() != &document)
            return { PointerEventDispatchResult::CancelledByPage, {} };
    }

    // INTEROP: Other engines move the pointer onto an element that is about to capture it before the element gets the
    //          capture, so the boundary events toward it come before gotpointercapture.
    // NB: A boundary event listener can redirect the capture, so this follows the pending capture target until it
    //     settles, a few times at most, so listeners that keep redirecting can't keep it going forever.
    static constexpr size_t MAX_CAPTURE_TARGET_HOVER_MOVES = 4;
    GC::Ptr<DOM::Element> hovered_capture_target;
    for (size_t move = 0; move < MAX_CAPTURE_TARGET_HOVER_MOVES; ++move) {
        GC::Ptr<DOM::Element> pending_capture_target = m_mouse_pointer.pending_capture_target.ptr();
        if (!pending_capture_target || !pending_capture_target->is_connected() || pending_capture_target == m_mouse_pointer.capture_target.ptr() || pending_capture_target == hovered_capture_target)
            break;
        hovered_capture_target = pending_capture_target;
        auto capture_coordinates = coordinates;
        if (auto* pending_capture_target_layout_node = pending_capture_target->layout_node(read))
            capture_coordinates = compute_mouse_event_coordinates(coordinates.visual_viewport_position, coordinates.viewport_position, *pending_capture_target_layout_node);
        track_the_effective_position_of_the_legacy_mouse_pointer(pending_capture_target, DOM::HoverEventData {
                                                                                             .screen_position = screen_position,
                                                                                             .page_offset = capture_coordinates.page_offset,
                                                                                             .viewport_position = capture_coordinates.viewport_position,
                                                                                             .offset = capture_coordinates.offset,
                                                                                             .button = UIEvents::MouseButton::None,
                                                                                             .buttons = buttons,
                                                                                             .modifiers = modifiers,
                                                                                         });
        // NB: Dispatching an event may have disturbed the world.
        if (m_navigable->active_document().ptr() != &document)
            return { PointerEventDispatchResult::CancelledByPage, {} };
    }

    // https://w3c.github.io/pointerevents/#firing-events-using-the-pointerevent-interface
    // 1. If the event is not a gotpointercapture, lostpointercapture, click, auxclick or contextmenu event, run the
    //    process pending pointer capture steps for this PointerEvent.
    if (process_pending_pointer_capture(read, m_mouse_pointer) == PointerCaptureEventsFired::Yes) {
        // NB: Dispatching an event may have disturbed the world.
        if (m_navigable->active_document().ptr() != &document)
            return { PointerEventDispatchResult::CancelledByPage, {} };
        document.update_layout(DOM::UpdateLayoutReason::EventHandlerPointerCaptureEvents);
    }

    // 2. Determine the target at which the event is fired as follows:
    //    - If the pointer capture target override has been set for the pointer, set the target to pointer capture
    //      target override object.
    //    - Otherwise, set the target to the object returned by normal hit test mechanisms.
    GC::Ptr<DOM::Node> node = hit_test_target;
    // https://w3c.github.io/pointerlock/#dfn-pointer-lock-state
    // The pointer-lock target receives all relevant user generated MouseEvent events: namely, all user-generated
    // mousemove, mousedown, mouseup, click, dblclick, auxclick, and wheel [POINTEREVENTS]. No other elements receive
    // these events while in pointer lock state.
    GC::Ptr<DOM::Node> pointer_capture_target = m_mouse_pointer.capture_target.ptr();
    if (auto pointer_lock_target = this->pointer_lock_target())
        pointer_capture_target = pointer_lock_target;
    auto hit_test_coordinates = coordinates;
    if (pointer_capture_target) {
        node = pointer_capture_target;
        // NB: A chrome widget under the pointer, such as a resize handle, is a hit test result as well.
        chrome_widget = nullptr;
        if (auto* pointer_capture_target_layout_node = node->layout_node(read))
            coordinates = compute_mouse_event_coordinates(coordinates.visual_viewport_position, coordinates.viewport_position, *pointer_capture_target_layout_node);
    }

    // https://w3c.github.io/pointerevents/#chorded-button-interactions
    // A press while another button is already pressed, or a release while another stays pressed, fires a pointermove
    // rather than a pointerdown or pointerup. Its compatibility mouse event is still a mousedown or mouseup.
    auto pointer_type = type;
    if ((type == PointerEventType::PointerDown && (buttons & ~button) != 0) || (type == PointerEventType::PointerUp && buttons != 0))
        pointer_type = PointerEventType::PointerMove;

    auto pointer_event_name_for = [](PointerEventType type) {
        switch (type) {
        case PointerEventType::PointerDown:
            return UIEvents::EventNames::pointerdown;
        case PointerEventType::PointerUp:
            return UIEvents::EventNames::pointerup;
        case PointerEventType::PointerMove:
            return UIEvents::EventNames::pointermove;
        case PointerEventType::PointerCancel:
            return UIEvents::EventNames::pointercancel;
        }
        VERIFY_NOT_REACHED();
    };
    auto pointer_event_name = pointer_event_name_for(pointer_type);
    // https://w3c.github.io/pointerevents/#the-button-property
    // Neither buttons nor touch/pen contact changed since last event
    auto pointer_button = type == PointerEventType::PointerMove ? UIEvents::MouseButton::None : static_cast<UIEvents::MouseButton>(button);
    auto pointer_event = UIEvents::create_pointer_event_from_platform_event(HighResolutionTime::current_high_resolution_time(relevant_settings_object), m_navigable->active_window_proxy(), pointer_event_name, screen_position, coordinates.page_offset, coordinates.viewport_position, coordinates.offset, movement, pointer_button, buttons, modifiers);

    // https://w3c.github.io/pointerevents/#dfn-pointercancel
    // The event's cancelable attribute MUST be false.
    if (type == PointerEventType::PointerCancel)
        pointer_event->set_cancelable(false);

    // FIXME: 1. If the isPrimary property for the pointer event to be dispatched is false then dispatch the
    //           pointer event and terminate these steps.

    // 2. If the pointer event to be dispatched is a pointerdown, pointerup or pointermove event, or a
    //    pointerleave event at the window, dispatch compatibility mouse transition events as described in
    //    "Tracking the effective position of the legacy mouse pointer".
    if (type == PointerEventType::PointerDown || type == PointerEventType::PointerUp || type == PointerEventType::PointerMove)
        track_the_effective_position_of_the_legacy_mouse_pointer(node, DOM::HoverEventData {
                                                                           .screen_position = screen_position,
                                                                           .page_offset = coordinates.page_offset,
                                                                           .viewport_position = coordinates.viewport_position,
                                                                           .offset = coordinates.offset,
                                                                           .button = button,
                                                                           .buttons = buttons,
                                                                           .modifiers = modifiers,
                                                                       });

    // AD-HOC: Update the activated state for the pointed-to element.
    if (button == UIEvents::MouseButton::Primary && type != PointerEventType::PointerMove) {
        if (type == PointerEventType::PointerDown)
            set_node_and_ancestors_being_activated(node, true);
        else if (m_mousedown_target)
            set_node_and_ancestors_being_activated(m_mousedown_target.ptr(), false);
    }

    // The events above may have changed layout, and chrome widgets are very likely to touch committed boxes.
    if (chrome_widget || m_captured_chrome_widget)
        document.update_layout(DOM::UpdateLayoutReason::EventHandlerDispatchChromeWidgetEvent);
    // NB: Chrome widgets such as resize handles follow the primary button's own presses and releases, chorded or not.
    dispatch_chrome_widget_pointer_event(chrome_widget, pointer_event_name_for(type), button, coordinates.visual_viewport_position);

    // FIXME: This will be moved to the click event and need to track the targets of the pointerdown and pointerup events.
    //        https://github.com/w3c/pointerevents/pull/460
    light_dismiss_activities(pointer_event, coordinates.viewport_position, *node);

    // 3. Dispatch the pointer event.
    m_mouse_pointer.last_position = PointerEventPosition { coordinates, screen_position };
    m_mouse_pointer.buttons = type == PointerEventType::PointerCancel ? 0 : buttons;
    bool pointer_event_cancelled = !node->dispatch_event(pointer_event);

    // 4. If the pointer event dispatched was pointerdown and event's canceled flag is set, then set the PREVENT MOUSE
    //    EVENT flag for this pointerType.
    if (pointer_type == PointerEventType::PointerDown && pointer_event_cancelled)
        m_mouse_pointer.prevent_mouse_event = true;

    // https://w3c.github.io/pointerevents/#implicit-release-of-pointer-capture
    if (pointer_type == PointerEventType::PointerUp || pointer_type == PointerEventType::PointerCancel) {
        release_pointer_capture_implicitly(read, m_mouse_pointer);

        // After running process pending pointer capture steps, if the pointer supports hover, user agent MUST also
        // send corresponding boundary events necessary to reflect the current position of the pointer with no capture.
        // NB: A cancelled pointer leaves the window, which its caller moves it out of.
        if (pointer_type == PointerEventType::PointerUp && pointer_capture_target && m_navigable->active_document().ptr() == &document) {
            // NB: The listeners of the events above may have invalidated layout.
            document.update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseUp);
            track_the_effective_position_of_the_legacy_mouse_pointer(hit_test_target, DOM::HoverEventData {
                                                                                          .screen_position = screen_position,
                                                                                          .page_offset = hit_test_coordinates.page_offset,
                                                                                          .viewport_position = hit_test_coordinates.viewport_position,
                                                                                          .offset = hit_test_coordinates.offset,
                                                                                          .button = button,
                                                                                          .buttons = buttons,
                                                                                          .modifiers = modifiers,
                                                                                      });
        }
    }

    // 5. If the PREVENT MOUSE EVENT flag is not set for this pointerType and the pointer event dispatched was:
    auto result = PointerEventDispatchResult::MouseEventPrevented;
    if (!m_mouse_pointer.prevent_mouse_event) {
        GC::Ptr<DOM::EventTarget> mouse_event_target = node;
        // https://w3c.github.io/pointerevents/#compatibility-mapping-with-mouse-events
        // [T]he target of any mapped mouse event SHOULD be the same target as the respective pointer event unless the
        // target is no longer participating in its ownerDocument's tree. In this case, the mouse event should be fired
        // at the original target's nearest ancestor node (at the time it was removed from the tree) that still
        // participates in its ownerDocument's tree.
        auto mouse_coordinates = coordinates;
        if (!node->is_connected() && m_removed_legacy_mouse_target_ancestor && !pointer_capture_target) {
            mouse_event_target = m_removed_legacy_mouse_target_ancestor;
            // NB: The offsets of a mouse event are relative to its target.
            node->document().update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseMove);
            if (auto* layout_node = m_removed_legacy_mouse_target_ancestor->layout_node(read))
                mouse_coordinates = compute_mouse_event_coordinates(coordinates.visual_viewport_position, coordinates.viewport_position, *layout_node);
        }
        auto mouse_event_name = [&] {
            switch (type) {
            // - pointerdown, then fire a mousedown event.
            case PointerEventType::PointerDown:
                return UIEvents::EventNames::mousedown;
            // - pointermove, then fire a mousemove event.
            case PointerEventType::PointerMove:
                return UIEvents::EventNames::mousemove;
            // - pointerup, then fire a mouseup event.
            case PointerEventType::PointerUp:
                return UIEvents::EventNames::mouseup;
            // - pointercancel, then fire a mouseup event at the window.
            case PointerEventType::PointerCancel:
                mouse_event_target = node->document().window();
                return UIEvents::EventNames::mouseup;
            }
            VERIFY_NOT_REACHED();
        }();
        auto run_default_activation_behavior = mouse_event_target->dispatch_event(UIEvents::create_mouse_event_from_platform_event(HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*node)), m_navigable->active_window_proxy(), mouse_event_name, screen_position, mouse_coordinates.page_offset, mouse_coordinates.viewport_position, mouse_coordinates.offset, movement, button, buttons, modifiers, click_count));
        m_mouse_pointer.handle_slider_mouse_event(mouse_event_name, mouse_coordinates.viewport_position, button);
        result = run_default_activation_behavior ? PointerEventDispatchResult::RunDefaultActions : PointerEventDispatchResult::CancelledByPage;
    }

    // 6. If the pointer event dispatched was pointerup or pointercancel, clear the PREVENT MOUSE EVENT flag for this
    //    pointerType.
    if (pointer_type == PointerEventType::PointerUp || pointer_type == PointerEventType::PointerCancel)
        m_mouse_pointer.prevent_mouse_event = false;

    return { result, pointer_capture_target };
}

void EventHandler::track_the_effective_position_of_the_legacy_mouse_pointer(GC::Ptr<DOM::Node> target, Optional<DOM::HoverEventData> hover_event_data)
{
    auto& document = *m_navigable->active_document();

    // 1. Let T be the target of the pointerdown, pointerup or pointermove event being dispatched. For the pointerleave
    //    event, unset T.

    // AD-HOC: An event older than a pointer move whose hover the screen showed leaves the pointer where that move went.
    if (m_handling_outdated_input)
        return;
    // https://w3c.github.io/pointerlock/#dfn-pointer-lock-state
    // There will be no dispatching of events that require the concept of a mouse cursor: namely, mouseenter,
    // mouseleave, mouseover, mouseout, drag, and drop.
    if (PointerLock::pointer_lock_target(m_navigable->page()))
        return;
    m_effective_legacy_mouse_pointer_type = PointerType::Mouse;

    // 2. If T and current effective legacy mouse pointer position are both unset or they are equal, terminate these
    //    steps.
    // NB: A primary touch or pen pointer can move the effective legacy mouse pointer position away from the native
    //     mouse pointer's boundary target, so the native pointer's boundary events also need to reach T.
    auto previous_pointer_target = m_native_mouse_hover_target;
    if (m_effective_legacy_mouse_pointer_position == target && previous_pointer_target == target && !m_removed_legacy_mouse_target_ancestor && !m_removed_native_mouse_hover_target_ancestor) {
        // AD-HOC: A hover of the render clock may have told the client of the link in the frame on screen, which may
        //         not be what is under the pointer here. Nothing else would tell the client so, as the target did not
        //         change.
        report_hovered_link_to_client(target);
        return;
    }

    GC::Ptr<DOM::Node> previous_mouse_target = m_effective_legacy_mouse_pointer_position.ptr();
    // NB: A listener of the pointer boundary events may remove the ancestor the mouse boundary events leave from, which
    //     the removal then moves up, see did_remove_nodes_from().
    m_legacy_mouse_boundary_ancestor_in_dispatch = exchange(m_removed_legacy_mouse_target_ancestor, nullptr);
    auto removed_pointer_target_ancestor = exchange(m_removed_native_mouse_hover_target_ancestor, nullptr);

    // 4. Set effective legacy mouse pointer position to T.
    // NB: This is done before the events of step 3, so that a listener that removes T leaves the pointer over the
    //     nearest connected ancestor of T, see did_remove_nodes_from().
    m_effective_legacy_mouse_pointer_position = target;
    m_native_mouse_hover_target = target;

    // 3. Dispatch mouseover, mouseout, mouseenter and mouseleave events as per [UIEVENTS] for a mouse moving from the
    //    current effective legacy mouse pointer position to T. Consider an unset value of either current effective
    //    legacy mouse pointer position or T as an out-of-window mouse position.
    if (previous_mouse_target == previous_pointer_target && !m_legacy_mouse_boundary_ancestor_in_dispatch && !removed_pointer_target_ancestor) {
        document.set_hovered_node(target, hover_event_data);
    } else {
        document.dispatch_boundary_events(previous_pointer_target, target, hover_event_data, DOM::Document::BoundaryEventTypes::Pointer, removed_pointer_target_ancestor);
        document.dispatch_boundary_events(previous_mouse_target, target, hover_event_data, DOM::Document::BoundaryEventTypes::Mouse, exchange(m_legacy_mouse_boundary_ancestor_in_dispatch, nullptr));
    }

    report_hovered_node_to_client(target);
}

void EventHandler::move_effective_legacy_mouse_pointer_position(DOM::Document& document, GC::Ptr<DOM::Node> target, DOM::HoverEventData const& hover_event_data)
{
    GC::Ptr<DOM::Node> previous_target = m_effective_legacy_mouse_pointer_position.ptr();
    auto removed_target_ancestor = exchange(m_removed_legacy_mouse_target_ancestor, nullptr);
    m_effective_legacy_mouse_pointer_position = target;
    document.dispatch_boundary_events(previous_target, target, hover_event_data, DOM::Document::BoundaryEventTypes::Mouse, removed_target_ancestor);
}

// https://w3c.github.io/pointerevents/#firing-events-using-the-pointerevent-interface
// If the previousTarget at any point will no longer be connected, update the previousTarget to the nearest still
// connected parent following the event path corresponding to dispatching events to the previousTarget, and set the
// needsOverEvent flag to true.
void EventHandler::did_remove_nodes_from(DOM::Node& parent)
{
    // NB: The nodes left a connected parent, so a target that is no longer connected was among them or under them.
    auto is_removed = [](GC::Ptr<DOM::Node> node) { return node && !node->is_connected(); };
    auto additional_pointer_hover_was_removed = [&] {
        for (auto const& entry : m_additional_pointers) {
            auto const& pointer = entry.value->state;
            if (is_removed(pointer.hovered_node.ptr()) || is_removed(pointer.removed_hovered_node_ancestor.ptr()))
                return true;
        }
        return false;
    };
    if (!is_removed(m_effective_legacy_mouse_pointer_position.ptr()) && !is_removed(m_native_mouse_hover_target.ptr())
        && !is_removed(m_removed_legacy_mouse_target_ancestor.ptr()) && !is_removed(m_removed_native_mouse_hover_target_ancestor.ptr())
        && !is_removed(m_legacy_mouse_boundary_ancestor_in_dispatch.ptr()) && !additional_pointer_hover_was_removed())
        return;

    // NB: The event path of a child of a shadow root goes on to its host.
    GC::Ref<DOM::Node> ancestor = parent;
    if (auto* shadow_root = as_if<DOM::ShadowRoot>(parent); shadow_root && shadow_root->host())
        ancestor = *shadow_root->host();

    if (is_removed(m_effective_legacy_mouse_pointer_position.ptr()) || is_removed(m_removed_legacy_mouse_target_ancestor.ptr())) {
        m_effective_legacy_mouse_pointer_position = nullptr;
        m_removed_legacy_mouse_target_ancestor = ancestor;
    }
    if (is_removed(m_native_mouse_hover_target.ptr()) || is_removed(m_removed_native_mouse_hover_target_ancestor.ptr())) {
        m_native_mouse_hover_target = nullptr;
        m_removed_native_mouse_hover_target_ancestor = ancestor;
    }
    if (is_removed(m_legacy_mouse_boundary_ancestor_in_dispatch.ptr()))
        m_legacy_mouse_boundary_ancestor_in_dispatch = ancestor;
    for (auto const& entry : m_additional_pointers) {
        auto& pointer = entry.value->state;
        if (is_removed(pointer.hovered_node.ptr()) || is_removed(pointer.removed_hovered_node_ancestor.ptr())) {
            pointer.hovered_node = nullptr;
            pointer.removed_hovered_node_ancestor = ancestor;
        }
    }
}

// AD-HOC: Notify the WebView client about hovered text/links.
void EventHandler::report_hovered_node_to_client(GC::Ptr<DOM::Node> target)
{
    auto& page = m_navigable->page();

    // https://html.spec.whatwg.org/multipage/dom.html#the-title-attribute
    // User agents should inform the user when elements have advisory information, otherwise the information would not
    // be discoverable.
    // https://html.spec.whatwg.org/multipage/rendering.html#the-title-attribute-2
    // User agents are expected to expose the advisory information of elements upon user request, and to make the user
    // aware of the presence of such information.
    // On interactive graphical systems where the user can use a pointing device, this could take the form of a
    // tooltip.
    // NB: Text under the pointer has no advisory information of its own, so the element the text is in supplies it.
    Utf16String advisory_information;
    if (target) {
        auto const* element = as_if<DOM::Element>(*target);
        if (!element)
            element = target->flat_tree_parent_element();
        if (element)
            advisory_information = element->advisory_information();
    }
    if (!advisory_information.is_empty()) {
        page.client().page_did_enter_tooltip_area(advisory_information.to_byte_string());
        page.set_is_in_tooltip_area(true);
    } else if (page.is_in_tooltip_area()) {
        page.client().page_did_leave_tooltip_area();
        page.set_is_in_tooltip_area(false);
    }

    report_hovered_link_to_client(target);
}

void EventHandler::report_hovered_link_to_client(GC::Ptr<DOM::Node> target)
{
    auto& page = m_navigable->page();

    // With no target, the pointer is over nothing of this handler's document: It left the view, or the iframe this
    // handler is for, or the document is going away. So, end only a link asked for over this document. Another
    // document's link stands — e.g., one of the page around an iframe the pointer just left, which a hover of the render
    // clock may have reported before this handler heard that the pointer left.
    if (!target) {
        if (auto document = m_navigable->active_document())
            page.hover_link().withdraw(document->unique_id());
        if (page.hover_reporting_navigable() == m_navigable)
            page.set_hover_reporting_navigable({}, nullptr);
        return;
    }

    Optional<URL::URL> hovered_link_url;
    // NB: A link in editable content is text to edit, which clicking does not follow.
    auto const* hovered_link_element = target->enclosing_link_element();
    if (hovered_link_element && !hovered_link_element->is_editable_or_editing_host())
        hovered_link_url = target->document().encoding_parse_url(hovered_link_element->hyperlink_href());
    page.hover_link().request(move(hovered_link_url), target->document().unique_id());

    // Whatever the client shows now, this handler reported — so the hover is this handler's to end.
    GC::Ptr<HTML::LocalNavigable> hover_reporting_navigable;
    if (page.hover_link().has_link() || page.is_in_tooltip_area())
        hover_reporting_navigable = m_navigable;
    page.set_hover_reporting_navigable({}, hover_reporting_navigable);
}

void EventHandler::reset_hover_for_document_replacement(Badge<HTML::LocalNavigable>)
{
    // The effective position is a node in the outgoing document. Forget it without dispatching boundary events into
    // that document: The pointer didn't move; the document under it is going away. And if the link or tooltip the
    // client shows is this handler's report, it's the outgoing document's too, and stays up until the pointer's next
    // move. So, report it gone now. Another handler's report stands: The pointer rests in that handler's document, and
    // this document (an iframe the pointer once passed through, e.g.) is going away underneath it.
    m_effective_legacy_mouse_pointer_position = nullptr;
    m_effective_legacy_mouse_pointer_type = PointerType::Mouse;
    m_native_mouse_hover_target = nullptr;
    m_removed_legacy_mouse_target_ancestor = nullptr;
    m_removed_native_mouse_hover_target_ancestor = nullptr;
    m_wheel_event_target_latch.clear();
    // A capture in the outgoing document ends with it, with no lostpointercapture event into that document.
    m_mouse_pointer.pending_capture_target = nullptr;
    m_mouse_pointer.capture_target = nullptr;
    m_mouse_pointer.buttons = 0;
    m_additional_pointers.clear();
    // A hover of the render clock shows the frame on screen, which may be of the outgoing document for a while yet. It
    // must not bring back a link of that document once the client has heard that the hover ended.
    auto document = m_navigable->active_document();
    if (document)
        document->hover_link_reporter().retire();
    if (m_navigable->page().hover_reporting_navigable() == m_navigable)
        report_hovered_node_to_client(nullptr);
    // A hover of the render clock may have told of a link there, of which no handler has heard yet.
    if (document)
        m_navigable->page().hover_link().withdraw(document->unique_id());
}

void EventHandler::record_last_known_mouse_position(CSSPixelPoint visual_viewport_position, CSSPixelPoint screen_position, unsigned buttons, unsigned modifiers)
{
    // An outdated event leaves the pointer where the newer move went, but tells of the buttons and modifiers held now.
    m_last_known_mouse_buttons = buttons;
    m_last_known_mouse_modifiers = modifiers;
    if (m_handling_outdated_input)
        return;
    m_last_known_mouse_visual_viewport_position = visual_viewport_position;
    m_last_known_mouse_screen_position = screen_position;
}

void EventHandler::dispatch_chrome_widget_pointer_event(RefPtr<Painting::ChromeWidget> target, Utf16FlyString const& type, unsigned button, CSSPixelPoint visual_viewport_position)
{
    if (m_captured_chrome_widget) {
        if (m_captured_chrome_widget->handle_pointer_event(type, button, visual_viewport_position) == Painting::MouseAction::CaptureInput)
            return;
        m_captured_chrome_widget = nullptr;
    }

    if (target && target->handle_pointer_event(type, button, visual_viewport_position) == Painting::MouseAction::CaptureInput)
        m_captured_chrome_widget = target;
}

static Gfx::Cursor resolve_cursor(Layout::NodeWithStyle const& layout_node, Layout::NodeWithStyle const* cursor_values_owner, ReadonlySpan<CSS::ComputedValuesFFI::ComputedCursor> cursor_data, Gfx::StandardCursor auto_cursor)
{
    ReadonlySpan<RefPtr<CSS::CursorStyleValue const>> cursor_style_values;
    if (cursor_values_owner)
        cursor_style_values = cursor_values_owner->cursor_style_values();
    for (size_t index = 0; index < cursor_data.size(); ++index) {
        auto const& cursor = cursor_data[index];
        if (!cursor.is_cursor_value) {
            auto predefined = static_cast<CSS::CursorPredefined>(cursor.predefined);
            if (predefined == CSS::CursorPredefined::Auto)
                return auto_cursor;
            return css_to_gfx_cursor(predefined);
        }
        auto cursor_style_value = index < cursor_style_values.size() ? cursor_style_values[index] : nullptr;
        if (!cursor_style_value)
            cursor_style_value = CSS::ComputedValues::InheritedUIValues::cursor_style_value(cursor);
        VERIFY(cursor_style_value);
        GC::Ptr<HTML::DecodedImageData> decoded_image_data;
        if (auto const* observer = cursor_values_owner ? cursor_values_owner->cursor_image_observer(index) : nullptr)
            decoded_image_data = observer->decoded_image_data();
        if (auto image_cursor = cursor_style_value->make_image_cursor(layout_node, decoded_image_data); image_cursor.has_value())
            return image_cursor.release_value();
    }

    // We should never get here
    return Gfx::StandardCursor::None;
}

// https://drafts.csswg.org/css-ui/#valdef-cursor-auto
// The UA determines the cursor to display based on the current context: auto behaves as text over selectable text or
// editable elements, and default otherwise.
// NB: All of a text control is the text that can be edited, including any part of it its value doesn't reach, and the
//     parts of its shadow tree.
static bool is_over_text_control(DOM::Node const& node)
{
    DOM::Node const* control = &node;
    if (auto shadow_root = node.containing_shadow_root(); shadow_root && shadow_root->is_user_agent_internal())
        control = shadow_root->host();
    if (auto const* input = as_if<HTML::HTMLInputElement>(control))
        return input->has_selectable_text();
    return is<HTML::HTMLTextAreaElement>(control);
}

void EventHandler::update_cursor(Layout::BegunRead const& read, Layout::Node const* layout_node, GC::Ptr<DOM::Node> host_element,
    Layout::Node const* dispatch_layout_node, RefPtr<Painting::ChromeWidget> chrome_widget, bool hit_text_fragment)
{
    // AD-HOC: Update the cursor image based on the CSS rules before the steps terminate if the target hasn't changed.
    auto cursor = [&] -> Gfx::Cursor {
        if (chrome_widget) {
            if (auto cursor_override = chrome_widget->cursor(); cursor_override.has_value())
                return css_to_gfx_cursor(cursor_override.value());
        }

        if (layout_node) {
            Layout::Node const* host_layout_node = host_element ? host_element->layout_node(read) : nullptr;
            // NB: Text dispatches to its parent element in the flat tree, which has no box of its own when it is
            //     `display: contents`. The cursor over the text then resolves against the box the text is in.
            if (!host_layout_node && hit_text_fragment)
                host_layout_node = dispatch_layout_node;
            auto const& node_with_style = as<Layout::NodeWithStyle>(*layout_node);
            auto const* cursor_values_owner = &node_with_style;
            auto cursor_data = cursor_values_owner->cursor();

            auto* host_node_with_style = host_layout_node ? as_if<Layout::NodeWithStyle>(*host_layout_node) : nullptr;
            auto is_selectable_text_fragment = hit_text_fragment
                && host_layout_node
                && host_layout_node->user_select_used_value() != CSS::UserSelect::None;

            if (is_selectable_text_fragment || host_element->is_editable_or_editing_host() || is_over_text_control(*host_element)) {
                if (host_node_with_style)
                    return resolve_cursor(*host_node_with_style, cursor_values_owner, cursor_data, Gfx::StandardCursor::IBeam);
                return resolve_cursor(*node_with_style.parent(), cursor_values_owner, cursor_data, Gfx::StandardCursor::IBeam);
            }
            if (host_element && host_element->is_element() && host_node_with_style)
                return resolve_cursor(*host_node_with_style, cursor_values_owner, cursor_data, Gfx::StandardCursor::Arrow);

            // AD-HOC: Area elements are never rendered, so they have no layout node of their own to resolve a cursor
            //         from. Resolve the cursor from the area's computed values instead, falling back to the layout
            //         node of the image that renders the area's image map for image cursors.
            if (auto const* area_element = as_if<HTML::HTMLAreaElement>(host_element.ptr())) {
                if (auto area_computed_values = area_element->computed_style(); area_computed_values)
                    return resolve_cursor(node_with_style, nullptr, area_computed_values->cursor(), Gfx::StandardCursor::Arrow);
            }
        }

        return Gfx::StandardCursor::Arrow;
    }();

    m_navigable->page().cursor().request(cursor);
}

bool EventHandler::has_committed_root_box() const
{
    auto document = m_navigable->active_document();
    return document && document->has_committed_viewport_box();
}

void EventHandler::stop_middle_button_scroll()
{
    if (!m_middle_button_scroll_handler)
        return;
    m_middle_button_scroll_handler->request_indicator_repaint();
    m_middle_button_scroll_handler = nullptr;
    if (m_navigable->page().middle_button_scrolling_navigable().ptr() == m_navigable.ptr())
        m_navigable->page().set_middle_button_scrolling_navigable({}, nullptr);
}

void EventHandler::update_middle_button_scroll(Badge<Page>, CSSPixelPoint screen_position)
{
    if (m_middle_button_scroll_handler)
        m_middle_button_scroll_handler->update_mouse_screen_position(screen_position);
}

// A press anywhere ends a middle button scroll.
void EventHandler::end_middle_button_scroll_for_press(Badge<Page>)
{
    stop_middle_button_scroll();
}

// So does the release of the middle button that a scroll was dragged with.
void EventHandler::end_middle_button_scroll_after_release_elsewhere(Badge<Page>, u32 button)
{
    if (button == UIEvents::MouseButton::Middle && m_middle_button_scroll_handler && m_middle_button_scroll_handler->mouse_has_moved_beyond_dead_zone())
        stop_middle_button_scroll();
}

void EventHandler::release_held_scroll_key()
{
    m_held_scroll_key.clear();
    m_scroll_key_gesture_hold = nullptr;
}

void EventHandler::clear_per_test_input_state()
{
    clear_mousedown_tracking();
    stop_updating_selection();
    release_held_scroll_key();
    stop_middle_button_scroll();

    m_mouse_pointer = {};
    m_additional_pointers.clear();
    m_last_mousedown_target = nullptr;
    m_nested_navigable_under_pointer = nullptr;
    m_captured_chrome_widget = nullptr;
    m_effective_legacy_mouse_pointer_position = nullptr;
    m_effective_legacy_mouse_pointer_type = PointerType::Mouse;
    m_native_mouse_hover_target = nullptr;
    m_removed_legacy_mouse_target_ancestor = nullptr;
    m_removed_native_mouse_hover_target_ancestor = nullptr;
    if (auto operation = exchange(m_drag_and_drop_operation, nullptr))
        web_html_abandon_drag_and_drop(*operation);
    m_mousemove_previous_screen_position.clear();
    m_visual_animation_sample_time_nanoseconds.clear();
    m_last_known_mouse_visual_viewport_position.clear();
    m_last_known_mouse_screen_position = {};
    m_last_known_mouse_buttons = 0;
    m_last_known_mouse_modifiers = 0;
    if (auto document = m_navigable->active_document()) {
        if (auto* arena = document->layout_node_arena_if_created())
            Layout::RustFFI::document_host_forget_pointer_for_testing(arena->host());
    }
    m_hover_may_be_stale = false;
    m_wheel_event_target_latch.clear();
    m_navigable->page().clear_context_menu_request();
}

void EventHandler::clear_hover_for_next_test()
{
    // A test's screenshot can still show its hover after the test is done, so only the reset before the next test
    // clears it. That reset isn't pointer motion, so it dispatches no boundary events.
    if (auto document = m_navigable->active_document())
        document->dispatch_boundary_events(nullptr, nullptr, {}, DOM::Document::BoundaryEventTypes::All);
    report_hovered_node_to_client(nullptr);
}

}
