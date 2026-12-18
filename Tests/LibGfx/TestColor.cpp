/*
 * Copyright (c) 2024, Lucas Chollet <lucas.chollet@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Optional.h>
#include <LibGfx/Color.h>
#include <LibTest/TestCase.h>

TEST_CASE(relative_luminance)
{
    auto const orange = Color(247, 143, 0);

    EXPECT_APPROXIMATE(Color(Color::NamedColor::Black).relative_luminance(), 0.0);
    EXPECT_APPROXIMATE(Color(Color::NamedColor::White).relative_luminance(), 1.0);
    EXPECT_APPROXIMATE_WITH_ERROR(orange.relative_luminance(), 0.394190782, 0.0000005);
}

TEST_CASE(contrast_ratio)
{
    auto const orange = Color(247, 143, 0);

    EXPECT_APPROXIMATE(Color(Color::NamedColor::Black).contrast_ratio(Color::NamedColor::White), 21.0);
    EXPECT_APPROXIMATE_WITH_ERROR(
        orange.contrast_ratio(Color::NamedColor::Black), 8.883815642, 0.0000005);
    EXPECT_APPROXIMATE_WITH_ERROR(
        orange.contrast_ratio(Color::NamedColor::White), 2.363849144, 0.0000005);
    EXPECT(orange.contrast_ratio(Color::NamedColor::Black) > orange.contrast_ratio(Color::NamedColor::White));
}

TEST_CASE(suggested_foreground_color)
{
    EXPECT_EQ(Color(Color::NamedColor::White), Color(Color::NamedColor::Black).suggested_foreground_color());
    EXPECT_EQ(Color(Color::NamedColor::Black), Color(Color::NamedColor::White).suggested_foreground_color());
    EXPECT_EQ(Color(Color::NamedColor::Black), Color(247, 143, 0).suggested_foreground_color());
}

TEST_CASE(from_bgrx)
{
    EXPECT_EQ(Color(0x00, 0x00, 0xff), Color::from_bgrx(0x000000ff));
    EXPECT_EQ(Color(0x00, 0xff, 0x00), Color::from_bgrx(0x0000ff00));
    EXPECT_EQ(Color(0xff, 0x00, 0x00), Color::from_bgrx(0x00ff0000));

    EXPECT_EQ(Color(0x00, 0x00, 0xff), Color::from_bgrx(0xff0000ff));
    EXPECT_EQ(Color(0x00, 0xff, 0x00), Color::from_bgrx(0xff00ff00));
    EXPECT_EQ(Color(0xff, 0x00, 0x00), Color::from_bgrx(0xffff0000));

    EXPECT_EQ(Color(0xaa, 0xbb, 0xcc), Color::from_bgrx(0x00aabbcc));
}

TEST_CASE(from_bgra)
{
    EXPECT_EQ(Color(0x00, 0x00, 0x00, 0xff), Color::from_bgra(0xff000000));
    EXPECT_EQ(Color(0x00, 0x00, 0xff, 0x00), Color::from_bgra(0x000000ff));
    EXPECT_EQ(Color(0x00, 0xff, 0x00, 0x00), Color::from_bgra(0x0000ff00));
    EXPECT_EQ(Color(0xff, 0x00, 0x00, 0x00), Color::from_bgra(0x00ff0000));

    EXPECT_EQ(Color(0xaa, 0xbb, 0xcc, 0xdd), Color::from_bgra(0xddaabbcc));
}

TEST_CASE(from_rgbx)
{
    EXPECT_EQ(Color(0x00, 0x00, 0xff), Color::from_rgbx(0x00ff0000));
    EXPECT_EQ(Color(0x00, 0xff, 0x00), Color::from_rgbx(0x0000ff00));
    EXPECT_EQ(Color(0xff, 0x00, 0x00), Color::from_rgbx(0x000000ff));

    EXPECT_EQ(Color(0x00, 0x00, 0xff), Color::from_rgbx(0xffff0000));
    EXPECT_EQ(Color(0x00, 0xff, 0x00), Color::from_rgbx(0xff00ff00));
    EXPECT_EQ(Color(0xff, 0x00, 0x00), Color::from_rgbx(0xff0000ff));

    EXPECT_EQ(Color(0xaa, 0xbb, 0xcc), Color::from_rgbx(0x00ccbbaa));
}

TEST_CASE(from_rgba)
{
    EXPECT_EQ(Color(0x00, 0x00, 0x00, 0xff), Color::from_rgba(0xff000000));
    EXPECT_EQ(Color(0x00, 0x00, 0xff, 0x00), Color::from_rgba(0x00ff0000));
    EXPECT_EQ(Color(0x00, 0xff, 0x00, 0x00), Color::from_rgba(0x0000ff00));
    EXPECT_EQ(Color(0xff, 0x00, 0x00, 0x00), Color::from_rgba(0x000000ff));

    EXPECT_EQ(Color(0xaa, 0xbb, 0xcc, 0xdd), Color::from_rgba(0xddccbbaa));
}

TEST_CASE(named_green_colors)
{
    EXPECT(Color::from_string("LiMe"sv) == Color(Color::NamedColor::Green));
    EXPECT(Color::from_string("green"sv) == Color(0, 128, 0));
}
