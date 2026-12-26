/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWebCommon/Permissions/Permissions.h>

namespace Web::Permissions {

Optional<PermissionName> permission_name_from_string(StringView name)
{
    if (name == "camera"sv)
        return PermissionName::Camera;
    if (name == "geolocation"sv)
        return PermissionName::Geolocation;
    if (name == "microphone"sv)
        return PermissionName::Microphone;
    if (name == "notifications"sv)
        return PermissionName::Notifications;
    return {};
}

StringView to_string(PermissionName name)
{
    switch (name) {
    case PermissionName::Camera:
        return "camera"sv;
    case PermissionName::Geolocation:
        return "geolocation"sv;
    case PermissionName::Microphone:
        return "microphone"sv;
    case PermissionName::Notifications:
        return "notifications"sv;
    }
    VERIFY_NOT_REACHED();
}

}
