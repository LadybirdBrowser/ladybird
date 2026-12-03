/*
 * Copyright (c) 2026, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Math.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/NavigableContainer.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Layout/Viewport.h>
#include <LibWeb/Page/AutoScrollHandler.h>
#include <LibWeb/Page/MiddleButtonScrollHandler.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/Painting/Scrolling.h>

namespace Web {

static constexpr double DEAD_ZONE_RADIUS { 15 };
static constexpr double MAX_FRAME_INTERVAL_MS = 100.0;

static double scroll_speed_for_distance(double distance)
{
    // Firefox's default acceleration curve gives a scroll delta per 20ms, with a 12px dead zone on each axis.
    static constexpr double AXIS_DEAD_ZONE = 12.0;

    auto normalized_distance = AK::abs(distance) / AXIS_DEAD_ZONE;
    if (normalized_distance <= 1.0)
        return 0.0;

    auto delta = normalized_distance * AK::sqrt(normalized_distance) - 1.0;
    auto speed = delta * (1000.0 / 20.0);
    return distance < 0.0 ? -speed : speed;
}

MiddleButtonScrollHandler::MiddleButtonScrollHandler(DOM::Document& document, Scrollers scrollers, CSSPixelPoint origin, CSSPixelPoint screen_origin)
    : m_document(document)
    , m_scrollers(scrollers)
    , m_origin(origin)
    , m_screen_origin(screen_origin)
    , m_mouse_screen_position(screen_origin)
{
    request_indicator_repaint();
}

// The handler can die along with its navigable in a GC sweep, after its element and document are already gone — so
// the destructor must not touch them. Instead, EventHandler asks for the repaint when it stops the scroll.
MiddleButtonScrollHandler::~MiddleButtonScrollHandler() = default;

void MiddleButtonScrollHandler::request_indicator_repaint()
{
    static_cast<DOM::Node&>(*m_document).set_needs_repaint(InvalidateDisplayList::PaintCommands);
}

void MiddleButtonScrollHandler::visit_edges(JS::Cell::Visitor& visitor) const
{
    visitor.visit(m_document);
    visitor.visit(m_scrollers.horizontal);
    visitor.visit(m_scrollers.vertical);
}

// For each axis, the nearest box under the pointer, the one at the pointer included, that the wheel can scroll along
// it. So a vertical drag over a box that only scrolls sideways scrolls the page. A nested document that has none passes
// the search on to the document it's nested in, from its container on.
static GC::Ptr<DOM::Element> find_scroller_along(DOM::Document& document, Layout::Node& layout_node, Gfx::Orientation axis)
{
    bool chain_passes_scrolls_on = false;
    if (auto* box = Painting::first_wheel_scrollable_box_along_axis_in_containing_block_chain(layout_node, axis, chain_passes_scrolls_on)) {
        if (box->is_viewport())
            return const_cast<DOM::Element*>(document.scrolling_element().ptr());
        return as_if<DOM::Element>(box->dom_node());
    }
    if (!chain_passes_scrolls_on)
        return {};
    auto navigable = document.navigable();
    if (!navigable || !navigable->container())
        return {};
    auto& container = *navigable->container();
    auto& parent_document = container.document();
    Layout::ForcedReadScope read { parent_document };
    parent_document.update_layout(DOM::UpdateLayoutReason::EventHandlerHandleMouseDown);
    if (auto* container_layout_node = container.layout_node(read))
        return find_scroller_along(parent_document, *container_layout_node, axis);
    return {};
}

Optional<MiddleButtonScrollHandler::Scrollers> MiddleButtonScrollHandler::find_scrollers(DOM::Document& document, Layout::Node& layout_node)
{
    Scrollers scrollers {
        .horizontal = find_scroller_along(document, layout_node, Gfx::Orientation::Horizontal),
        .vertical = find_scroller_along(document, layout_node, Gfx::Orientation::Vertical),
    };
    if (!scrollers.horizontal && !scrollers.vertical)
        return {};
    return scrollers;
}

// NB: A drag out of the dead zone counts as soon as the pointer gets there, so that releasing the button ends the
//     scroll even before a rendering update has scrolled anything.
void MiddleButtonScrollHandler::update_mouse_screen_position(CSSPixelPoint screen_position)
{
    m_mouse_screen_position = screen_position;
    auto distance_x = (m_mouse_screen_position.x() - m_screen_origin.x()).to_double();
    auto distance_y = (m_mouse_screen_position.y() - m_screen_origin.y()).to_double();
    if (AK::hypot(distance_x, distance_y) >= DEAD_ZONE_RADIUS)
        m_mouse_has_moved_beyond_dead_zone = true;
}

void MiddleButtonScrollHandler::perform_tick(double frame_timestamp)
{
    auto elapsed_ms = clamp(frame_timestamp - m_last_frame_time.value_or(frame_timestamp), 0.0, MAX_FRAME_INTERVAL_MS);
    m_last_frame_time = frame_timestamp;

    auto distance_x = (m_mouse_screen_position.x() - m_screen_origin.x()).to_double();
    auto distance_y = (m_mouse_screen_position.y() - m_screen_origin.y()).to_double();

    if (auto distance = AK::hypot(distance_x, distance_y); distance < DEAD_ZONE_RADIUS)
        return;

    m_mouse_has_moved_beyond_dead_zone = true;

    auto elapsed_seconds = elapsed_ms / 1000.0;

    m_fractional_delta += CSSPixelPoint {
        CSSPixels(scroll_speed_for_distance(distance_x) * elapsed_seconds),
        CSSPixels(scroll_speed_for_distance(distance_y) * elapsed_seconds),
    };

    auto scroll_x = m_fractional_delta.x().to_int();
    auto scroll_y = m_fractional_delta.y().to_int();
    m_fractional_delta -= CSSPixelPoint { scroll_x, scroll_y };

    auto scroll = [&](DOM::Element& scroller, OwnPtr<HTML::UserScrollGestureHold>& scroll_gesture_hold, int delta_x, int delta_y) {
        auto& document = scroller.document();
        Layout::ForcedReadScope read { document };
        document.update_layout(DOM::UpdateLayoutReason::AutoScrollSelection);
        auto* layout_node = AutoScrollHandler::auto_scroll_layout_node(read, scroller);
        if (!layout_node)
            return;
        if (auto navigable = document.navigable()) {
            // Middle button scrolling is one scroll gesture that runs until the mode it belongs to is exited, rather
            // than until it runs out of scrolls, so it is held open for as long as this handler lives.
            if (!scroll_gesture_hold)
                scroll_gesture_hold = make<HTML::UserScrollGestureHold>(*navigable);
            if (auto stable_node_id = Painting::async_scroll_node_stable_id(*layout_node); stable_node_id.has_value())
                scroll_gesture_hold->hold(stable_node_id.value());
            navigable->note_user_scroll_input_intent(Compositing::SnapSelectionStrategy::Type::EndPosition);
        }
        Painting::scroll_by(*layout_node, delta_x, delta_y);
    };

    if (m_scrollers.horizontal == m_scrollers.vertical) {
        scroll(*m_scrollers.vertical, m_vertical_scroll_gesture_hold, scroll_x, scroll_y);
        return;
    }
    if (m_scrollers.horizontal)
        scroll(*m_scrollers.horizontal, m_horizontal_scroll_gesture_hold, scroll_x, 0);
    if (m_scrollers.vertical)
        scroll(*m_scrollers.vertical, m_vertical_scroll_gesture_hold, 0, scroll_y);
}

}
