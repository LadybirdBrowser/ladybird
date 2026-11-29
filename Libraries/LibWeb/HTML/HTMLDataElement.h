/*
 * Copyright (c) 2020, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/HTML/HTMLElement.h>

namespace Web::HTML {

class HTMLDataElement final : public HTMLElement {
    WEB_WRAPPABLE(HTMLDataElement, HTMLElement);
    friend struct DOM::RustElementObjectHooks;

private:
    explicit HTMLDataElement(DOM::VtableProbe);
    virtual ~HTMLDataElement() override = default;
};

}
