/*
 * Copyright (c) 2020, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/HTML/HTMLElement.h>

namespace Web::HTML {

class HTMLTimeElement final : public HTMLElement {
    WEB_WRAPPABLE(HTMLTimeElement, HTMLElement);
    friend struct DOM::RustElementObjectHooks;

private:
    explicit HTMLTimeElement(DOM::VtableProbe);
    virtual ~HTMLTimeElement() override = default;
};

}
