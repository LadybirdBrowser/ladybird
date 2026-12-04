/*
 * Copyright (c) 2022, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2024, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/UniversalGlobalScope.h>

namespace Web::HTML {

UniversalGlobalScopeMixin::~UniversalGlobalScopeMixin() = default;

static bool s_experimental_interfaces_exposed = false;

void UniversalGlobalScopeMixin::set_experimental_interfaces_exposed(bool exposed)
{
    s_experimental_interfaces_exposed = exposed;
}

bool UniversalGlobalScopeMixin::expose_experimental_interfaces()
{
    return s_experimental_interfaces_exposed;
}

}
