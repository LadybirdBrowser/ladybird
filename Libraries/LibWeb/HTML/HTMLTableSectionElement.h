/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/HTML/HTMLElement.h>

namespace Web::HTML {

class HTMLTableSectionElement final : public HTMLElement {
    WEB_WRAPPABLE(HTMLTableSectionElement, HTMLElement);
    friend struct DOM::RustElementObjectHooks;

private:
    explicit HTMLTableSectionElement(DOM::VtableProbe);
    virtual ~HTMLTableSectionElement() override = default;
};

}
