/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/Bindings/Testing.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>

// NOTE: These tests use the persistent main-thread VM, so they must not share a
// process with tests that create their own JS::VM.

TEST_CASE(window_for_testing_caches_global_window_wrapper)
{
    auto& window = Web::Bindings::create_a_window_for_testing();
    auto& settings_object = window.relevant_settings_object();

    auto global = Web::Bindings::evaluate_script_for_testing(settings_object, "globalThis"_utf16);
    EXPECT(global.type == Web::Bindings::ScriptResultForTesting::Type::Object);
    EXPECT(global.wrappable.ptr() == &window);

    // Wrapping the window in its own realm must return the global object itself, not mint a second Window identity.
    // Without a browsing context, the global this binding is the global object.
    Web::Bindings::define_global_for_testing(settings_object, "windowWrapper"_utf16_fly_string, window);
    auto is_global = Web::Bindings::evaluate_script_for_testing(settings_object, "windowWrapper === globalThis"_utf16);
    EXPECT(is_global.type == Web::Bindings::ScriptResultForTesting::Type::Boolean);
    EXPECT(is_global.boolean);
}

TEST_CASE(evaluate_script_for_testing_results)
{
    auto& window = Web::Bindings::create_a_window_for_testing();
    auto& settings_object = window.relevant_settings_object();
    using Type = Web::Bindings::ScriptResultForTesting::Type;

    EXPECT(Web::Bindings::evaluate_script_for_testing(settings_object, "undefined"_utf16).type == Type::Undefined);
    EXPECT(Web::Bindings::evaluate_script_for_testing(settings_object, "null"_utf16).type == Type::Null);
    EXPECT_EQ(Web::Bindings::evaluate_script_for_testing(settings_object, "40 + 2"_utf16).number, 42.0);
    EXPECT_EQ(Web::Bindings::evaluate_script_for_testing(settings_object, "'a' + 'b'"_utf16).string, "ab"_utf16);

    auto thrown = Web::Bindings::evaluate_script_for_testing(settings_object, "throw 'thrown'"_utf16);
    EXPECT(thrown.type == Type::Throw);
    EXPECT_EQ(thrown.string, "thrown"_utf16);
    EXPECT(Web::Bindings::evaluate_script_for_testing(settings_object, "("_utf16).type == Type::Throw);
}
