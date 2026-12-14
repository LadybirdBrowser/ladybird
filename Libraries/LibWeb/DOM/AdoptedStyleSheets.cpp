/*
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/AdoptedStyleSheets.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/HTML/Scripting/Environments.h>

namespace Web::DOM {

extern "C" {
// Defined in Bindings/Rust/src/dom/adopted_style_sheets.rs.
GC::ForeignCell* web_dom_create_adopted_style_sheets(HTML::EnvironmentSettingsObject&, Node&);
void web_dom_clear_adopted_style_sheets(GC::ForeignCell&);

// Called by Bindings/Rust/src/dom/adopted_style_sheets.rs.
GC::ForeignCell* web_dom_node_adopted_style_sheets(Node*);
}

GC::Ref<GC::ForeignCell> AdoptedStyleSheetsAccess::adopted_style_sheets(Document& document)
{
    return document.adopted_style_sheets();
}

GC::Ref<GC::ForeignCell> AdoptedStyleSheetsAccess::adopted_style_sheets(ShadowRoot& shadow_root)
{
    return shadow_root.adopted_style_sheets();
}

GC::Ref<GC::ForeignCell> create_adopted_style_sheets_list(Node& document_or_shadow_root)
{
    return *web_dom_create_adopted_style_sheets(document_or_shadow_root.document().relevant_settings_object(), document_or_shadow_root);
}

void clear_adopted_style_sheets(GC::ForeignCell& adopted_style_sheets)
{
    web_dom_clear_adopted_style_sheets(adopted_style_sheets);
}

GC::ForeignCell* web_dom_node_adopted_style_sheets(Node* node)
{
    if (auto* document = as_if<Document>(*node))
        return AdoptedStyleSheetsAccess::adopted_style_sheets(*document).ptr();
    return AdoptedStyleSheetsAccess::adopted_style_sheets(as<ShadowRoot>(*node)).ptr();
}

}
