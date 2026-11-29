/*
 * Copyright (c) 2020, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/HTML/HTMLElement.h>

namespace Web::HTML {

class HTMLMenuElement final : public HTMLElement {
    WEB_WRAPPABLE(HTMLMenuElement, HTMLElement);
    friend struct DOM::RustElementObjectHooks;

private:
    explicit HTMLMenuElement(DOM::VtableProbe);
    virtual ~HTMLMenuElement() override = default;
};

}
