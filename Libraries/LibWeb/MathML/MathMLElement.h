/*
 * Copyright (c) 2023, Jonah Shafran <jonahshafran@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/GlobalEventHandlers.h>

namespace Web::MathML {

// NB: libweb_rust defines, allocates and destroys every MathML element, see Rust/src/dom/element_objects.rs.
class MathMLElement : public DOM::Element {
    WEB_WRAPPABLE(MathMLElement, DOM::Element);
    friend struct DOM::RustElementObjectHooks;

protected:
    explicit MathMLElement(DOM::RustMadePrefix);
    explicit MathMLElement(DOM::VtableProbe);
    virtual ~MathMLElement() override;

    virtual void inserted() override;
};

}
