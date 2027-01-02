/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "Application.h"
#include "Collection.h"
#include "TestRunner.h"

namespace TestWeb {

static ErrorOr<void> collect_tests(Application const& app, Vector<Test>& tests)
{
    TRY(collect_dump_tests(app, tests, ByteString::formatted("{}/Accessibility", app.test_root_path), "."sv, TestMode::Accessibility));
    TRY(collect_dump_tests(app, tests, ByteString::formatted("{}/Layout", app.test_root_path), "."sv, TestMode::Layout));
    TRY(collect_dump_tests(app, tests, ByteString::formatted("{}/Text", app.test_root_path), "."sv, TestMode::Text));
    TRY(collect_ref_tests(app, tests, ByteString::formatted("{}/Ref", app.test_root_path), "."sv));
    TRY(collect_crash_tests(app, tests, ByteString::formatted("{}/Crash", app.test_root_path), "."sv));
    TRY(collect_screenshot_tests(app, tests, ByteString::formatted("{}/Screenshot", app.test_root_path), "."sv));
    return {};
}

}

ErrorOr<int> ladybird_main(Main::Arguments arguments)
{
    static constexpr TestWeb::TestProgram program {
        .collect_tests = TestWeb::collect_tests,
        .start_test = TestWeb::start_web_test,
        .variants_of_tests_that_name_none = [](TestWeb::Application const&) { return Vector<String> {}; },
    };
    return TestWeb::run_tests_of_program(arguments, program);
}
