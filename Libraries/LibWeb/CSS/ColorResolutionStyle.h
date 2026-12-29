/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Forward.h>
#include <LibWeb/StyleValueRustFFI.h>

namespace Web::CSS {

// The computed style a <color> resolves against, named by its InheritedUIValues and InheritedTextValues group
// payloads: Rust reads the used color-scheme and the color currentcolor names from them. Default-constructed, it
// names no style.
struct ColorResolutionStyle {
    void const* inherited_ui_values { nullptr };
    void const* inherited_text_values { nullptr };

    [[nodiscard]] static ColorResolutionStyle for_element(DOM::AbstractElement const&);
    [[nodiscard]] static ColorResolutionStyle for_layout_node(Layout::NodeWithStyle const&);
    StyleValueFFI::FfiColorResolutionStyle to_ffi() const { return { inherited_ui_values, inherited_text_values }; }
};

}
