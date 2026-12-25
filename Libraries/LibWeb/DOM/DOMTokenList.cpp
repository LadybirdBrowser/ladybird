/*
 * Copyright (c) 2021, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/DOMTokenList.h>
#include <LibWeb/DOM/Element.h>

namespace Web::DOM {

extern "C" {

// Defined in Bindings/Rust/src/dom/dom_token_list.rs.
void web_dom_token_list_add(DOMTokenList*, FlatPtr token);
void web_dom_token_list_remove(DOMTokenList*, FlatPtr token);
void web_dom_token_list_toggle(DOMTokenList*, FlatPtr token, bool force);
}

void DOMTokenList::add(Utf16View token)
{
    web_dom_token_list_add(this, Utf16String::from_utf16(token).into_raw());
}

void DOMTokenList::remove(Utf16View token)
{
    web_dom_token_list_remove(this, Utf16String::from_utf16(token).into_raw());
}

void DOMTokenList::toggle(Utf16View token, bool force)
{
    web_dom_token_list_toggle(this, Utf16String::from_utf16(token).into_raw(), force);
}

}
