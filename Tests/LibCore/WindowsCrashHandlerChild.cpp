/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Assertions.h>
#include <AK/StringView.h>
#include <LibCore/CrashHandler.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <AK/Windows.h>

#if defined(TEST_RUST_PANIC)
extern "C" void test_rust_panic(u8);
#endif

NEVER_INLINE static void trap()
{
    __builtin_trap();
}

NEVER_INLINE static void break_into_debugger()
{
    __debugbreak();
}

NEVER_INLINE static void fail_verification()
{
    ak_verification_failed("value != 0 at " __FILE__ ":123");
}

static void print_relative_address(void const* function)
{
    auto address = reinterpret_cast<FlatPtr>(function) - reinterpret_cast<FlatPtr>(GetModuleHandleW(nullptr));
    printf("%llu\n", static_cast<unsigned long long>(address));
    fflush(stdout);
}

int main(int argc, char** argv)
{
    if (argc != 3)
        return 2;
    auto handle = StringView { argv[1], strlen(argv[1]) }.to_number<int>();
    if (!handle.has_value() || Core::CrashHandler::initialize(*handle).is_error())
        return 2;

    StringView mode { argv[2], strlen(argv[2]) };
    if (mode == "trap"sv) {
        print_relative_address(reinterpret_cast<void const*>(&trap));
        trap();
    } else if (mode == "breakpoint"sv) {
        print_relative_address(reinterpret_cast<void const*>(&break_into_debugger));
        break_into_debugger();
    } else if (mode == "abort"sv) {
        abort();
    } else if (mode == "verify"sv) {
        print_relative_address(reinterpret_cast<void const*>(&fail_verification));
        fail_verification();
    } else if (mode == "exit"sv) {
        return 0;
    }
#if defined(TEST_RUST_PANIC)
    if (mode == "rust-panic"sv)
        test_rust_panic(0);
    else if (mode == "rust-worker-panic"sv)
        test_rust_panic(5);
    else if (mode == "rust-cannot-unwind"sv)
        test_rust_panic(7);
#endif
    return 1;
}
