/*
 * Copyright (c) 2020, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/HTML/HTMLElement.h>
#include <LibWebCommon/WebIDL/Types.h>

namespace Web::HTML {

class HTMLPreElement final : public HTMLElement {
    WEB_WRAPPABLE(HTMLPreElement, HTMLElement);
    friend struct DOM::RustElementObjectHooks;

private:
    explicit HTMLPreElement(DOM::VtableProbe probe)
        : HTMLElement(probe)
    {
    }
    virtual ~HTMLPreElement() override = default;
};

}
