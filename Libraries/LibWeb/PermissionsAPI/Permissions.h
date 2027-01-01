/*
 * Copyright (c) 2026, Niccolo Antonelli-Dziri <niccolo.antonelli-dziri@protonmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Export.h>
#include <LibWebCommon/Permissions/Permissions.h>

namespace Web::PermissionsAPI {

// Stores the states that the UI process gives for sites, and updates what the calling agent shows of them.
WEB_API void apply_snapshot(Permissions::PermissionSnapshot const&);

}
