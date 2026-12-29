/*
 * Copyright (c) 2023, Ben Wiederhake <BenWiederhake.GitHub@gmx.de>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>

#include <LibWeb/CSS/PropertyID.h>

TEST_CASE(basic)
{
    EXPECT_EQ(Web::CSS::property_id_from_string("background-color"sv).value(), Web::CSS::PropertyID::BackgroundColor);
    EXPECT_EQ(Web::CSS::property_id_from_string(u"BACKGROUND-COLOR"sv).value(), Web::CSS::PropertyID::BackgroundColor);
    EXPECT_EQ(Web::CSS::property_id_from_string("--custom"sv).value(), Web::CSS::PropertyID::Custom);
    EXPECT_EQ(Web::CSS::property_id_from_string(u"--custom"sv).value(), Web::CSS::PropertyID::Custom);
    EXPECT(!Web::CSS::property_id_from_string("not-a-property"sv).has_value());
    EXPECT(!Web::CSS::property_id_from_string(u"not-a-property"sv).has_value());
}
