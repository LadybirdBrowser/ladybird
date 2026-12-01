/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/NonnullRefPtr.h>
#include <AK/StringView.h>
#include <AK/Vector.h>
#include <LibCore/Process.h>
#include <LibSandbox/Policy.h>

namespace Sandbox {

// The files that a helper's policy lets it read. The Browser opens them for a helper whose sandbox keeps it from opening
// anything by name, so this is what makes a path of a policy mean something to such a helper: what is at or under one of
// its paths is opened, to be read, and nothing else is.
ErrorOr<NonnullRefPtr<Core::ProcessFileAccess const>> readable_paths_of(Policy const&);

// The path as it reads from the root of a drive or a share, with every "." and ".." in it resolved, in the encoding
// that the system takes and without a terminator. Two such paths can be compared, and the system opens one as it is
// written when it is told to take it literally. A path that names a device, or a stream of a file, is refused.
ErrorOr<Vector<wchar_t>> absolute_path(StringView path);

}
