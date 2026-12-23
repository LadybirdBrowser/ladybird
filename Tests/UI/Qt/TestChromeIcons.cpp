/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/StdLibExtras.h>
#include <LibCore/ResourceImplementationFile.h>
#include <LibTest/TestCase.h>
#include <UI/Qt/Icon.h>

#include <QImage>
#include <QPixmap>

static bool has_visible_pixel(QPixmap const& pixmap)
{
    auto image = pixmap.toImage();
    for (int y = 0; y < image.height(); ++y) {
        for (int x = 0; x < image.width(); ++x) {
            if (qAlpha(image.pixel(x, y)) != 0)
                return true;
        }
    }
    return false;
}

TEST_CASE(icon_from_missing_file_is_empty)
{
    Core::ResourceImplementation::install(make<Core::ResourceImplementationFile>(TEST_RESOURCE_ROOT ""sv));
    EXPECT(Ladybird::load_icon_from_uri("resource://icons/missing.png"sv).isNull());
}

// Every icon is drawn at each device pixel ratio, which takes the 1x screen's own drawings for the icons that have them.
TEST_CASE(every_chrome_icon_draws_at_every_device_pixel_ratio)
{
    for (auto value = to_underlying(Ladybird::ChromeIcon::Back); value <= to_underlying(Ladybird::ChromeIcon::WindowClose); ++value) {
        auto icon = static_cast<Ladybird::ChromeIcon>(value);
        for (auto device_pixel_ratio : Ladybird::ICON_DEVICE_PIXEL_RATIOS) {
            auto pixmap = Ladybird::create_chrome_icon_pixmap(icon, QColor(0, 0, 0), device_pixel_ratio);
            EXPECT(has_visible_pixel(pixmap));
        }
    }
}

// How far the drawing is from its own mirror image, as the largest difference in the opacity of a pixel.
static int distance_from_mirror_image(QPixmap const& pixmap)
{
    auto image = pixmap.toImage();
    int left = image.width();
    int right = -1;
    for (int y = 0; y < image.height(); ++y) {
        for (int x = 0; x < image.width(); ++x) {
            if (qAlpha(image.pixel(x, y)) == 0)
                continue;
            left = min(left, x);
            right = max(right, x);
        }
    }
    int distance = 0;
    for (int y = 0; y < image.height(); ++y) {
        for (int x = left; x <= right; ++x)
            distance = max(distance, abs(qAlpha(image.pixel(x, y)) - qAlpha(image.pixel(left + right - x, y))));
    }
    return distance;
}

// Fitting an icon to the pixels moves each of its lines, and must not move a line and its mirror image apart.
TEST_CASE(a_chrome_icon_that_mirrors_itself_does_so_at_every_device_pixel_ratio)
{
    auto icons = to_array({
        Ladybird::ChromeIcon::NewTab,
        Ladybird::ChromeIcon::AllTabs,
        Ladybird::ChromeIcon::Microphone,
        Ladybird::ChromeIcon::Display,
        Ladybird::ChromeIcon::Notifications,
        Ladybird::ChromeIcon::Person,
        Ladybird::ChromeIcon::SecurityKey,
        Ladybird::ChromeIcon::WindowMaximize,
    });
    for (auto icon : icons) {
        for (auto device_pixel_ratio : Ladybird::ICON_DEVICE_PIXEL_RATIOS) {
            auto pixmap = Ladybird::create_chrome_icon_pixmap(icon, QColor(0, 0, 0), device_pixel_ratio);
            // NB: The edges of a curve get their opacity from sums that do not round alike on both sides.
            EXPECT(distance_from_mirror_image(pixmap) <= 4);
        }
    }
}
