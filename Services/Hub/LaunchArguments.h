/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Span.h>
#include <AK/StringView.h>
#include <LibCore/Forward.h>

namespace Hub {

struct UIArguments {
    void add_options(Core::ArgsParser&);
    Optional<pid_t> process_id() const;

    StringView encoded_info;
    StringView mach_server_name;
    StringView pid;
};

struct LaunchArguments {
    static LaunchArguments inspect(ReadonlySpan<StringView>);

    size_t options_end;
    bool headless { false };
    // Whether the browser only prints its version or usage and exits.
    bool prints_information { false };
    Optional<pid_t> ui_process_id {};
};

}
