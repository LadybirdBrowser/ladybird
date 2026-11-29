/*
 * Copyright (c) 2020, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/HTML/HTMLElement.h>

namespace Web::HTML {

class HTMLSpanElement final : public HTMLElement {
    WEB_WRAPPABLE(HTMLSpanElement, HTMLElement);
    friend struct DOM::RustElementObjectHooks;

private:
    explicit HTMLSpanElement(DOM::VtableProbe);
    virtual ~HTMLSpanElement() override = default;
};

}
