/*
 * Copyright (c) 2020, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/HTML/HTMLElement.h>

namespace Web::HTML {

class HTMLParagraphElement final : public HTMLElement {
    WEB_WRAPPABLE(HTMLParagraphElement, HTMLElement);
    friend struct DOM::RustElementObjectHooks;

private:
    explicit HTMLParagraphElement(DOM::VtableProbe probe)
        : HTMLElement(probe)
    {
    }
    virtual ~HTMLParagraphElement() override = default;
};

}
