/*
 * Copyright (c) 2021, Ali Mohammad Pur <mpfard@serenityos.org>
 * Copyright (c) 2022, the SerenityOS developers.
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibMain/Main.h>

extern "C" int wasm_utility_main(int argc, char** argv);

ErrorOr<int> ladybird_main(Main::Arguments arguments)
{
    return wasm_utility_main(arguments.argc, arguments.argv);
}
