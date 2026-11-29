/*
 * Copyright (c) 2020, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/HTML/HTMLElement.h>

namespace Web::HTML {

class HTMLUListElement final : public HTMLElement {
    WEB_WRAPPABLE(HTMLUListElement, HTMLElement);
    friend struct DOM::RustElementObjectHooks;

private:
    explicit HTMLUListElement(DOM::VtableProbe probe)
        : HTMLElement(probe)
    {
    }
    virtual ~HTMLUListElement() override = default;
};

}
