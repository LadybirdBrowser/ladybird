/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include "TestWeb.h"

#include <AK/Error.h>
#include <AK/String.h>
#include <AK/Vector.h>
#include <LibMain/Main.h>
#include <LibURL/Forward.h>

namespace TestWeb {

class Application;
class TestWebView;

struct TestRunContext {
    Vector<Test>& tests;
    size_t& tests_remaining;
    size_t& total_tests;
};

// What one of the programs that share the runner brings along.
struct TestProgram {
    ErrorOr<void> (*collect_tests)(Application const&, Vector<Test>&);
    void (*start_test)(TestWebView&, TestRunContext&, Test&, URL::URL const&);
    Vector<String> (*variants_of_tests_that_name_none)(Application const&);
};

ErrorOr<int> run_tests_of_program(Main::Arguments, TestProgram const&);

void start_web_test(TestWebView&, TestRunContext&, Test&, URL::URL const&);
void read_expected_outcome(Test&);
void compare_and_complete_test(TestWebView&, Test&, URL::URL const&);

}
