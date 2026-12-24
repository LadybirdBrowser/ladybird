/*
 * Copyright (c) 2020, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2024, circl <circl.lastname@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/CharacterData.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/DOM/Utils.h>

namespace Web::DOM {

Element* retarget_from_ua_internal_shadow_root(Element& element)
{
    auto* result = &element;
    while (auto shadow_root = result->containing_shadow_root()) {
        if (!is_user_agent_internal(*shadow_root))
            break;
        result = host_of(*shadow_root);
    }
    return result;
}

void set_data(CharacterData& character_data, Utf16String const& data)
{
    // NB: libweb_rust replaces the data, see Rust/src/dom/character_data.rs.
    RustFFI::rust_dom_set_data(&character_data, data.raw_identity());
}

}
