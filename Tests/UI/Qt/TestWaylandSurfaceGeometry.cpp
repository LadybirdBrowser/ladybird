/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>
#include <UI/Qt/WaylandSurfaceGeometry.h>

using Ladybird::wayland_surface_rect;

TEST_CASE(application_and_platform_scaling)
{
    QPoint origin { 180, 100 };
    EXPECT(wayland_surface_rect(origin, { 0, 0, 1000, 600 }, 1, 1, 1) == QRect(180, 100, 1000, 600));
    EXPECT(wayland_surface_rect(origin, { 0, 0, 1500, 900 }, 1.5, 1.5, 1) == QRect(270, 150, 1500, 900));
    EXPECT(wayland_surface_rect(origin, { 0, 0, 2000, 1200 }, 2, 2, 1) == QRect(360, 200, 2000, 1200));
    EXPECT(wayland_surface_rect(origin, { 0, 0, 1500, 900 }, 1.5, 2, 2) == QRect(180, 100, 1000, 600));
    EXPECT(wayland_surface_rect(origin, { 0, 0, 2250, 1350 }, 2.25, 3, 2) == QRect(270, 150, 1500, 900));
}

TEST_CASE(window_scale_changes_on_the_same_output)
{
    QPoint origin { 180, 100 };
    EXPECT(wayland_surface_rect(origin, { 0, 0, 1250, 750 }, 1.25, 2, 2) == QRect(180, 100, 1000, 600));
    EXPECT(wayland_surface_rect(origin, { 0, 0, 2000, 1200 }, 2, 2, 2) == QRect(180, 100, 1000, 600));
    EXPECT(wayland_surface_rect(origin, { 0, 0, 1000, 600 }, 1, 2, 2) == QRect(180, 100, 1000, 600));
}

TEST_CASE(cropped_and_fitted_frames)
{
    EXPECT(wayland_surface_rect({ 180, 100 }, { 45, 30, 1425, 870 }, 1.5, 1.5, 1) == QRect(315, 180, 1425, 870));
    EXPECT(wayland_surface_rect({ 180, 100 }, { 225, 0, 1800, 1350 }, 2.25, 3, 2) == QRect(420, 150, 1200, 900));
}

TEST_CASE(round_absolute_edges_once)
{
    EXPECT(wayland_surface_rect({ 181, 101 }, { 1, 2, 101, 55 }, 2.25, 3, 2) == QRect(272, 153, 68, 37));
    EXPECT(wayland_surface_rect({ 181, 101 }, { 0, 0, 1, 1 }, 3, 3, 2) == QRect(272, 152, 1, 1));
}

TEST_CASE(hover_link_image)
{
    EXPECT(wayland_surface_rect({ 185, 679 }, { 0, 0, 303, 45 }, 2.25, 3, 2) == QRect(278, 1019, 202, 30));
}
