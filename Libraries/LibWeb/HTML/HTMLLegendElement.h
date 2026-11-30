/*
 * Copyright (c) 2020, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/HTML/HTMLElement.h>

namespace Web::HTML {

class HTMLLegendElement final : public HTMLElement {
    WEB_WRAPPABLE(HTMLLegendElement, HTMLElement);
    friend struct DOM::RustElementObjectHooks;

public:
    HTMLFormElement* form();

private:
    explicit HTMLLegendElement(DOM::VtableProbe);
    virtual ~HTMLLegendElement() override = default;

    // NB: These forward to the steps of the class that libweb_rust has, see Rust/src/html/legend.rs.
    virtual void inserted() override;
    virtual void moved_from(IsSubtreeRoot, GC::Ptr<DOM::Node> old_ancestor) override;
};

}
