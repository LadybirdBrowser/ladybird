/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// What TestLibCoreProcessWindows spawns. It prints its arguments as its C runtime read them, one to a line, or its
// environment when asked for that, so that the test can tell what a spawn handed its child. It can also exit with a
// given code, or sleep until it is ended.

#include <fcntl.h>
#include <io.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>
#include <windows.h>

static void print_line(wchar_t const* text)
{
    auto length = WideCharToMultiByte(CP_UTF8, 0, text, -1, nullptr, 0, nullptr, nullptr);
    if (length > 1) {
        auto* utf8 = new char[length];
        WideCharToMultiByte(CP_UTF8, 0, text, -1, utf8, length, nullptr, nullptr);
        fwrite(utf8, 1, static_cast<size_t>(length) - 1, stdout);
        delete[] utf8;
    }
    fputc('\n', stdout);
}

int wmain(int argc, wchar_t** argv)
{
    // The test compares bytes, so a line ends with a line feed alone.
    _setmode(_fileno(stdout), _O_BINARY);

    if (argc == 2 && wcscmp(argv[1], L"--environment") == 0) {
        auto* block = GetEnvironmentStringsW();
        if (!block)
            return 2;
        for (auto const* variable = block; *variable; variable += wcslen(variable) + 1) {
            // The system keeps the current directory of each drive under a name that begins with an equals sign.
            if (*variable != L'=')
                print_line(variable);
        }
        FreeEnvironmentStringsW(block);
        return 0;
    }

    if (argc == 3 && wcscmp(argv[1], L"--exit-with") == 0)
        return _wtoi(argv[2]);

    if (argc == 2 && wcscmp(argv[1], L"--sleep") == 0) {
        Sleep(INFINITE);
        return 0;
    }

    for (int index = 1; index < argc; ++index)
        print_line(argv[index]);
    return 0;
}
