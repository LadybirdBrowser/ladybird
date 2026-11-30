/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/HTML/HTMLElement.h>

namespace Web::HTML {

class HTMLHeadingElement final : public HTMLElement {
    WEB_WRAPPABLE(HTMLHeadingElement, HTMLElement);
    friend struct DOM::RustElementObjectHooks;

private:
    explicit HTMLHeadingElement(DOM::VtableProbe);
    virtual ~HTMLHeadingElement() override = default;
};

}
