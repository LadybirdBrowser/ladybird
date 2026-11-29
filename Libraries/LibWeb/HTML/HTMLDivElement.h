/*
 * Copyright (c) 2020, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/HTML/HTMLElement.h>

namespace Web::HTML {

class HTMLDivElement : public HTMLElement {
    WEB_WRAPPABLE(HTMLDivElement, HTMLElement);
    friend struct DOM::RustElementObjectHooks;

protected:
    explicit HTMLDivElement(DOM::VtableProbe probe)
        : HTMLElement(probe)
    {
    }
    virtual ~HTMLDivElement() override = default;
};

}
