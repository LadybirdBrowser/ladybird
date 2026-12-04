/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Array.h>
#include <AK/Error.h>
#include <LibCore/Handle.h>
#include <LibTest/Export.h>

namespace Test {

TEST_API ErrorOr<Array<Core::SocketHandle, 2>> create_socket_pair();

}
