/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "Application.h"
#include "Collection.h"
#include "PageSnapshotTest.h"
#include "TestRunner.h"

ErrorOr<int> ladybird_main(Main::Arguments arguments)
{
    static constexpr TestWeb::TestProgram program {
        .collect_tests = [](TestWeb::Application const& app, Vector<TestWeb::Test>& tests) -> ErrorOr<void> {
            auto directory = ByteString::formatted("{}/PageSnapshots", app.test_root_path);
            return TestWeb::collect_dump_tests(app, tests, directory, "."sv, TestWeb::TestMode::Text);
        },
        .start_test = TestWeb::start_page_snapshot_test,
        .variants_of_tests_that_name_none = [](TestWeb::Application const& app) -> Vector<String> {
            if (app.rebaseline)
                return { "?stays"_string };
            return { "?stays"_string, "?comes-back"_string };
        },
    };
    return TestWeb::run_tests_of_program(arguments, program);
}
