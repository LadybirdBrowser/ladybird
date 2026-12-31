/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Forward.h>

namespace Web::FileSystem {

// Notes that the environment took the lock of a file entry, https://fs.spec.whatwg.org/#file-entry-lock-take, so that
// its locks are released when its document is done for.
void did_take_lock(HTML::EnvironmentSettingsObject const&);

}
