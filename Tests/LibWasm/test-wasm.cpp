/*
 * Copyright (c) 2021, Ali Mohammad Pur <mpfard@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibMain/Main.h>

extern "C" int test_wasm_main(int argc, char** argv);

ErrorOr<int> ladybird_main(Main::Arguments arguments)
{
    return test_wasm_main(arguments.argc, arguments.argv);
}
