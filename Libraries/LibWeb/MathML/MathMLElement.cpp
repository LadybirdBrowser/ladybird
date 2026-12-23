/*
 * Copyright (c) 2023, Jonah Shafran <jonahshafran@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/MathML/MathMLElement.h>

namespace Web::MathML {

MathMLElement::~MathMLElement() = default;

MathMLElement::MathMLElement(DOM::VtableProbe probe)
    : DOM::Element(probe)
{
}

MathMLElement::MathMLElement(DOM::RustMadePrefix prefix)
    : DOM::Element(prefix)
{
}

void MathMLElement::inserted()
{
    Base::inserted();
    DOM::RustFFI::rust_html_or_svg_element_insertion_steps(this);
}

}
