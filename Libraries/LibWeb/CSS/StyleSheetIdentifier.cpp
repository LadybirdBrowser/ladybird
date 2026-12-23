/*
 * Copyright (c) 2024, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/StyleSheetIdentifier.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/StyleEngineRustFFI.h>

namespace Web::CSS {

Vector<StyleSheetIdentifier> style_sheet_identifiers_of(DOM::Document const& document)
{
    Vector<StyleSheetIdentifier> identifiers;
    StyleEngineFFI::rust_document_visit_style_sheet_identifiers(&document, &identifiers, [](void* context, StyleEngineFFI::FfiStyleSheetIdentifier const* identifier) {
        auto& identifiers = *static_cast<Vector<StyleSheetIdentifier>*>(context);
        identifiers.append({
            .type = static_cast<StyleSheetIdentifier::Type>(identifier->owner_type),
            .dom_element_unique_id = identifier->has_dom_element_unique_id ? Optional<UniqueNodeID> { identifier->dom_element_unique_id } : OptionalNone {},
            .url = identifier->has_url ? Optional<Utf16String> { Utf16String::adopt_raw(identifier->url) } : OptionalNone {},
            .rule_count = identifier->rule_count,
        });
    });
    return identifiers;
}

}
