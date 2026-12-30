/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16View.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/CSS/RustDeclarationBlock.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::CSS {

// https://drafts.csswg.org/cssom/#cssstyleproperties
// NB: C++ only holds the inline styles of elements.
class WEB_API CSSStyleProperties final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(CSSStyleProperties, css_style_properties)

public:
    Parser::ValueParserFFI::DeclarationBlock const* declarations() const;

    // NB: An empty value removes the property.
    void set_property(PropertyID, Utf16View value);
    void set_properties(RustDeclarationBlock const&);
};

}
