/*
 * Copyright (c) 2020, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/HTML/HTMLElement.h>

namespace Web::HTML {

class HTMLModElement final : public HTMLElement {
    WEB_WRAPPABLE(HTMLModElement, HTMLElement);
    friend struct DOM::RustElementObjectHooks;

private:
    explicit HTMLModElement(DOM::VtableProbe);
    virtual ~HTMLModElement() override = default;
};

}
