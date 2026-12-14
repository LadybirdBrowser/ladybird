/*
 * Copyright (c) 2020-2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibJS/Export.h>
#include <LibJS/Heap/EngineCell.h>

namespace JS {

// 9.1 Environment Records, https://tc39.es/ecma262/#sec-environment-records
// An Environment Record of the Rust runtime.
class JS_API Environment : public EngineCell {
};

}
