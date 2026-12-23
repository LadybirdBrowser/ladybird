/*
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/CDATASection.h>
#include <LibWeb/DOM/Document.h>

namespace Web::DOM {

static_assert(is_shell_of_rust_object<CDATASection, RustFFI::CDATASectionObject>);

CDATASection::CDATASection(VtableProbe probe)
    : Text(probe)
{
}

}
