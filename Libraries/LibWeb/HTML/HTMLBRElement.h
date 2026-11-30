/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/HTML/HTMLElement.h>

namespace Web::HTML {

class HTMLBRElement final : public HTMLElement {
    WEB_WRAPPABLE(HTMLBRElement, HTMLElement);
    friend struct DOM::RustElementObjectHooks;

private:
    explicit HTMLBRElement(DOM::VtableProbe);
    virtual ~HTMLBRElement() override = default;
};

}
