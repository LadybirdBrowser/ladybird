/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Error.h>
#include <AK/Function.h>
#include <AK/Optional.h>
#include <AK/StringView.h>

namespace Ladybird {

struct RunningUpdateInstaller {
    static ErrorOr<RunningUpdateInstaller> start(ByteString const& path, StringView version);

    Function<bool()> waits_for_browser_to_end;
    Function<bool()> has_ended;
    Optional<ByteString> executable_to_start {};
};

}
