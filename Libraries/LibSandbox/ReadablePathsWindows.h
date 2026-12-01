/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/NonnullRefPtr.h>
#include <LibCore/Process.h>
#include <LibSandbox/Policy.h>

namespace Sandbox {

// The files that a helper's policy lets it read. The Browser opens them for a helper whose sandbox keeps it from opening
// anything by name, so this is what makes a path of a policy mean something to such a helper: what is at or under one of
// its paths is opened, to be read, and nothing else is.
ErrorOr<NonnullRefPtr<Core::ProcessFileAccess const>> readable_paths_of(Policy const&);

}
