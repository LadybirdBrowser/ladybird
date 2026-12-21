/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>
#include <UI/Qt/WaylandSurfaceGeometry.h>

using Ladybird::wayland_device_pixel_rect;
using Ladybird::wayland_frame_rect;
using Ladybird::wayland_surface_rect;

TEST_CASE(application_and_platform_scaling)
{
    QPoint origin { 180, 100 };
    QRect clip { 0, 0, 1000, 600 };
    EXPECT(wayland_surface_rect(origin, clip, { 0, 0, 1000, 600 }, 1, 1, 1) == QRect(180, 100, 1000, 600));
    EXPECT(wayland_surface_rect(origin, clip, { 0, 0, 1500, 900 }, 1.5, 1.5, 1) == QRect(270, 150, 1500, 900));
    EXPECT(wayland_surface_rect(origin, clip, { 0, 0, 2000, 1200 }, 2, 2, 1) == QRect(360, 200, 2000, 1200));
    EXPECT(wayland_surface_rect(origin, clip, { 0, 0, 1500, 900 }, 1.5, 2, 2) == QRect(180, 100, 1000, 600));
    EXPECT(wayland_surface_rect(origin, clip, { 0, 0, 2250, 1350 }, 2.25, 3, 2) == QRect(270, 150, 1500, 900));
}

TEST_CASE(rounded_viewports_recover_the_logical_surface_size)
{
    auto check = [](QSize widget_size, double ratio, QSize expected_viewport) {
        QRect widget { QPoint {}, widget_size };
        EXPECT(widget_size * ratio == expected_viewport);
        auto viewport = wayland_device_pixel_rect(widget, ratio);
        EXPECT(viewport.size() == expected_viewport);
        EXPECT(wayland_surface_rect({}, widget, viewport, ratio, 2, 2) == widget);
    };
    check({ 2648, 1370 }, 1.45, { 3840, 1987 });
    check({ 1194, 818 }, 1.45, { 1731, 1186 });
    check({ 101, 101 }, 1.5, { 152, 152 });
    check({ 100, 100 }, 1.25, { 125, 125 });
    check({ 101, 103 }, 1, { 101, 103 });
    check({ 101, 103 }, 2, { 202, 206 });
}

TEST_CASE(rounded_viewport_stays_inside_the_widget)
{
    QRect widget { 0, 0, 100, 100 };
    auto viewport = wayland_device_pixel_rect(widget, 1.875);
    EXPECT(viewport.size() == QSize(188, 188));
    auto rect = wayland_surface_rect({ 1, 5 }, widget, viewport, 1.875, 2.5, 2);
    EXPECT(rect.topLeft() == QPoint(1, 6));
    EXPECT_EQ(rect.x() + rect.width(), 126);
    EXPECT_EQ(rect.y() + rect.height(), 131);
    EXPECT(wayland_surface_rect({ 1, 5 }, widget, { 187, 187, 1, 1 }, 1.875, 2.5, 2) == QRect(125, 130, 1, 1));
}

TEST_CASE(rounded_page_leaves_the_overlay_strips_clear)
{
    auto clip = QRect(0, 0, 100, 100).adjusted(6, 6, -7, 0);
    auto target = wayland_device_pixel_rect(clip, 1.875);
    EXPECT_EQ(target.x() + target.width(), 174);
    EXPECT(wayland_surface_rect({}, clip, target, 1.875, 2.5, 2) == QRect(8, 8, 108, 117));
}

TEST_CASE(page_meets_both_edges_of_the_clip)
{
    auto check = [](QPoint position, QRect clip, double ratio, double screen_ratio, QRect expected) {
        auto target = wayland_device_pixel_rect(clip, ratio);
        auto rect = wayland_surface_rect(position, clip, target, ratio, screen_ratio, 2);
        EXPECT_EQ(rect.x(), expected.x());
        EXPECT_EQ(rect.y(), expected.y());
        EXPECT_EQ(rect.x() + rect.width(), expected.x() + expected.width());
        EXPECT_EQ(rect.y() + rect.height(), expected.y() + expected.height());
    };
    check({}, { 2, 0, 100, 100 }, 1.875, 2.5, { 3, 0, 125, 125 });
    check({ 2, 2 }, { 3, 3, 99, 99 }, 1.875, 2.5, { 6, 6, 124, 124 });
    for (auto ratio : { 1.25, 1.45, 1.5 })
        check({ 1, 5 }, { 3, 7, 99, 101 }, ratio, 2, { 4, 12, 99, 101 });
    check({}, { 1, 3, 100, 102 }, 2.25, 3, { 2, 5, 150, 153 });
}

TEST_CASE(only_the_edges_that_reach_the_clip_follow_it)
{
    QRect clip { 2, 3, 100, 99 };
    auto target = wayland_device_pixel_rect(clip, 1.875);
    EXPECT_EQ(target.x() + target.width(), 191);
    target = target.intersected({ 30, 0, 200, 150 });
    EXPECT(wayland_surface_rect({ 0, 2 }, clip, target, 1.875, 2.5, 2) == QRect(20, 6, 108, 97));
}

TEST_CASE(fit_the_last_frame_while_the_viewport_resize_is_pending)
{
    Gfx::IntSize bitmap { 1600, 900 };
    Gfx::IntSize viewport { 1600, 900 };
    QRect widget { 0, 0, 800, 600 };
    auto target = wayland_frame_rect(bitmap, viewport, widget.size(), true);
    auto rect = wayland_surface_rect({}, widget, target, 1, 1, 1);
    EXPECT_EQ(rect.x(), 0);
    EXPECT_EQ(rect.y(), 75);
    EXPECT_EQ(rect.width(), 800);
    EXPECT_EQ(rect.height(), 450);
    EXPECT(wayland_frame_rect(bitmap, { 800, 600 }, widget.size(), true) == target);
    EXPECT(wayland_frame_rect(bitmap, viewport, { 1280, 720 }, true) == QRect(0, 0, 1280, 720));
    EXPECT(wayland_frame_rect(bitmap, viewport, { 1200, 450 }, true) == QRect(200, 0, 800, 450));
    EXPECT(wayland_frame_rect(bitmap, viewport, { 1920, 1080 }, true) == QRect(0, 0, 1920, 1080));
    EXPECT(wayland_frame_rect(bitmap, viewport, widget.size(), false) == widget);
    EXPECT(wayland_frame_rect(bitmap, { 600, 800 }, widget.size(), false) == QRect(0, 0, 600, 600));
}

TEST_CASE(round_the_edges_of_the_visible_part_of_the_widget)
{
    QRect clip { 4, 4, 4, 4 };
    auto target = wayland_device_pixel_rect(clip, 1.875);
    EXPECT(target == QRect(8, 8, 7, 7));
    EXPECT(wayland_surface_rect({}, clip, target, 1.875, 2.5, 2) == QRect(5, 5, 5, 5));
    EXPECT(wayland_device_pixel_rect({ 6, 0, -2, 10 }, 1.875).isEmpty());
}

TEST_CASE(window_scale_changes_on_the_same_output)
{
    QPoint origin { 180, 100 };
    QRect clip { 0, 0, 1000, 600 };
    EXPECT(wayland_surface_rect(origin, clip, { 0, 0, 1250, 750 }, 1.25, 2, 2) == QRect(180, 100, 1000, 600));
    EXPECT(wayland_surface_rect(origin, clip, { 0, 0, 2000, 1200 }, 2, 2, 2) == QRect(180, 100, 1000, 600));
    EXPECT(wayland_surface_rect(origin, clip, { 0, 0, 1000, 600 }, 1, 2, 2) == QRect(180, 100, 1000, 600));
}

TEST_CASE(cropped_and_fitted_frames)
{
    EXPECT(wayland_surface_rect({ 180, 100 }, { 0, 0, 1000, 600 }, { 45, 30, 1425, 870 }, 1.5, 1.5, 1) == QRect(315, 180, 1425, 870));
    EXPECT(wayland_surface_rect({ 180, 100 }, { 0, 0, 1000, 600 }, { 225, 0, 1800, 1350 }, 2.25, 3, 2) == QRect(420, 150, 1200, 900));
}

TEST_CASE(round_absolute_edges_once)
{
    EXPECT(wayland_surface_rect({ 181, 101 }, { 0, 0, 1000, 600 }, { 1, 2, 101, 55 }, 2.25, 3, 2) == QRect(272, 153, 68, 37));
    EXPECT(wayland_surface_rect({ 181, 101 }, { 0, 0, 1000, 600 }, { 0, 0, 1, 1 }, 3, 3, 2) == QRect(272, 152, 1, 1));
}

TEST_CASE(hover_link_image)
{
    EXPECT(wayland_surface_rect({ 185, 679 }, { 0, 0, 135, 20 }, { 0, 0, 303, 45 }, 2.25, 3, 2) == QRect(278, 1019, 202, 30));
}
