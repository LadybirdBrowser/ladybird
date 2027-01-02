/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Array.h>
#include <AK/Types.h>

namespace Web {

// The key that the file of a page is sealed with. The Hub makes one for each file, and has it nowhere but in memory.
using SavedPageKey = Array<u8, 32>;

}
