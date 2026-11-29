/*
 * Copyright (c) 2020, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/HTML/HTMLElement.h>
#include <LibWebCommon/WebIDL/Types.h>

namespace Web::HTML {

class HTMLOListElement final : public HTMLElement {
    WEB_WRAPPABLE(HTMLOListElement, HTMLElement);
    friend struct DOM::RustElementObjectHooks;

public:
    WebIDL::Long start();
    void set_start(WebIDL::Long start);

private:
    explicit HTMLOListElement(DOM::VtableProbe);
    virtual ~HTMLOListElement() override = default;
};

}
