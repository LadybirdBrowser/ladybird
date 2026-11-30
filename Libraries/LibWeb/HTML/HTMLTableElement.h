/*
 * Copyright (c) 2020-2025, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/HTML/HTMLElement.h>

namespace Web::HTML {

class HTMLTableElement final : public HTMLElement {
    WEB_WRAPPABLE(HTMLTableElement, HTMLElement);
    friend struct DOM::RustElementObjectHooks;

private:
    explicit HTMLTableElement(DOM::VtableProbe);
    virtual ~HTMLTableElement() override = default;
};

}
