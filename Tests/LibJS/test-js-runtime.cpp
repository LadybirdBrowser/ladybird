/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibMain/Main.h>

extern "C" int test_js_runtime_main(int argc, char** argv);

ErrorOr<int> ladybird_main(Main::Arguments arguments)
{
    return test_js_runtime_main(arguments.argc, arguments.argv);
}
