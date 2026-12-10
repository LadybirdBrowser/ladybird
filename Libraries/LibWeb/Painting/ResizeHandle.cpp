/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/WeakInlines.h>
#include <LibWeb/CSS/CSSStyleProperties.h>
#include <LibWeb/CSS/PropertyID.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/Painting/ResizeHandle.h>
#include <LibWeb/UIEvents/EventNames.h>
#include <LibWebCommon/UIEvents/MouseButton.h>

namespace Web::Painting {

NonnullRefPtr<ResizeHandle> ResizeHandle::create(Layout::NodeArena& arena, Compositing::RustFFI::NodeSlotId slot)
{
    return adopt_ref(*new ResizeHandle(arena, slot));
}

ResizeHandle::ResizeHandle(Layout::NodeArena& arena, Compositing::RustFFI::NodeSlotId slot)
    : ChromeWidget(arena, slot)
    , m_element(as<DOM::Element>(*layout_node()->dom_node()))
{
}

Optional<CSS::CursorPredefined> ResizeHandle::cursor() const
{
    auto* node = layout_node();
    if (!node)
        return {};
    auto axes = physical_resize_axes(*node);
    if (axes.vertical) {
        if (axes.horizontal) {
            if (Layout::RustFFI::layout_row_paintable_is_chrome_mirrored(node->document_host(), committed_row_slot(*node)))
                return CSS::CursorPredefined::SwResize;
            return CSS::CursorPredefined::SeResize;
        }
        return CSS::CursorPredefined::NsResize;
    }
    return CSS::CursorPredefined::EwResize;
}

// https://drafts.csswg.org/css-ui#resize
static void resize_element(DOM::Element& element, CSSPixelPoint pointer_down_origin, CSSPixelSize initial_border_box_size, CSSPixelPoint pointer_position)
{
    Layout::ForcedReadScope read { element.document() };
    auto const* layout_node = element.layout_node(read);
    if (!layout_node)
        return;
    auto delta = pointer_position - pointer_down_origin;
    CSSPixelSize size;
    if (!Layout::RustFFI::layout_script_resized_size(layout_node->document_host(), committed_row_slot(*layout_node), &initial_border_box_size, &delta, &size))
        return;

    auto style = element.style();
    auto width_str = Utf16String::formatted("{:.2f}px", max(0.0, size.width().to_double()));
    auto height_str = Utf16String::formatted("{:.2f}px", max(0.0, size.height().to_double()));

    MUST(style->set_property(CSS::PropertyID::Width, width_str.utf16_view()));
    MUST(style->set_property(CSS::PropertyID::Height, height_str.utf16_view()));
}

MouseAction ResizeHandle::handle_pointer_event(Utf16FlyString const& type, unsigned button, CSSPixelPoint visual_viewport_position)
{
    if (type == UIEvents::EventNames::pointermove) {
        if (!m_resize_action)
            return MouseAction::None;
    } else if (button != UIEvents::MouseButton::Primary) {
        // NB: Another button pressed or released during a resize leaves the resize going, until primary is released.
        return m_resize_action ? MouseAction::CaptureInput : MouseAction::None;
    }

    auto element = m_element.ptr();
    if (!element || !element->is_connected()) {
        m_resize_action.clear();
        return MouseAction::None;
    }

    if (!m_resize_action) {
        CSSPixelSize initial_border_box_size;
        Layout::ForcedReadScope read { element->document() };
        if (auto const* layout_node = element->layout_node(read); layout_node && has_committed_box(*layout_node))
            initial_border_box_size = absolute_border_box_rect(*layout_node).size();
        m_resize_action = make<ResizeAction>(visual_viewport_position, initial_border_box_size);
    } else {
        resize_element(*element, m_resize_action->pointer_down_origin, m_resize_action->initial_border_box_size, visual_viewport_position);
    }

    if (type == UIEvents::EventNames::pointerup) {
        m_resize_action.clear();
        return MouseAction::None;
    }

    return MouseAction::CaptureInput;
}

}
