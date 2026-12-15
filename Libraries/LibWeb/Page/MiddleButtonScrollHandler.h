/*
 * Copyright (c) 2026, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/OwnPtr.h>
#include <LibGC/Cell.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/UserScrollGestureHold.h>
#include <LibWebCommon/PixelUnits.h>

namespace Web {

class MiddleButtonScrollHandler {
public:
    AK_ALLOC_WITH_KMALLOC;

    // The elements a middle button scroll scrolls horizontally and vertically, either of which can be missing.
    struct Scrollers {
        GC::Ptr<DOM::Element> horizontal;
        GC::Ptr<DOM::Element> vertical;
    };

    MiddleButtonScrollHandler(DOM::Document&, Scrollers, CSSPixelPoint origin, CSSPixelPoint screen_origin);
    ~MiddleButtonScrollHandler();

    void visit_edges(GC::Cell::Visitor&) const;

    static Optional<Scrollers> find_scrollers(DOM::Document&, Layout::Node&);

    void update_mouse_screen_position(CSSPixelPoint screen_position);
    void perform_tick(double frame_timestamp);
    void request_indicator_repaint();

    CSSPixelPoint origin() const { return m_origin; }
    bool mouse_has_moved_beyond_dead_zone() const { return m_mouse_has_moved_beyond_dead_zone; }

private:
    GC::Ref<DOM::Document> m_document;
    Scrollers m_scrollers;
    CSSPixelPoint m_origin;

    // The speed follows the pointer's distance from where the scroll started, measured on the screen: Wherever the
    // pointer moves (over a nested document, e.g.), its screen position is known.
    CSSPixelPoint m_screen_origin;
    CSSPixelPoint m_mouse_screen_position;
    Optional<double> m_last_frame_time;
    CSSPixelPoint m_fractional_delta;
    // One hold for each axis's scroller, since the two can be in different documents.
    HTML::OwnUserScrollGestureHold m_horizontal_scroll_gesture_hold;
    HTML::OwnUserScrollGestureHold m_vertical_scroll_gesture_hold;
    bool m_mouse_has_moved_beyond_dead_zone { false };
};

}
