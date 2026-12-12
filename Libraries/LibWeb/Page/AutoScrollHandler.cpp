/*
 * Copyright (c) 2026, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentFragment.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Page/AutoScrollHandler.h>
#include <LibWeb/Page/EventHandler.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/BoxViews.h>

namespace Web {

static constexpr int auto_scroll_interval_ms = 16;

// What an auto scroll does with the pointer at `mouse_position` over the scrollport of `layout_node`, if it has one.
static Optional<Layout::RustFFI::FfiAutoScrollStep> auto_scroll_step(HTML::LocalNavigable& navigable, Layout::Node const& layout_node, CSSPixelPoint mouse_position)
{
    Layout::RustFFI::FfiAutoScrollStep step {};
    auto viewport_size = navigable.viewport_size();
    if (!Layout::RustFFI::layout_script_auto_scroll_step(layout_node.document_host(), Painting::committed_row_slot(layout_node), Painting::viewport_mapping(layout_node.document()), &viewport_size, &mouse_position, &step))
        return {};
    return step;
}

AutoScrollHandler::AutoScrollHandler(HTML::LocalNavigable& navigable, DOM::Element& container)
    : m_navigable(navigable)
    , m_container_element(container)
{
}

AutoScrollHandler::~AutoScrollHandler() = default;

void AutoScrollHandler::visit_edges(GC::Cell::Visitor& visitor) const
{
    visitor.visit(m_navigable);
    visitor.visit(m_container_element);
}

Optional<CSSPixelRect> AutoScrollHandler::scrollport_in_viewport(Layout::BegunRead const& read) const
{
    auto* layout_node = auto_scroll_layout_node(read, m_container_element);
    if (!layout_node)
        return {};
    auto step = auto_scroll_step(m_navigable, *layout_node, m_mouse_position);
    if (!step.has_value())
        return {};
    return step->scrollport;
}

CSSPixelPoint AutoScrollHandler::process(CSSPixelPoint mouse_position)
{
    m_mouse_position = mouse_position;

    Layout::ForcedReadScope read { m_container_element->document() };
    m_container_element->document().update_layout(DOM::UpdateLayoutReason::AutoScrollSelection);

    auto* layout_node = auto_scroll_layout_node(read, m_container_element);
    if (!layout_node)
        return mouse_position;

    auto step = auto_scroll_step(m_navigable, *layout_node, mouse_position);
    if (!step.has_value())
        return mouse_position;
    if (!step->scrolls) {
        deactivate();
        return mouse_position;
    }

    activate();
    return constrained(mouse_position, step->scrollport);
}

GC::Ptr<DOM::Element> AutoScrollHandler::find_scrollable_ancestor(Layout::Node const& layout_node)
{
    auto const* scrollable_box = Painting::first_wheel_scrollable_box_in_containing_block_chain(layout_node);
    if (!scrollable_box)
        return {};

    // The viewport is always a potential scroll container, but may not report has_scrollable_overflow() and its DOM
    // node is Document (not Element).
    if (scrollable_box->is_viewport())
        return const_cast<DOM::Element*>(scrollable_box->document().scrolling_element().ptr());

    return const_cast<DOM::Element*>(as_if<DOM::Element>(scrollable_box->dom_node()));
}

// Returns the layout node that manages the scrollport for an auto-scroll container element. When the element is the
// document's scrolling element, the viewport node is the scroll container.
Layout::Node* AutoScrollHandler::auto_scroll_layout_node(Layout::BegunRead const& read, DOM::Element& element)
{
    Layout::Node* layout_node = element.layout_node(read);
    if (element.document().scrolling_element().ptr() == &element)
        layout_node = element.document().layout_node(read);
    return layout_node && Painting::has_committed_box(*layout_node) ? layout_node : nullptr;
}

void AutoScrollHandler::activate()
{
    m_active = true;

    // Moving the mouse back inside the scrollport pauses the scrolling without ending the selection drag it belongs
    // to, so the hold outlives deactivation and is released when the handler is torn down.
    if (!m_scroll_gesture_hold)
        m_scroll_gesture_hold = make<HTML::UserScrollGestureHold>(m_navigable);
}

void AutoScrollHandler::deactivate()
{
    m_active = false;
    m_fractional_delta = {};
}

void AutoScrollHandler::perform_tick()
{
    if (!m_active)
        return;

    if (!m_navigable->event_handler().is_handling_mouse_selection()) {
        deactivate();
        return;
    }

    // NB: The navigable may have navigated away from the container's document, whose boxes it no longer shows.
    auto& document = *m_navigable->active_document();
    if (&m_container_element->document() != &document) {
        deactivate();
        return;
    }
    Layout::ForcedReadScope read { document };
    document.update_layout(DOM::UpdateLayoutReason::AutoScrollSelection);

    auto* layout_node = auto_scroll_layout_node(read, m_container_element);
    if (!layout_node || !document.has_committed_viewport_box()) {
        deactivate();
        return;
    }

    auto step = auto_scroll_step(m_navigable, *layout_node, m_mouse_position);
    if (!step.has_value() || !step->scrolls) {
        deactivate();
        return;
    }

    auto elapsed_seconds = static_cast<double>(auto_scroll_interval_ms) / 1000.0;
    auto speed = step->speed;

    // Accumulate sub-pixel deltas across ticks, since scroll_by() only accepts whole pixels.
    m_fractional_delta += CSSPixelPoint {
        speed.x() * CSSPixels(elapsed_seconds),
        speed.y() * CSSPixels(elapsed_seconds),
    };
    int scroll_x = m_fractional_delta.x().to_int();
    int scroll_y = m_fractional_delta.y().to_int();
    m_fractional_delta -= CSSPixelPoint { scroll_x, scroll_y };

    if (auto stable_node_id = Painting::async_scroll_node_stable_id(*layout_node); stable_node_id.has_value() && m_scroll_gesture_hold)
        m_scroll_gesture_hold->hold(stable_node_id.value());
    m_navigable->note_user_scroll_input_intent(Compositing::SnapSelectionStrategy::Type::EndPosition);
    if (Painting::scroll_by(*layout_node, scroll_x, scroll_y) == Painting::ScrollHandled::No)
        return;

    DOM::RustFFI::MouseSelectionInput input {};
    input.point = constrained(m_mouse_position, step->scrollport);
    (void)m_navigable->event_handler().run_mouse_selection_step(document, DOM::RustFFI::MouseSelectionStep::Extend, input);
}

}
