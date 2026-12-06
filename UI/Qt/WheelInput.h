/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWebCommon/Page/InputEvent.h>

#include <QPointF>

class QWheelEvent;

namespace Ladybird {

struct WheelDelta {
    QPointF delta;
    QPointF tick_120ths;
    Web::WheelDeltaPrecision precision { Web::WheelDeltaPrecision::Discrete };
};

// How far a wheel event scrolls the page, in the page's directions: Positive values scroll right and down. Shift turns
// a vertical wheel sideways.
WheelDelta wheel_delta_from_qt_event(QWheelEvent const&);

bool wheel_event_scrolls_continuously(QWheelEvent const&);

}
