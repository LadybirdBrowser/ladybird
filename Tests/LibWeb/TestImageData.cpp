/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16FlyString.h>
#include <LibTest/TestCase.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/Bindings/Testing.h>
#include <LibWeb/HTML/ImageData.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/WebIDL/DOMException.h>

using Web::Bindings::evaluate_script_for_testing;

// new ImageData(data, sw, sh), whose implementation is in Rust.
TEST_CASE(construct_rejects_detached_uint8_clamped_array)
{
    auto& settings_object = Web::Bindings::create_a_window_for_testing().relevant_settings_object();

    auto thrown = evaluate_script_for_testing(settings_object, R"~~~(
        const data = new Uint8ClampedArray(4);
        data.buffer.transfer();
        try {
            new ImageData(data, 1, 1);
        } catch (error) {
            error;
        }
    )~~~"_utf16);

    EXPECT(thrown.type == Web::Bindings::ScriptResultForTesting::Type::Object);
    auto* exception = as_if<Web::WebIDL::DOMException>(thrown.wrappable.ptr());
    EXPECT(exception);
    EXPECT_EQ(exception->name(), "InvalidStateError"_utf16_fly_string);
}

TEST_CASE(construct_views_the_pixels_of_its_data)
{
    auto& settings_object = Web::Bindings::create_a_window_for_testing().relevant_settings_object();

    auto wrapper = evaluate_script_for_testing(settings_object, R"~~~(
        var data = new Uint8ClampedArray(8);
        new ImageData(data, 2, 1);
    )~~~"_utf16);

    EXPECT(wrapper.rust_interface_cell);
    auto* image_data = static_cast<Web::HTML::ImageData*>(wrapper.rust_interface_cell.ptr());
    EXPECT_EQ(image_data->width(), 2u);
    EXPECT_EQ(image_data->height(), 1u);
    EXPECT(image_data->pixels());
    (void)evaluate_script_for_testing(settings_object, "data[0] = 7; data[7] = 9;"_utf16);
    EXPECT_EQ(image_data->pixels()[0], 7);
    EXPECT_EQ(image_data->pixels()[7], 9);

    (void)evaluate_script_for_testing(settings_object, "data.buffer.transfer();"_utf16);
    EXPECT(image_data->is_detached());
    EXPECT_EQ(image_data->pixels(), nullptr);
}
