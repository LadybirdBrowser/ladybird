/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <UI/Qt/UpdateInstaller.h>

namespace Ladybird {

ErrorOr<RunningUpdateInstaller> RunningUpdateInstaller::start(ByteString const&, StringView)
{
    return Error::from_string_literal("This system has no installer for updates");
}

}
