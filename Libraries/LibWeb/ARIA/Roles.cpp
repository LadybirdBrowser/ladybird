/*
 * Copyright (c) 2022, Jonah Shafran <jonahshafran@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/ARIA/Roles.h>

namespace Web::ARIA {

Utf16String const& role_name(Role role)
{
    switch (role) {
#define __ENUMERATE_ARIA_ROLE(name, attribute)                                \
    case Role::name:                                                          \
        static Utf16String const& name = *new Utf16String(attribute##_utf16); \
        return name;
        ENUMERATE_ARIA_ROLES
#undef __ENUMERATE_ARIA_ROLE
    default:
        VERIFY_NOT_REACHED();
    }
}

}
