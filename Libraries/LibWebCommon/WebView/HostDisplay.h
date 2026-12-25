/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/String.h>
#include <LibURL/Host.h>
#include <LibWebCommon/Export.h>

namespace WebView {

WEBCOMMON_API String host_for_display(URL::Host const&);

}
