/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16FlyString.h>
#include <LibTest/TestCase.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/Bindings/Testing.h>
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
    EXPECT_EQ(thrown.string, "[object DOMException]"_utf16);
    VERIFY(thrown.rust_interface_cell);
    EXPECT_EQ(static_cast<Web::WebIDL::DOMException&>(*thrown.rust_interface_cell).name(), "InvalidStateError"_utf16);
}

TEST_CASE(construct_views_the_pixels_of_its_data)
{
    auto& settings_object = Web::Bindings::create_a_window_for_testing().relevant_settings_object();

    auto result = evaluate_script_for_testing(settings_object, R"~~~(
        const data = new Uint8ClampedArray(8);
        const image = new ImageData(data, 2, 1);
        data[0] = 7;
        data[7] = 9;
        const context = new OffscreenCanvas(2, 1).getContext("2d");
        let threw_before_detaching = false;
        try {
            context.putImageData(image, 0, 0);
        } catch {
            threw_before_detaching = true;
        }
        const views_the_data = image.width === 2 && image.height === 1 && image.data === data && image.data[0] === 7 && image.data[7] === 9;
        data.buffer.transfer();
        // The pixels of an ImageData whose buffer is detached cannot be read.
        let error_name = "";
        try {
            context.putImageData(image, 0, 0);
        } catch (error) {
            error_name = error.name;
        }
        views_the_data && !threw_before_detaching && error_name === "InvalidStateError";
    )~~~"_utf16);

    EXPECT(result.type == Web::Bindings::ScriptResultForTesting::Type::Boolean);
    EXPECT(result.boolean);
}
