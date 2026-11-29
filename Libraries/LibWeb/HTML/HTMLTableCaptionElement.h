/*
 * Copyright (c) 2020, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/HTML/HTMLElement.h>

namespace Web::HTML {

class HTMLTableCaptionElement final : public HTMLElement {
    WEB_WRAPPABLE(HTMLTableCaptionElement, HTMLElement);
    friend struct DOM::RustElementObjectHooks;

private:
    explicit HTMLTableCaptionElement(DOM::VtableProbe probe)
        : HTMLElement(probe)
    {
    }
    virtual ~HTMLTableCaptionElement() override = default;
};

}
