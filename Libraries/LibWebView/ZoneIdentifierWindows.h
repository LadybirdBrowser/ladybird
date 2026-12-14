/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <LibCore/Forward.h>

namespace WebView {

ErrorOr<void> mark_as_from_internet_zone(Core::File const&);

}
