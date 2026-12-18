/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <QRect>

namespace Ladybird {

inline QRect wayland_surface_rect(QPoint widget_position, QRect target, double window_ratio, double screen_ratio, int output_scale)
{
    // Both Qt ratios include the application scale. The screen uses the integer output scale, while the window
    // uses its own, possibly fractional, scale to map Wayland surface coordinates to device pixels.
    auto application_scale = screen_ratio / output_scale;
    auto platform_scale = window_ratio / application_scale;
    auto origin = QPointF(widget_position) * application_scale;
    auto start = (origin + QRectF(target).topLeft() / platform_scale).toPoint();
    auto end = (origin + QRectF(target).bottomRight() / platform_scale).toPoint();
    return { start, QSize { qMax(1, end.x() - start.x()), qMax(1, end.y() - start.y()) } };
}

}
