/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibCompositing/FrameFitting.h>
#include <QRect>

namespace Ladybird {

inline QRect wayland_frame_rect(Gfx::IntSize bitmap_size, Gfx::IntSize viewport_size, QSize widget_size, bool scales_frames_to_fit)
{
    if (scales_frames_to_fit) {
        auto fitted = Compositing::rect_fitting_frame(bitmap_size, { widget_size.width(), widget_size.height() });
        return { fitted.x(), fitted.y(), fitted.width(), fitted.height() };
    }

    auto size = widget_size.boundedTo({ viewport_size.width(), viewport_size.height() });
    return { QPoint {}, size.boundedTo({ bitmap_size.width(), bitmap_size.height() }) };
}

inline QRect wayland_device_pixel_rect(QRect logical_rect, double device_pixel_ratio)
{
    if (logical_rect.isEmpty())
        return {};
    auto start = (QRectF(logical_rect).topLeft() * device_pixel_ratio).toPoint();
    auto end = (QRectF(logical_rect).bottomRight() * device_pixel_ratio).toPoint();
    return { start, QSize { end.x() - start.x(), end.y() - start.y() } };
}

inline QRect wayland_surface_rect(QPoint widget_position, QRect logical_clip, QRect target, double window_ratio, double screen_ratio, int output_scale)
{
    // Both Qt ratios include the application scale. The screen uses the integer output scale, while the window
    // uses its own, possibly fractional, scale to map Wayland surface coordinates to device pixels.
    auto application_scale = screen_ratio / output_scale;
    auto platform_scale = window_ratio / application_scale;
    auto origin = QPointF(widget_position) * application_scale;
    auto start = (origin + QRectF(target).topLeft() / platform_scale).toPoint();
    auto end = (origin + QRectF(target).bottomRight() / platform_scale).toPoint();

    // Map shared edges straight from the logical clip. Rounding through device pixels can move them either way.
    auto device_clip = wayland_device_pixel_rect(logical_clip, window_ratio);
    auto clip = QRectF(logical_clip.translated(widget_position));
    auto clip_start = (clip.topLeft() * application_scale).toPoint();
    auto clip_end = (clip.bottomRight() * application_scale).toPoint();
    if (target.left() == device_clip.left())
        start.setX(clip_start.x());
    if (target.top() == device_clip.top())
        start.setY(clip_start.y());
    if (target.right() == device_clip.right())
        end.setX(clip_end.x());
    if (target.bottom() == device_clip.bottom())
        end.setY(clip_end.y());

    auto x = qMax(clip_start.x(), qMin(start.x(), clip_end.x() - 1));
    auto y = qMax(clip_start.y(), qMin(start.y(), clip_end.y() - 1));
    return { x, y, qMax(1, qMin(end.x(), clip_end.x()) - x), qMax(1, qMin(end.y(), clip_end.y()) - y) };
}

}
