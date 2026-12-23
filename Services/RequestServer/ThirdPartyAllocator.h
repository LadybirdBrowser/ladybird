/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>

namespace RequestServer {

// Makes OpenSSL, libcurl (and the HTTP/2 library below it) and SQLite allocate from our allocator, which gives freed
// memory back to the system. This must run before any of them is used, and while the process has a single thread.
ErrorOr<void> use_ladybird_allocator_in_third_party_libraries();

}
