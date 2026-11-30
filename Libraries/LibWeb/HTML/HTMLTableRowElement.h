/*
 * Copyright (c) 2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/HTML/HTMLElement.h>

namespace Web::HTML {

class HTMLTableRowElement final : public HTMLElement {
    WEB_WRAPPABLE(HTMLTableRowElement, HTMLElement);
    friend struct DOM::RustElementObjectHooks;

private:
    explicit HTMLTableRowElement(DOM::VtableProbe);
    virtual ~HTMLTableRowElement() override = default;

    virtual bool is_presentational_hint(Utf16FlyString const&) const override;
    virtual void apply_presentational_hints(Vector<CSS::StyleProperty>&) const override;
};

}
