/*
 * Copyright (c) 2025, Lorenz Ackermann, <me@lorenzackermann.xyz>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/MathML/MathMLElement.h>

namespace Web::MathML {

class MathMLMspaceElement final : public MathMLElement {
    WEB_NON_IDL_WRAPPABLE(MathMLMspaceElement, MathMLElement);
    friend struct DOM::RustElementObjectHooks;

private:
    explicit MathMLMspaceElement(DOM::VtableProbe probe)
        : MathMLElement(probe)
    {
    }
    virtual ~MathMLMspaceElement() override = default;
};

}
